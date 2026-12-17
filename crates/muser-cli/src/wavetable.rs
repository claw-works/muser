//! `muser yinse wavetable`：做波表、看波表。
//!
//! - `make <描述> --name <名字>`：把一份文字的描述（泛音表、式子、两张表合成一张……见 `muser_engine::wavetable_make`）存成一张波表：
//!   wav 和旁边的 `meta.json`。放在工程旁边的 `yinse/`（`--project`）、一个音色库里（`--library`），或者只要一个 wav（`-o`）。
//! - `show <波表>`：一张波表的每一帧有多亮、有几个泛音。

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use clap::Subcommand;
use muser_engine::wavetable_make as wm;
use serde_json::{json, Value};

#[derive(Subcommand)]
pub enum WavetableCommand {
    /// Make a wavetable from a description in words and numbers, and save it as a wav (frame after frame) with its meta.json.
    /// The description is JSON: a wave name ("saw"), { "frames": ["sine", { "harmonics": [1, 0.5, 0.3] }, { "points": [[0, -1], [0.5, 1], [1, -1]] }], "spread": 16 },
    /// { "partials": "1 / k * exp(-((k - 1 - 20 * t) / 6) ^ 2)", "count": 64, "frames": 16 } (the level of harmonic k in frame t = 0 … 1; never aliases),
    /// { "wave": "sin(2*pi*x) + t * sin(6*pi*x)", "frames": 8 } (the waveform at x = 0 … 1 of the cycle),
    /// or two tables made into one: { "combine": "and" | "or" | "multiply" | "odd_even" | "split" | "morph", "a": <table>, "b": <table> }.
    Make {
        /// The description (JSON), or a file that holds it. Not needed with --from-recording.
        #[arg(required_unless_present = "from_recording")]
        spec: Option<String>,
        /// Take the table from recordings instead: each a held, pitched sound (a sung vowel, a long note of an instrument). Frames are taken evenly
        /// along the sound, each rebuilt from the harmonics measured at that moment (noise averaged out, phases lined up so that frames cross-fade smoothly).
        /// Several files follow one another in the table (a file per vowel makes a table that talks).
        #[arg(long, num_args = 1.., value_name = "AUDIO")]
        from_recording: Vec<PathBuf>,
        /// With --from-recording: how many frames in all (default: 8 for one file, 2 for each of several).
        #[arg(long)]
        frames: Option<usize>,
        /// With --from-recording: use only this stretch of the recording (seconds).
        #[arg(long)]
        start: Option<f64>,
        #[arg(long)]
        end: Option<f64>,
        /// Its name: <name> (the owner is `local`) or <owner>/<name>. It is then written yinse:wavetable/<owner>/<name>.
        #[arg(long, required_unless_present = "output")]
        name: Option<String>,
        /// Put it next to this project, in <project folder>/yinse/: the project then finds it, and the folder can be copied with it.
        #[arg(long, conflicts_with_all = ["library", "output"])]
        project: Option<String>,
        /// Put it into this yinse library (a folder with instruments/ and wavetables/). Default without --project: this machine's library.
        #[arg(long, conflicts_with = "output")]
        library: Option<PathBuf>,
        /// Only write the wav to this file (no meta.json).
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long)]
        zh: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// Where it came from and its licence (SPDX), for a table that is to be shared.
        #[arg(long, default_value = "made with muser yinse wavetable make")]
        source: String,
        #[arg(long, default_value = "CC0-1.0")]
        license: String,
        /// Replace a wavetable of the same name.
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// What is in a wavetable: frame by frame, how bright it is (the centre of its spectrum, as a harmonic number) and how many harmonics it has.
    Show {
        /// yinse:wavetable/<owner>/<name>, a wav file, or a description (JSON).
        table: String,
        #[arg(long)]
        json: bool,
    },
}

/// 一帧里够响的泛音有几个（比最响的那个低不到 40 dB 的里面最高的那个）。
fn harmonics(x: &[f32]) -> usize {
    let n = x.len();
    let amp = |k: usize| -> f64 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().enumerate() {
            let ph = std::f64::consts::TAU * k as f64 * i as f64 / n as f64;
            re += f64::from(*v) * ph.cos();
            im += f64::from(*v) * ph.sin();
        }
        re.hypot(im)
    };
    let all: Vec<f64> = (1..=256.min(n / 2 - 1)).map(amp).collect();
    let top = all.iter().copied().fold(0.0, f64::max);
    all.iter().rposition(|a| *a > top * 0.01).map_or(0, |k| k + 1)
}

