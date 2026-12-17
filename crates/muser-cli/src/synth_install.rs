//! `muser yinse install synth/<作者>/<名字>`、`wavetable/<作者>/<名字>`：装波表合成器的模式和波表。
//!
//! 一个模式带着它要的东西一起装：它用的波表（`"yinse:wavetable/…"`、文件夹里的 wav）、它照着的模式（`base`、各层的 `base`）。
//! 库的清单（index.json）里 `external` 记着别人仓库里的乐器（官方库登记的）：名字不在这个库里、在登记表里，就到那个仓库去取。

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;

/// `yinse:` 后面的名字是不是这一类（synth/… 或 wavetable/…）。
pub fn is_ours(what: &str) -> bool {
    let w = what.trim().trim_start_matches("yinse:");
    (w.starts_with("synth/") || w.starts_with("rack/") || w.starts_with("wavetable/")) && !w.ends_with(".json")
}

fn index_of(repo: &str) -> Result<Value> {
    let text = crate::library_file(repo, "index.json")?;
    serde_json::from_slice(&text).context("index.json of the library is not valid JSON")
}

/// 这个名字在哪个仓库：这个库里有就是它；不然看登记表（`external`）。
fn home_of(index: &Value, repo: &str, spec: &str, list: &str) -> Result<String> {
    let has = |v: &Value| v.as_array().is_some_and(|a| a.iter().any(|e| e["spec"].as_str() == Some(spec)));
    if has(&index[list]) {
        return Ok(repo.to_string());
    }
    if let Some(e) = index["external"][list].as_array().into_iter().flatten().find(|e| e["spec"].as_str() == Some(spec)) {
        return e["repo"].as_str().map(str::to_string).ok_or_else(|| anyhow!("{spec}: the registry has no repository for it"));
    }
    bail!("{spec} is not in {repo} nor in its registry of other libraries (see `muser yinse search`)")
}

fn say_source(spec: &str, dir: &std::path::Path, meta: &[u8], from: &str, repo: &str) {
    println!("installed {spec} -> {}{}", dir.display(), if from == repo { String::new() } else { format!("  (from {from}, registered in {repo})") });
    if let Ok(meta) = serde_json::from_slice::<Value>(meta) {
        let src = &meta["source"];
        println!(
            "  source: {} by {} · license {}",
            src["title"].as_str().unwrap_or("?"),
            src["author"].as_str().unwrap_or("?"),
            src["license"].as_str().unwrap_or("?")
        );
        if src["license"].as_str().is_some_and(|l| l.starts_with("CC-BY")) {
            println!("  This license asks for credit: name the author when you publish music made with it.");
        }
    }
}

/// 装一张波表：wav 和 meta.json。
fn wavetable(rel: &str, repo: &str, force: bool) -> Result<()> {
    let rel = rel.trim().trim_start_matches("yinse:").trim_start_matches("wavetable/").trim_matches('/');
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if rel.split('/').count() != 2 || !rel.split('/').all(ok) {
        bail!("write a wavetable as wavetable/<owner>/<name>");
    }
    let dir = muser_engine::modal::user_library().join("wavetables").join(rel);
    if dir.join(format!("{name}.wav")).is_file() && !force {
        bail!("yinse:wavetable/{rel} is already installed in {} (--force to replace it)", dir.display());
    }
    let spec = format!("yinse:wavetable/{rel}");
    let from = home_of(&index_of(repo)?, repo, &spec, "wavetables")?;
    let wav = crate::library_file(&from, &format!("wavetables/{rel}/{name}.wav"))?;
    let meta = crate::library_file(&from, &format!("wavetables/{rel}/meta.json"))?;
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(format!("{name}.wav")), &wav)?;
    std::fs::write(dir.join("meta.json"), &meta)?;
    // 读一遍：不是一张能用的表就不留
    if let Err(e) = muser_engine::wavetable_make::from_wav(&dir.join(format!("{name}.wav")), None) {
        let _ = std::fs::remove_dir_all(&dir);
        bail!("{spec}: {e}");
    }
    say_source(&spec, &dir, &meta, &from, repo);
    Ok(())
}

/// 一个模式的文件里要的别的东西：（库里的波表, 库里的模式, 文件夹里的 wav）。
fn needs(doc: &Value) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (mut tables, mut bases, mut wavs) = (Vec::new(), Vec::new(), Vec::new());
    let mut one = |d: &Value| {
        if let Some(b) = d["base"].as_str().and_then(|b| b.strip_prefix("yinse:")) {
            bases.push(b.to_string());
        }
        for t in d["tables"].as_object().into_iter().flat_map(|m| m.values()) {
            match t {
                Value::String(s) if s.starts_with("yinse:wavetable/") => tables.push(s["yinse:".len()..].to_string()),
                Value::Object(o) => wavs.extend(
                    o.get("wav").and_then(Value::as_str).filter(|w| !w.contains("..") && !w.starts_with('/') && !w.starts_with('~')).map(str::to_string),
                ),
                _ => {}
            }
        }
    };
    one(doc);
    doc["layers"].as_array().into_iter().flatten().for_each(&mut one);
    // 机架：它的每台乐器（库里的波表音色、别的机架）、换上的波表
    for d in doc["devices"].as_array().into_iter().flatten() {
        if let Some(i) = d["instrument"].as_str().and_then(|i| i.strip_prefix("yinse:")).filter(|i| i.starts_with("synth/") || i.starts_with("rack/")) {
            bases.push(i.to_string());
        }
        for k in ["table1", "table2"] {
            if let Some(t) = d["params"][k].as_str().and_then(|t| t.strip_prefix("yinse:")).filter(|t| t.starts_with("wavetable/")) {
                tables.push(t.to_string());
            }
        }
    }
    (tables, bases, wavs)
}

