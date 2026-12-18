//! `muser export-project <工程> -o <文件夹>`：把工程连它用到的音色拷成一个能整个带走的文件夹。
//!
//! 工程里写着 `yinse:…` 的地方（乐器、换上的波表、效果器的数据）在本机的各个库里找到，拷到 `<文件夹>/yinse/` 下面——
//! muser 打开工程时先找工程旁边的 `yinse/`，所以换一台机器也是同样的声音。音色照着别的音色的（`base`）、用到的波表、
//! 音箱自己的箱体，一层层跟着拷。工程里写着相对路径的文件（录的人声、采样）也照原来的相对位置拷过去。
//! 拷不了的（插件、别处的音源文件夹、练出来的歌手、写着绝对路径的文件）列出来。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use muser_engine::modal;
use serde_json::Value;

/// 一个 JSON 里所有的字（值，不是键）。
fn strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

/// `yinse:` 后面的名字在本机哪个文件夹里，拷过去放在 `yinse/` 下面的哪儿。找不到是 None。
fn folder_of(rel: &str) -> Option<(PathBuf, PathBuf)> {
    let rel = rel.trim().trim_matches('/');
    if rel.is_empty() || rel.ends_with(".json") || rel.starts_with('/') || rel.starts_with('~') || rel.contains("..") {
        return None;
    }
    if let Some(table) = rel.strip_prefix("wavetable/") {
        let wav = muser_engine::yinse_synth::wavetable_path(rel);
        return wav.is_file().then(|| (wav.parent().unwrap_or(Path::new(".")).to_path_buf(), Path::new("wavetables").join(table)));
    }
    if let Some(file) = muser_engine::fx_library::resolve(&format!("yinse:{rel}")) {
        return Some((file.parent()?.to_path_buf(), Path::new("effects").join(rel)));
    }
    let file = modal::resolve(rel);
    file.is_file().then(|| (file.parent().unwrap_or(Path::new(".")).to_path_buf(), Path::new("instruments").join(rel)))
}

/// 拷一个音色的文件夹（只拷文件，不往下走）；返回里面的 JSON 提到的别的 `yinse:` 名字。
fn copy_folder(from: &Path, to: &Path) -> Result<(Vec<String>, u64)> {
    std::fs::create_dir_all(to)?;
    let (mut more, mut bytes) = (Vec::new(), 0);
    for e in std::fs::read_dir(from).with_context(|| format!("cannot read {}", from.display()))?.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if !p.is_file() || name.starts_with('.') {
            continue;
        }
        bytes += std::fs::copy(&p, to.join(&name)).with_context(|| format!("cannot copy {}", p.display()))?;
        if name.ends_with(".yinse.json") {
            if let Ok(v) = serde_json::from_str::<Value>(&std::fs::read_to_string(&p)?) {
                strings(&v, &mut more);
            }
        }
    }
    Ok((more, bytes))
}

fn copy_tree(from: &Path, to: &Path) -> Result<u64> {
    let mut bytes = 0;
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let (p, name) = (e.path(), e.file_name());
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        bytes += if p.is_dir() { copy_tree(&p, &to.join(&name))? } else { std::fs::copy(&p, to.join(&name))? };
    }
    Ok(bytes)
}

pub struct Exported {
    pub project: PathBuf,
    /// 拷过去的音色（`yinse:` 名字）。
    pub sounds: Vec<String>,
    /// 拷过去的别的文件（相对工程的路径）。
    pub files: Vec<String>,
    /// 没拷的：留在这台机器上的东西，和为什么。
    pub left: Vec<String>,
    pub bytes: u64,
}