/// 每一帧：（亮度，泛音数）。
fn describe(frames: &[Vec<f32>]) -> Vec<(f64, usize)> {
    frames.iter().map(|f| ((wm::brightness(f) * 10.0).round() / 10.0, harmonics(f))).collect()
}

/// 位置从 0 到 1 是越来越亮、越来越暗，还是说不上。
fn direction(rows: &[(f64, usize)]) -> &'static str {
    if rows.len() < 2 {
        return "none";
    }
    let b: Vec<f64> = rows.iter().map(|r| r.0).collect();
    let (up, down) = (b.windows(2).all(|w| w[1] >= w[0] * 0.98), b.windows(2).all(|w| w[1] <= w[0] * 1.02));
    let moved = (b[b.len() - 1] - b[0]).abs() > 0.15 * b[0].max(b[b.len() - 1]);
    match (moved, up, down) {
        (true, true, _) => "up",
        (true, _, true) => "down",
        _ => "none",
    }
}

fn spec_of(text: &str) -> Result<(Value, PathBuf)> {
    let t = text.trim();
    // 一个文件：里面是描述；它里面写的相对路径相对它
    if !t.starts_with('{') && !t.starts_with('"') && Path::new(t).is_file() && !t.to_lowercase().ends_with(".wav") {
        let body = std::fs::read_to_string(t).with_context(|| t.to_string())?;
        let dir = Path::new(t).parent().map(Path::to_path_buf).unwrap_or_default();
        return Ok((serde_json::from_str(&body).with_context(|| format!("{t}: not JSON"))?, dir));
    }
    let here = PathBuf::from(".");
    if t.starts_with("yinse:") || t.to_lowercase().ends_with(".wav") {
        return Ok((if t.starts_with("yinse:") { json!(t) } else { json!({ "wav": t }) }, here));
    }
    // 只写一个名字（saw）也行
    Ok((serde_json::from_str(t).unwrap_or_else(|_| json!(t)), here))
}

