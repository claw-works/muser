//! `muser yinse slice <录音>`：把一段录音切成一套切片（`yinse:slice/local/<名字>`），录音拷在它旁边。

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use muser_engine::slice;
use serde_json::json;

#[allow(clippy::too_many_arguments)]
pub fn run(
    audio: &str,
    name: Option<String>,
    slices: Option<usize>,
    beats: Option<f64>,
    bpm: Option<f64>,
    sensitivity: f64,
    project: Option<String>,
    library: Option<PathBuf>,
    description: Option<String>,
    source: Option<String>,
    force: bool,
    as_json: bool,
) -> Result<()> {
    let src = PathBuf::from(&*muser_engine::plugin::expand_home(audio));
    let (mono, sr) = muser_engine::voice_record::read(&src).map_err(|e| anyhow!(e))?;
    let seconds = mono.len() as f64 / f64::from(sr);
    if seconds < 0.05 {
        bail!("{}: too short to slice", src.display());
    }
    let beats = beats.or(bpm.map(|b| (seconds * b / 60.0 * 4.0).round() / 4.0));
    let cut = slice::cut(&mono, f64::from(sr), slices, beats, sensitivity);
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let name = name.unwrap_or_else(|| {
        let stem = src.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect::<String>().trim_matches('-').to_string()
    });
    let (owner, name) = name.split_once('/').map_or(("local".to_string(), name.clone()), |(o, n)| (o.to_string(), n.to_string()));
    if !ok(&owner) || !ok(&name) {
        bail!("--name: letters, digits, - and _ (optionally <owner>/<name>)");
    }
    // 放哪：工程旁边的 yinse/（跟着工程走——录音多半是这首歌的）、指定的库，不然本机的库
    let root = match (&project, &library) {
        (Some(p), _) => std::path::absolute(p)?.parent().unwrap_or(Path::new(".")).join("yinse"),
        (None, Some(l)) => l.clone(),
        (None, None) => muser_engine::modal::user_library(),
    };
    let dir = root.join("instruments").join("slice").join(&owner).join(&name);
    let file = dir.join(format!("{name}.yinse.json"));
    if file.exists() && !force {
        bail!("yinse:slice/{owner}/{name} already exists in {} (--force to replace it)", root.display());
    }
    std::fs::create_dir_all(&dir)?;
    let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_else(|| "wav".into());
    let audio_name = format!("{name}.{ext}");
    std::fs::copy(&src, dir.join(&audio_name)).with_context(|| format!("cannot copy {}", src.display()))?;
    let doc = slice::SliceFile {
        format: slice::FORMAT.into(),
        version: 1,
        name: name.clone(),
        zh: String::new(),
        description: description.unwrap_or_default(),
        audio: audio_name,
        beats: cut.beats,
        slices: cut.slices.clone(),
        first_key: 36,
        level_db: 0.0,
        source: source.unwrap_or_default(),
    };
    // format、name 在最前面（认文件是哪一种的时候只看开头）
    let body = serde_json::to_string_pretty(&doc)?;
    std::fs::write(&file, body + "\n")?;
    if let Some(p) = &project {
        if let Some(d) = std::path::absolute(p)?.parent() {
            muser_core::note_local_yinse(&d.join("yinse"));
        }
    }
    let spec = format!("yinse:slice/{owner}/{name}");
    let loaded = slice::load(&file.display().to_string()).map_err(|e| anyhow!(e))?;
    // 照原样放一遍的片段：每片在它原来的拍子上
    let notes: Vec<serde_json::Value> = cut
        .at_beats
        .iter()
        .enumerate()
        .map(|(i, at)| {
            let next = cut.at_beats.get(i + 1).copied().unwrap_or(cut.beats);
            json!({ "pitch": 36 + i, "start": at, "length": ((next - at) * 100_000.0).round() / 100_000.0, "velocity": 0.9 })
        })
        .collect();
    let clip = json!({ "start": 0, "length": cut.beats, "notes": notes });
    if as_json {
        println!("{}", serde_json::to_string_pretty(&json!({ "spec": spec, "file": file.display().to_string(), "cut": cut, "clip": clip }))?);
        return Ok(());
    }
    println!("wrote {} ({})", file.display(), loaded.summary());
    if cut.guessed {
        println!("! the length in beats was guessed from the duration ({} beats = {:.1} bpm): give --beats or --bpm if that is wrong", cut.beats, cut.bpm);
    }
    println!("  key  slice  starts at     on beat");
    for (i, (s, b)) in cut.slices.iter().zip(&cut.at_beats).enumerate() {
        println!("  {:>3}  {:>5}  {:>8.3} s  {:>8.3}", 36 + i, i + 1, s, b);
    }
    println!(
        "use it: \"instrument\": \"{spec}\"; key 35 plays the whole recording. This clip plays the slices where they were (rearrange the notes to chop it):"
    );
    println!("{}", serde_json::to_string(&clip)?);
    println!("instrument_params: \"stretch\": 1 fits every slice to the project's tempo without changing its pitch (voices, melodies); without it slices play as recorded.");
    Ok(())
}