pub fn export(project: &Path, out: &Path, force: bool) -> Result<Exported> {
    let text = std::fs::read_to_string(project).with_context(|| format!("cannot read {}", project.display()))?;
    let doc: Value = serde_json::from_str(&text).context("the project is not valid JSON")?;
    let dir = std::path::absolute(project)?.parent().unwrap_or(Path::new(".")).to_path_buf();
    if out.exists() && std::fs::read_dir(out).is_ok_and(|mut d| d.next().is_some()) && !force {
        bail!("{} is not empty (--force to write into it)", out.display());
    }
    if std::path::absolute(out)? == dir {
        bail!("choose another folder than the project's own");
    }
    muser_core::note_local_yinse(&dir.join("yinse"));
    std::fs::create_dir_all(out)?;
    let name = project.file_name().context("no file name")?;
    let mut bytes = std::fs::copy(project, out.join(name))?;
    // 工程旁边本来就有的 yinse/：整个带上
    if dir.join("yinse").is_dir() {
        bytes += copy_tree(&dir.join("yinse"), &out.join("yinse"))?;
    }
    let mut todo = Vec::new();
    strings(&doc, &mut todo);
    let (mut sounds, mut files, mut left) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut seen = BTreeSet::new();
    let mut first = true;
    while !todo.is_empty() {
        for s in std::mem::take(&mut todo) {
            let s = s.trim().to_string();
            if !seen.insert(s.clone()) {
                continue;
            }
            if let Some(rel) = s.strip_prefix("yinse:") {
                match folder_of(rel) {
                    Some((from, to)) => {
                        let to = out.join("yinse").join(to);
                        let (more, n) = copy_folder(&from, &to)?;
                        bytes += n;
                        todo.extend(more);
                        sounds.insert(s.clone());
                    }
                    None if rel.ends_with(".json") || rel.starts_with('/') || rel.starts_with('~') => {
                        left.insert(format!("{s}: written as a file path, not a library name"));
                    }
                    None => {
                        left.insert(format!("{s}: not found in the yinse libraries on this machine"));
                    }
                }
            } else if !first {
                // 音色文件里提到的、不在它自己文件夹里的东西（它的效果器用的插件、别处的采样、写着完整路径的脉冲响应）：带不走，列出来
                if ["plugin:", "sfz:"].iter().any(|k| s.starts_with(k)) {
                    left.insert(format!(
                        "{s}: used inside an instrument; {} stay on this machine",
                        if s.starts_with("plugin:") { "plugins" } else { "SFZ sample libraries" }
                    ));
                } else if s.len() < 400
                    && !s.contains('\n')
                    && (Path::new(&s).is_absolute() || s.starts_with('~'))
                    && PathBuf::from(&*muser_engine::plugin::expand_home(&s)).is_file()
                {
                    left.insert(format!("{s}: a file an instrument points to by its full path (put it in that instrument's folder and write its name only)"));
                }
            } else if first {
                // 工程自己提到的东西（音色文件里的字不看这些）
                let kind = ["ysvocal:", "yssinger:", "sfz:", "plugin:", "utau:"].iter().find(|k| s.starts_with(**k));
                if let Some(k) = kind {
                    left.insert(format!(
                        "{s}: {} stay on this machine",
                        match *k {
                            "plugin:" => "plugins",
                            "yssinger:" => "trained singers",
                            "sfz:" => "SFZ sample libraries",
                            _ => "voicebanks",
                        }
                    ));
                } else if s.len() < 400 && !s.contains('\n') && (s.contains('/') || s.contains('.')) {
                    let p = Path::new(&s);
                    if p.is_absolute() || s.starts_with('~') {
                        if PathBuf::from(&*muser_engine::plugin::expand_home(&s)).is_file() {
                            left.insert(format!("{s}: written as an absolute path"));
                        }
                    } else if !s.contains("..") && dir.join(p).is_file() && !p.starts_with("yinse") {
                        let to = out.join(p);
                        if let Some(parent) = to.parent() {
                            std::fs::create_dir_all(parent)?;
                        }
                        bytes += std::fs::copy(dir.join(p), &to)?;
                        files.insert(s.clone());
                    }
                }
            }
        }
        first = false;
    }
    Ok(Exported { project: out.join(name), sounds: sounds.into_iter().collect(), files: files.into_iter().collect(), left: left.into_iter().collect(), bytes })
}

pub fn run(project: &str, output: Option<String>, force: bool) -> Result<()> {
    let project = PathBuf::from(project);
    let stem = project.file_name().map(|n| n.to_string_lossy().split('.').next().unwrap_or("project").to_string()).unwrap_or_else(|| "project".into());
    let out = output.map_or_else(|| PathBuf::from(format!("{stem}-export")), PathBuf::from);
    let r = export(&project, &out, force)?;
    println!("exported {} ({} KB in all)", r.project.display(), (r.bytes + 512) / 1024);
    if !r.sounds.is_empty() {
        println!("{} sound(s) copied into {}:", r.sounds.len(), out.join("yinse").display());
        for s in &r.sounds {
            println!("  {s}");
        }
    }
    if !r.files.is_empty() {
        println!("{} file(s) the project refers to:", r.files.len());
        for s in &r.files {
            println!("  {s}");
        }
    }
    if !r.left.is_empty() {
        println!("not copied ({}):", r.left.len());
        for s in &r.left {
            println!("  {s}");
        }
    }
    println!("The folder can be moved to another machine as it is: muser looks in the yinse/ folder next to a project first.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_text_and_refuses_odd_names() {
        let mut out = Vec::new();
        strings(&serde_json::json!({ "a": "x", "b": [{ "c": "yinse:synth/a/b" }, 3], "d": { "e": "f" } }), &mut out);
        out.sort();
        assert_eq!(out, ["f", "x", "yinse:synth/a/b"]);
        for bad in ["", "/abs/file", "~/x", "a/../../b", "local/x.yinse.json"] {
            assert!(folder_of(bad).is_none(), "{bad}");
        }
    }
}