pub fn run(command: WavetableCommand) -> Result<()> {
    match command {
        WavetableCommand::Make {
            spec,
            from_recording,
            frames: want,
            start,
            end,
            name,
            project,
            library,
            output,
            zh,
            description,
            source,
            license,
            force,
            json: as_json,
        } => {
            let (doc, dir) = match &spec {
                Some(s) if from_recording.is_empty() => spec_of(s)?,
                _ => (json!({ "from_recording": from_recording.iter().map(|p| p.display().to_string()).collect::<Vec<_>>() }), PathBuf::from(".")),
            };
            // 工程旁边的库先记上：描述里引用工程自带的波表时找得到
            let root = match (&project, &library) {
                (Some(p), _) => {
                    let p = std::path::absolute(p).unwrap_or_else(|_| PathBuf::from(p));
                    let root = p.parent().map(|d| d.join("yinse")).ok_or_else(|| anyhow!("{}: no folder", p.display()))?;
                    muser_core::note_local_yinse(&root);
                    Some(root)
                }
                (None, Some(l)) => Some(l.clone()),
                (None, None) if output.is_none() => Some(muser_engine::modal::user_library()),
                _ => None,
            };
            let mut taken = Vec::new();
            let frames = if from_recording.is_empty() {
                wm::frames(&doc, &dir).map_err(|e| anyhow!(e))?
            } else {
                let each = want.map_or(if from_recording.len() == 1 { 8 } else { 2 }, |n| (n / from_recording.len()).max(1));
                let span = (start.is_some() || end.is_some()).then(|| (start.unwrap_or(0.0), end.unwrap_or(1e9)));
                let mut all = Vec::new();
                for file in &from_recording {
                    let (f, info) = wm::from_recording(file, each, span).map_err(|e| anyhow!(e))?;
                    all.extend(f);
                    taken.push((file.display().to_string(), info));
                }
                all
            };
            let rows = describe(&frames);
            let (file, spec_name) = match (&output, &root) {
                (Some(o), _) => (o.clone(), None),
                (None, Some(root)) => {
                    let name = name.clone().unwrap_or_default();
                    let (owner, short) = name.split_once('/').unwrap_or(("local", &name));
                    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
                    if !ok(owner) || !ok(short) {
                        return Err(anyhow!("--name: <name> or <owner>/<name>, in lower-case letters, digits and hyphens (got '{name}')"));
                    }
                    (root.join("wavetables").join(owner).join(short).join(format!("{short}.wav")), Some((owner.to_string(), short.to_string())))
                }
                _ => unreachable!(),
            };
            if file.exists() && !force {
                return Err(anyhow!("{} is already there (--force replaces it)", file.display()));
            }
            wm::write(&file, &frames).map_err(|e| anyhow!(e))?;
            let bright = direction(&rows);
            if let Some((owner, short)) = &spec_name {
                let meta = json!({
                    "name": short, "owner": owner, "zh": zh, "family": "wavetable",
                    "description": description.unwrap_or_default(),
                    "frames": frames.len(), "frame": wm::FRAME, "bright": bright,
                    "source": { "title": source, "author": owner, "license": license },
                    "made": { "muser": env!("CARGO_PKG_VERSION"), "spec": doc },
                });
                std::fs::write(file.with_file_name("meta.json"), serde_json::to_string_pretty(&meta)? + "\n")?;
            }
            let written = spec_name.as_ref().map(|(o, s)| format!("yinse:wavetable/{o}/{s}"));
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &json!({ "spec": written, "file": file.display().to_string(), "frames": frames.len(), "frame": wm::FRAME, "bright": bright,
                        "brightness": rows.iter().map(|r| r.0).collect::<Vec<_>>(), "harmonics": rows.iter().map(|r| r.1).collect::<Vec<_>>(),
                        "recordings": taken.iter().map(|(n, i)| json!({ "file": n, "info": i })).collect::<Vec<_>>() })
                    )?
                );
                return Ok(());
            }
            println!("wrote {} ({} frame(s) of {} samples, {} KB)", file.display(), frames.len(), wm::FRAME, (std::fs::metadata(&file)?.len() + 512) / 1024);
            for (name, info) in &taken {
                println!(
                    "  from {name}: pitch {:.1} Hz, taken between {:.2} s and {:.2} s, {} harmonics kept",
                    info.pitch_hz, info.from_seconds, info.to_seconds, info.harmonics
                );
            }
            print_rows(&rows, bright);
            match written {
                Some(w) => println!("use it: \"tables\": {{ \"a\": \"{w}\" }} in a synth file, or \"instrument_params\": {{ \"table1\": \"{w}\" }} on a track that plays a yinse:synth/… instrument"),
                None => println!("use it: \"instrument_params\": {{ \"table1\": \"{}\" }} on a track that plays a yinse:synth/… instrument", file.display()),
            }
            Ok(())
        }
        WavetableCommand::Show { table, json: as_json } => {
            let (doc, dir) = spec_of(&table)?;
            let frames = wm::frames(&doc, &dir).map_err(|e| anyhow!(e))?;
            let rows = describe(&frames);
            let bright = direction(&rows);
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "frames": frames.len(), "frame": wm::FRAME, "bright": bright,
                        "brightness": rows.iter().map(|r| r.0).collect::<Vec<_>>(), "harmonics": rows.iter().map(|r| r.1).collect::<Vec<_>>() }))?
                );
                return Ok(());
            }
            println!("{table}: {} frame(s)", frames.len());
            print_rows(&rows, bright);
            Ok(())
        }
    }
}

fn print_rows(rows: &[(f64, usize)], bright: &str) {
    // 帧多的时候只挑几帧说
    let pick: Vec<usize> = if rows.len() <= 9 { (0..rows.len()).collect() } else { (0..9).map(|i| i * (rows.len() - 1) / 8).collect() };
    println!("  position   brightness (centre of the spectrum, harmonic no.)   harmonics");
    for i in pick {
        let pos = if rows.len() == 1 { 0.0 } else { i as f64 / (rows.len() - 1) as f64 };
        println!("  {pos:>8.2}   {:>10.1}   {:>40}", rows[i].0, rows[i].1);
    }
    println!(
        "  from position 0 to 1 it gets {}",
        match bright {
            "up" => "brighter",
            "down" => "darker (set \"reverse\": true on an oscillator that expects dark at 0)",
            _ => "neither steadily brighter nor darker",
        }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_a_table_is_like() {
        let f = wm::frames(&json!({ "partials": "1 / k * exp(-((k - 1 - 14 * t) / 4) ^ 2)", "count": 32, "frames": 5 }), Path::new(".")).unwrap();
        let rows = describe(&f);
        assert_eq!(direction(&rows), "up");
        assert!(rows[0].1 < rows[4].1 && rows[4].1 <= 32);
        let mut back = rows.clone();
        back.reverse();
        assert_eq!(direction(&back), "down");
        assert_eq!(direction(&describe(&wm::frames(&json!("saw"), Path::new(".")).unwrap())), "none");
        assert_eq!(spec_of("saw").unwrap().0, json!("saw"));
        assert_eq!(spec_of("x/y.wav").unwrap().0, json!({ "wav": "x/y.wav" }));
    }
}
