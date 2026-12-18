//! 音色库里的效果器数据（muser-yinse 的 `effects/<类>/<作者>/<名>/<名>.yinse.json` 和旁边的 `meta.json`）。
//!
//! 引擎里是算法（音箱的前级 / 音色电路 / 后级怎么算、哇音的滤波器怎么算），每一台音箱、每一只箱体、每一块踏板量出来的数在库里，
//! 和乐器一样：写成 `yinse:amp/<作者>/<名>`、`yinse:cabinet/…`、`yinse:pedal/…`，在 [`crate::modal::roots`] 的每个库里找；
//! `yinse:` 后面也可以直接是一个文件。库里没有时用引擎里最朴素的那一个顶上（见各效果器），并在 [`missing`] 里报出来。

use serde::Serialize;
use std::path::{Path, PathBuf};

/// 效果器数据的几类（库里 `effects/` 下面的目录名，也是 `yinse:` 后面的第一段）。
pub const KINDS: [&str; 3] = ["amp", "cabinet", "pedal"];

/// `yinse:amp/…` 这样的写法是不是指音色库里的效果器数据。
pub fn is_spec(spec: &str) -> bool {
    spec.trim().starts_with("yinse:")
}

/// `yinse:<类>/<作者>/<名>` → 库里的文件；`yinse:<文件>` → 那个文件。找不到是 None。
pub fn resolve(spec: &str) -> Option<PathBuf> {
    let rel = spec.trim().strip_prefix("yinse:")?.trim();
    if rel.ends_with(".json") {
        let p = match rel.strip_prefix("~/") {
            Some(rest) => std::env::var_os("HOME").map_or_else(|| PathBuf::from(rel), |h| PathBuf::from(h).join(rest)),
            None => PathBuf::from(rel),
        };
        return p.is_file().then_some(p);
    }
    let name = rel.rsplit('/').next()?;
    crate::modal::roots().into_iter().map(|root| root.join("effects").join(rel).join(format!("{name}.yinse.json"))).find(|p| p.is_file())
}

/// 读一份效果器数据，`format` 要对得上。库里没有这一件时是 `Ok(None)`（调用的地方用朴素的那个顶上）；文件坏了、不是这一类是错误。
pub fn load<T: serde::de::DeserializeOwned>(spec: &str, format: &str) -> Result<Option<T>, String> {
    let Some(path) = resolve(spec) else { return Ok(None) };
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if v["format"] != format {
        return Err(format!("'{spec}' ({}) is not a {format} file (it says format {})", path.display(), v["format"]));
    }
    serde_json::from_value(v).map(Some).map_err(|e| format!("{}: {e}", path.display()))
}

/// 库里的一件效果器数据。
#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    /// 写进效果器里的值：`yinse:amp/<作者>/<名>`。
    pub spec: String,
    pub name: String,
    /// amp / cabinet / pedal。
    pub kind: String,
    /// 文件里写的格式（`muser-yinse-wah` …）：同是 pedal，哇音、弹簧箱、旋转音箱各是各的
    pub format: String,
    pub description: String,
    /// 这些数是不是对着录音量出来的（不是的话是照通常的做法定的）。
    pub measured: bool,
    pub license: String,
    pub source: String,
    pub path: PathBuf,
}