/// 装一个模式，连它要的波表和它照着的模式。
fn synth(rel: &str, repo: &str, force: bool, depth: usize) -> Result<()> {
    let rel = rel.trim().trim_start_matches("yinse:").trim_matches('/');
    let (family, name) = crate::library_name(rel)?;
    if family.split('/').count() != 2 {
        bail!("write it as synth/<owner>/<name> or rack/<owner>/<name>");
    }
    let dir = muser_engine::modal::user_library().join("instruments").join(&family).join(&name);
    if dir.join(format!("{name}.yinse.json")).is_file() && !force {
        if depth == 0 {
            bail!("yinse:{rel} is already installed in {} (--force to replace it)", dir.display());
        }
        return Ok(());
    }
    if depth > 8 {
        bail!("yinse:{rel}: instruments based on one another more than eight deep (a loop?)");
    }
    let spec = format!("yinse:{rel}");
    let from = home_of(&index_of(repo)?, repo, &spec, "instruments")?;
    let base = format!("instruments/{family}/{name}");
    let file = crate::library_file(&from, &format!("{base}/{name}.yinse.json"))?;
    let doc: Value = serde_json::from_slice(&file).with_context(|| format!("{spec}: not JSON"))?;
    let is_rack = doc["format"] == muser_engine::rack::FORMAT;
    if doc["format"] != muser_engine::yinse_synth::FORMAT && !is_rack {
        bail!("{spec} is not a yinse synth instrument or rack");
    }
    let meta = crate::library_file(&from, &format!("{base}/meta.json")).unwrap_or_default();
    let (tables, bases, wavs) = needs(&doc);
    let mut files = vec![(format!("{name}.yinse.json"), file), ("meta.json".to_string(), meta.clone())];
    if let Ok(readme) = crate::library_file(&from, &format!("{base}/README.md")) {
        files.push(("README.md".into(), readme));
    }
    for w in &wavs {
        files.push((w.clone(), crate::library_file(&from, &format!("{base}/{w}")).with_context(|| format!("{spec}: its wavetable file {w}"))?));
    }
    // 它要的先装上（已经在这台机器上的不动）
    for t in &tables {
        if !muser_engine::yinse_synth::wavetable_path(t).is_file() {
            wavetable(t, repo, false)?;
        }
    }
    for b in &bases {
        if !muser_engine::modal::resolve(b).is_file() {
            synth(b, repo, false, depth + 1)?;
        }
    }
    std::fs::create_dir_all(&dir)?;
    for (f, data) in &files {
        if let Some(parent) = dir.join(f).parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(dir.join(f), data)?;
    }
    let file_name = dir.join(format!("{name}.yinse.json")).display().to_string();
    let loaded = if is_rack {
        muser_engine::rack::load(&file_name).map(|r| (r.file.name.clone(), r.summary(), r.macro_names().join(", ")))
    } else {
        muser_engine::yinse_synth::load(&file_name).map(|i| (i.name.clone(), i.summary(), i.macro_names().join(", ")))
    };
    match loaded {
        Ok((title, summary, macros)) => {
            say_source(&spec, &dir, &meta, &from, repo);
            println!("  {title}: {summary}");
            if !macros.is_empty() {
                println!("  macros: {macros}");
            }
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            bail!("{spec}: {e}");
        }
    }
    if depth == 0 {
        println!("Use it with \"instrument\": \"{spec}\".");
    }
    Ok(())
}

pub fn install(what: &str, repo: &str, force: bool) -> Result<()> {
    let w = what.trim().trim_start_matches("yinse:");
    if w.starts_with("wavetable/") {
        wavetable(w, repo, force)?;
        println!("Use it with \"tables\": {{ \"a\": \"yinse:{w}\" }} in a synth file, or \"instrument_params\": {{ \"table1\": \"yinse:{w}\" }} on a track.");
        Ok(())
    } else {
        synth(w, repo, force, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_an_instrument_needs() {
        let doc = json!({ "base": "yinse:synth/a/b", "tables": { "x": "yinse:wavetable/a/t", "y": { "wav": "mine.wav" }, "z": "saw", "bad": { "wav": "../up.wav" } },
            "layers": [{ "base": "yinse:synth/a/c", "tables": { "q": "yinse:wavetable/a/u" } }] });
        assert_eq!(
            needs(&doc),
            (vec!["wavetable/a/t".to_string(), "wavetable/a/u".into()], vec!["synth/a/b".to_string(), "synth/a/c".into()], vec!["mine.wav".to_string()])
        );
        assert!(is_ours("synth/a/b") && is_ours("yinse:wavetable/a/b") && !is_ours("strike/grand-piano") && !is_ours("synth/x.yinse.json"));
        let index = json!({ "instruments": [{ "spec": "yinse:synth/a/b" }], "wavetables": [], "external": { "instruments": [{ "spec": "yinse:synth/z/y", "repo": "z/sounds" }] } });
        assert_eq!(home_of(&index, "me/lib", "yinse:synth/a/b", "instruments").unwrap(), "me/lib");
        assert_eq!(home_of(&index, "me/lib", "yinse:synth/z/y", "instruments").unwrap(), "z/sounds");
        assert!(home_of(&index, "me/lib", "yinse:synth/no/one", "instruments").is_err());
    }
}