/// 列出所有库的效果器数据（按写法排序；同名的只取前面的库）。
pub fn library() -> Vec<Entry> {
    let dirs = |p: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        v.sort();
        v
    };
    let base = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut out: Vec<Entry> = Vec::new();
    for root in crate::modal::roots() {
        for kind in dirs(&root.join("effects")) {
            for owner in dirs(&kind) {
                for dir in dirs(&owner) {
                    let n = base(&dir);
                    let path = dir.join(format!("{n}.yinse.json"));
                    let spec = format!("yinse:{}/{}/{n}", base(&kind), base(&owner));
                    if !path.is_file() || out.iter().any(|e| e.spec == spec) {
                        continue;
                    }
                    let meta: serde_json::Value =
                        std::fs::read_to_string(dir.join("meta.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
                    let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
                    let zh = text(&meta["zh"]);
                    out.push(Entry {
                        spec,
                        name: if zh.is_empty() { n.clone() } else { format!("{n} ({zh})") },
                        kind: base(&kind),
                        format: std::fs::read_to_string(&path)
                            .ok()
                            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                            .map(|v| text(&v["format"]))
                            .unwrap_or_default(),
                        description: text(&meta["description"]),
                        measured: meta["measured"].as_bool().unwrap_or(false),
                        license: text(&meta["source"]["license"]),
                        source: [text(&meta["source"]["title"]), text(&meta["source"]["author"])]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(", "),
                        path,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.spec.cmp(&b.spec));
    out
}

/// 工程里写了、这台机器的库里没有的效果器数据：哪儿写的、写的什么、用什么顶上了。
pub fn missing(project: &muser_core::Project) -> Vec<String> {
    use muser_core::Effect;
    let mut out = Vec::new();
    let mut look = |at: String, e: &Effect| {
        let mut one = |field: &str, spec: &str, with: &str| {
            if is_spec(spec) && resolve(spec).is_none() {
                out.push(format!(
                    "{at}: {field} '{spec}' is not in the yinse libraries on this machine, using {with} instead (install it: `muser yinse install {}`)",
                    spec.trim().trim_start_matches("yinse:")
                ));
            }
        };
        match e {
            Effect::Amp { model, cabinet, .. } => {
                one("amp model", model, "the plain built-in amp");
                one("cabinet", cabinet, "the plain built-in cabinet");
            }
            Effect::Cabinet { ir, .. } => one("cabinet", ir, "the plain built-in cabinet"),
            Effect::Wah { model, .. } => one("wah model", model, "the built-in sweep (400 Hz - 2.2 kHz)"),
            Effect::SpringReverb { model, .. } => one("spring tank", model, "the plain built-in tank"),
            Effect::Rotary { model, .. } => one("rotary speaker", model, "the plain built-in one"),
            Effect::Distortion { model, .. } => one("distortion pedal", model, "the built-in mode"),
            _ => {}
        }
    };
    for (ti, t) in project.tracks.iter().enumerate() {
        for (i, fx) in t.effects.iter().enumerate() {
            look(format!("tracks[{ti}].effects[{i}]"), &fx.effect);
        }
    }
    for (bi, b) in project.buses.iter().enumerate() {
        for (i, fx) in b.effects.iter().enumerate() {
            look(format!("buses[{bi}].effects[{i}]"), &fx.effect);
        }
    }
    for (i, fx) in project.master_effects.iter().enumerate() {
        look(format!("master_effects[{i}]"), &fx.effect);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 库里没有的机型：不报错，用朴素的那一台，[`missing`] 里说清楚是哪儿写的、装的命令是什么。写在文件里的：读得到；格式不对的：报错。
    #[test]
    fn a_model_not_in_the_library_is_a_warning_and_a_plain_amp() {
        let none = "yinse:amp/nobody/not-there";
        assert!(resolve(none).is_none());
        assert_eq!(crate::amp::AmpModel::load(none).unwrap().name, "plain");
        assert_eq!(crate::amp::CabinetModel::load("yinse:cabinet/nobody/not-there").unwrap().unwrap().name, "plain");
        assert!(crate::amp::CabinetModel::load("none").unwrap().is_none());
        let p: muser_core::Project = serde_json::from_value(serde_json::json!({ "tempo": 120, "tracks": [{ "name": "g", "instrument": "guitar.steel",
            "effects": [{ "type": "amp", "model": none }, { "type": "wah" }], "clips": [] }] }))
        .unwrap();
        let w = missing(&p);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("tracks[0].effects[0]") && w[0].contains("muser yinse install amp/nobody/not-there"), "{}", w[0]);

        let dir = std::env::temp_dir().join(format!("muser-fx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mine.yinse.json");
        let mut m = crate::amp::AmpModel::plain();
        m.name = "mine".into();
        m.stages = vec!["soft".into(), "tanh".into()];
        std::fs::write(&file, serde_json::to_string(&m).unwrap()).unwrap();
        let spec = format!("yinse:{}", file.display());
        assert_eq!(crate::amp::AmpModel::load(&spec).unwrap().stages.len(), 2);
        // 拿音箱的文件当箱体：格式不对
        let e = crate::amp::CabinetModel::load(&spec).unwrap_err();
        assert!(e.contains("muser-yinse-cabinet"), "{e}");
        // 数不在范围里
        m.stages = vec!["fuzz".into()];
        std::fs::write(&file, serde_json::to_string(&m).unwrap()).unwrap();
        assert!(crate::amp::AmpModel::load(&spec).unwrap_err().contains("fuzz"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
