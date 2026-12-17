//! `muser yinse edit`：波表音色的编辑页——看波表、拖位置、画包络和 LFO、连调制、试听、体检。
//!
//! 自己做的音色存在本机的音色库里（`$MUSER_HOME/yinse/instruments/synth/local/<名字>/`，默认 `~/.local/share/muser/yinse/…`）：哪个工程都能用。
//! 工程旁边 `yinse/` 里的（跟着工程走的那一份，`muser export-project` 拷出来的、agent 做的）也能改。
//! 别的库里的音色（官方库、`$MUSER_YINSE_PATH`、装下来的别人的）只能看、能听；要改就"照着它做一件自己的"——
//! 写一个照着它的文件（`base`），只记改了的那几样。
//! 试听和体检用的是还没存盘的样子：写成一个临时文件，照平常的路渲染。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use muser_engine::{modal, yinse_synth as ys, RenderSettings};
use serde_json::{json, Map, Value};

use crate::web::{header, host_allowed, query, read_body, respond_json};

const PAGE: &str = include_str!("synth_edit.html");

struct State {
    /// 存自己的音色的库：本机的音色库。
    home: PathBuf,
    /// 工程旁边的 `yinse/`（没有工程就是运行的这个目录里的）：里面的也能改。
    beside: PathBuf,
    project: Option<PathBuf>,
    draft: PathBuf,
    /// 现弹现响：接在声卡上的那件乐器（页面上打开键盘演奏才有）。
    #[cfg(feature = "device")]
    keys: std::sync::Mutex<Option<muser_engine::keys::Keys>>,
}

fn name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 48 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn same(a: &Path, b: &Path) -> bool {
    a.canonicalize().ok().zip(b.canonicalize().ok()).is_some_and(|(a, b)| a == b)
}

/// 写成文件的样子：`format` 和 `name` 在最前面（认文件是哪一种的时候只看开头一小段；人看也顺）。
fn file_text(doc: &Value) -> String {
    let mut rest = doc.clone();
    let mut head = String::from("{\n");
    for k in ["format", "name", "zh", "description", "base"] {
        if let Some(v) = rest.as_object_mut().and_then(|o| o.remove(k)) {
            head.push_str(&format!("  {}: {},\n", json!(k), v));
        }
    }
    let body = serde_json::to_string_pretty(&rest).unwrap_or_else(|_| "{}".into());
    match body.strip_prefix("{\n") {
        Some(b) => head + b + "\n",
        // 别的什么都没有
        None => head.trim_end_matches(",\n").to_string() + "\n}\n",
    }
}

/// 这个文件是不是在自己的库里（能改）。
fn mine(state: &State, path: &Path) -> bool {
    let within = |root: &Path| path.starts_with(root) || path.canonicalize().is_ok_and(|p| root.canonicalize().is_ok_and(|h| p.starts_with(h)));
    // 本机库里只有 local 这个作者名下的是自己做的（装下来的别人的音色也在这个库里）
    // 本机库里 local 名下的（以前的位置里的也算）、工程旁边的
    let local = |lib: PathBuf, family: &str| lib.join("instruments").join(family).join("local");
    ["synth", "rack"].iter().any(|f| within(&local(state.home.clone(), f)) || within(&local(modal::old_library(), f))) || within(&state.beside)
}

/// 各个库里的波表音色和波表：先找到的算数（工程旁边的在最前）。
fn list(state: &State) -> Value {
    let (mut mine, mut library, mut tables) = (Vec::new(), Vec::new(), Vec::new());
    let mut seen = std::collections::BTreeSet::new();
    let dirs = |p: PathBuf| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        v.sort();
        v
    };
    let last = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut roots = vec![state.beside.clone(), state.home.clone()];
    roots.extend(modal::roots().into_iter().filter(|r| !same(r, &state.home) && !same(r, &state.beside)));
    for root in roots {
        let (beside, home) = (same(&root, &state.beside), same(&root, &state.home));
        for (family, owner) in ["synth", "rack"].into_iter().flat_map(|f| dirs(root.join("instruments").join(f)).into_iter().map(move |o| (f, o))) {
            for dir in dirs(owner.clone()) {
                let (o, n) = (last(&owner), last(&dir));
                let spec = format!("yinse:{family}/{o}/{n}");
                let Ok(text) = std::fs::read_to_string(dir.join(format!("{n}.yinse.json"))) else { continue };
                let Ok(doc) = serde_json::from_str::<Value>(&text) else { continue };
                if (doc["format"] != ys::FORMAT && doc["format"] != muser_engine::rack::FORMAT) || !seen.insert(spec.clone()) {
                    continue;
                }
                let own = beside || (home && o == "local");
                let entry = json!({ "spec": spec, "name": n, "owner": o, "zh": doc["zh"], "description": doc["description"], "base": doc["base"],
                    "layers": doc["layers"].as_array().map_or(0, Vec::len), "beside": beside,
                    "kind": family, "devices": doc["devices"].as_array().map_or(0, Vec::len) });
                if own { &mut mine } else { &mut library }.push(entry);
            }
        }
        for owner in dirs(root.join("wavetables")) {
            for dir in dirs(owner.clone()) {
                let (o, n) = (last(&owner), last(&dir));
                let spec = format!("yinse:wavetable/{o}/{n}");
                if !dir.join(format!("{n}.wav")).is_file() || !seen.insert(spec.clone()) {
                    continue;
                }
                let meta: Value = std::fs::read_to_string(dir.join("meta.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
                tables.push(
                    json!({ "spec": spec, "name": n, "owner": o, "zh": meta["zh"], "frames": meta["frames"], "description": meta["description"], "mine": beside || (home && o == "local") }),
                );
            }
        }
    }
    json!({ "home": state.home.display().to_string(), "beside": state.beside.display().to_string(), "project": state.project.as_ref().map(|p| p.display().to_string()),
        "mine": mine, "library": library, "wavetables": tables,
        "live": cfg!(feature = "device"), "basic": ["sine", "triangle", "saw", "square"], "warps": ys::WARPS, "filters": ys::FILTERS })
}

fn rel_of(spec: &str) -> Result<&str, String> {
    spec.trim()
        .strip_prefix("yinse:")
        .filter(|r| r.starts_with("synth/") || r.starts_with("rack/"))
        .ok_or_else(|| format!("'{spec}' is not a yinse synth instrument or rack"))
}

/// 一台设备上能拧的旋钮：（名字、最小、最大、默认）。乐器的看它是哪一种；效果器的照它的说明表。
fn device_knobs(device: &Value) -> Value {
    let knob = |name: &str, min: f64, max: f64, default: f64, unit: &str| json!({ "name": name, "min": min, "max": max, "default": default, "unit": unit });
    match device["type"].as_str().unwrap_or("") {
        "instrument" => {
            let name = device["instrument"].as_str().unwrap_or("");
            let mut out = Vec::new();
            if let Some(rel) = name.strip_prefix("yinse:") {
                if muser_engine::rack::is_rack(rel) {
                    if let Ok(r) = muser_engine::rack::load(rel) {
                        out.extend(r.file.macros.iter().map(|m| knob(&m.name, 0.0, 1.0, m.value, "")));
                    }
                } else if ys::is_synth(rel) {
                    if let Ok(i) = ys::load(rel) {
                        let p = &i.layers[0].loaded.patch;
                        out.extend(p.macros.iter().filter(|m| !m.name.is_empty()).map(|m| knob(&m.name, 0.0, 1.0, m.value, "")));
                        out.extend(
                            ys::PARAMS
                                .iter()
                                .filter(|p| !p.0.starts_with("macro") && p.0 != "glide")
                                .map(|(n, lo, hi, _)| knob(n, *lo, *hi, if *n == "cutoff" { 1.0 } else { 0.0 }, "")),
                        );
                    }
                }
            }
            if out.is_empty() {
                if let Some(info) = muser_engine::instrument::describe(name) {
                    for p in info.params {
                        let v = serde_json::to_value(&p).unwrap_or(Value::Null);
                        if let (Some(n), Some(lo), Some(hi)) = (v["name"].as_str(), v["min"].as_f64(), v["max"].as_f64()) {
                            out.push(knob(n, lo, hi, v["current"].as_f64().unwrap_or(lo), v["unit"].as_str().unwrap_or("")));
                        }
                    }
                }
            }
            json!({ "knobs": out, "title": name })
        }
        "effect" => {
            let kind = device["effect"]["type"].as_str().unwrap_or("");
            let spec = muser_core::effect_spec(kind);
            json!({ "title": kind, "summary": spec.map(|s| s.summary),
                "knobs": spec.map(|s| s.params.iter().map(|p| knob(p.name, p.min, p.max, p.default, p.unit)).collect::<Vec<_>>()).unwrap_or_default(),
                "choices": spec.map(|s| s.choices.iter().map(|c| json!({ "name": c.name, "default": c.default, "choices": c.choices })).collect::<Vec<_>>()).unwrap_or_default() })
        }
        "mix" => json!({ "title": "mix", "knobs": [knob("gain_db", -60.0, 24.0, 0.0, "dB")] }),
        "math" => json!({ "title": "math", "knobs": [], "choices": [{ "name": "op", "default": "add", "choices": muser_engine::rack::OPS }] }),
        "lfo" => json!({ "title": "lfo", "knobs": [knob("rate", 0.01, 40.0, 2.0, "Hz"), knob("beats", 0.0625, 32.0, 1.0, "beats")],
            "choices": [{ "name": "shape", "default": "sine", "choices": muser_engine::rack::SHAPES }] }),
        "follower" => json!({ "title": "follower", "knobs": [knob("attack", 0.001, 1.0, 0.005, "s"), knob("release", 0.01, 4.0, 0.15, "s")] }),
        _ => json!({ "knobs": [] }),
    }
}

/// 一台机架现在的样子：它的文件、每台设备上有哪些旋钮、能不能改。
fn open_rack(state: &State, spec: &str, rel: &str) -> Result<Value, String> {
    let path = modal::resolve(rel);
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?).map_err(|e| e.to_string())?;
    let rack = muser_engine::rack::load(rel)?;
    let info: Map<String, Value> =
        doc["devices"].as_array().into_iter().flatten().map(|d| (d["id"].as_str().unwrap_or("").to_string(), device_knobs(d))).collect();
    Ok(
        json!({ "spec": spec, "kind": "rack", "path": path.display().to_string(), "editable": mine(state, &path), "zh": doc["zh"], "description": doc["description"],
        "rack": doc, "info": info, "range": rack.file.range, "summary": rack.summary() }),
    )
}

/// 能放进机架的东西：效果器（名字和一句话）、乐器（内置的名字）。库里的音色和机架页面自己有清单。
fn catalog() -> Value {
    json!({ "effects": muser_core::EFFECT_SPECS.iter().map(|s| json!({ "name": s.name, "summary": s.summary })).collect::<Vec<_>>(),
        "builtin": muser_engine::instrument::available(), "ops": muser_engine::rack::OPS, "shapes": muser_engine::rack::SHAPES })
}

/// 一件音色现在的样子：各样东西的值、它每张表的形状、能不能改。
fn open(state: &State, spec: &str) -> Result<Value, String> {
    let rel = rel_of(spec)?;
    if muser_engine::rack::is_rack(rel) {
        return open_rack(state, spec, rel);
    }
    let path = modal::resolve(rel);
    let own: Value = serde_json::from_str(&std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?).map_err(|e| e.to_string())?;
    let inst = ys::load(rel)?;
    let patch = ys::patch_value(inst);
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut shapes = Map::new();
    for (k, t) in patch["tables"].as_object().into_iter().flatten() {
        shapes.insert(k.clone(), json!(ys::table_shape(t, dir, 128, 24)?));
    }
    Ok(json!({ "spec": spec, "path": path.display().to_string(), "editable": mine(state, &path),
        "base": own["base"], "zh": own["zh"], "description": own["description"], "patch": patch, "shapes": shapes,
        "layers": own["layers"], "range": inst.range, "summary": inst.summary() }))
}

/// 还没存盘的样子写成临时文件，返回能当乐器写的名字。
fn draft(state: &State, patch: &Value) -> Result<String, String> {
    let mut p = patch.clone();
    p["format"] = json!(ys::FORMAT);
    let text = file_text(&p);
    // 先读一遍：有毛病在这里说，不等到渲染
    ys::parse(&text, &state.draft)?;
    std::fs::write(&state.draft, text).map_err(|e| format!("{}: {e}", state.draft.display()))?;
    Ok(format!("yinse:{}", state.draft.display()))
}

/// 现弹现响的几样事：`on`（打开声卡、换上现在的音色）、`set`（音色改了，换上）、`note`、`bend`、`wheel`、`off`。
#[cfg(feature = "device")]
fn live(state: &State, what: &str, body: &Value) -> Result<Value, String> {
    use muser_engine::keys::Keys;
    let mut slot = state.keys.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let status = |k: &Keys| serde_json::to_value(k.status()).unwrap_or(Value::Null);
    match what {
        "on" | "set" => {
            if slot.is_none() {
                if what == "set" {
                    return Err("not playing".into());
                }
                *slot = Some(Keys::start()?);
            }
            let keys = slot.as_ref().ok_or("no audio device")?;
            let instrument = instrument_of(state, body)?;
            keys.set_instrument(&instrument, &Default::default(), body["tempo"].as_f64().unwrap_or(120.0).clamp(30.0, 300.0))?;
            Ok(status(keys))
        }
        "off" => {
            *slot = None;
            Ok(json!({}))
        }
        _ => {
            let keys = slot.as_ref().ok_or("not playing")?;
            match what {
                "note" => {
                    let key = body["key"].as_u64().unwrap_or(60).min(127) as u8;
                    if body["on"].as_bool().unwrap_or(false) {
                        keys.note_on(key, body["velocity"].as_f64().unwrap_or(0.8) as f32);
                    } else {
                        keys.note_off(key);
                    }
                }
                "bend" => keys.bend(body["value"].as_i64().unwrap_or(0).clamp(-8192, 8191) as i16),
                "wheel" => keys.wheel(body["value"].as_u64().unwrap_or(0).min(127) as u8),
                "all-off" => keys.all_off(),
                "status" => return Ok(status(keys)),
                _ => return Err("not found".into()),
            }
            Ok(json!({}))
        }
    }
}

#[cfg(not(feature = "device"))]
fn live(_: &State, _: &str, _: &Value) -> Result<Value, String> {
    Err("this build of muser has no audio device support".into())
}

fn instrument_of(state: &State, body: &Value) -> Result<String, String> {
    if body["rack"].is_object() {
        let mut r = body["rack"].clone();
        r["format"] = json!(muser_engine::rack::FORMAT);
        let text = file_text(&r);
        muser_engine::rack::parse(&text, &state.draft)?;
        std::fs::write(&state.draft, text).map_err(|e| format!("{}: {e}", state.draft.display()))?;
        return Ok(format!("yinse:{}", state.draft.display()));
    }
    match &body["patch"] {
        Value::Null => body["spec"].as_str().map(str::to_string).ok_or_else(|| "spec or patch".to_string()),
        p => draft(state, p),
    }
}

/// 弹几个音听听：`notes` 是 [[音, 第几拍起, 几拍, 力度], …]。
fn play(state: &State, body: &Value) -> Result<Vec<u8>, String> {
    let instrument = instrument_of(state, body)?;
    let tempo = body["tempo"].as_f64().unwrap_or(120.0).clamp(30.0, 300.0);
    let mut end = 0.0f64;
    let notes: Vec<Value> = body["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
        .map(|n| {
            // 键盘演奏用的那一份是一个键一段、隔开排着的：排得远
            let (start, len) = (n[1].as_f64().unwrap_or(0.0).clamp(0.0, 2048.0), n[2].as_f64().unwrap_or(1.0).clamp(0.05, 32.0));
            end = end.max(start + len);
            json!({ "pitch": n[0].as_i64().unwrap_or(60).clamp(0, 127), "start": start, "length": len, "velocity": n[3].as_f64().unwrap_or(0.8).clamp(0.05, 1.0) })
        })
        .collect();
    if notes.is_empty() {
        return Err("no notes".into());
    }
    let v = json!({ "name": "try", "tempo": tempo, "master_effects": [{ "type": "limiter", "ceiling_db": -1.0 }],
        "tracks": [{ "name": "a", "instrument": instrument, "instrument_params": body["params"].as_object().cloned().unwrap_or_default(),
                     "clips": [{ "start": 0, "length": end + 1.0, "notes": notes }] }] });
    let project: muser_core::Project = serde_json::from_value(v).map_err(|e| e.to_string())?;
    let sr = 48_000u32;
    let audio =
        muser_engine::render(&project, RenderSettings { sample_rate: sr, tail_seconds: 2.5, ..RenderSettings::default() }).map_err(|e| format!("{e}"))?;
    Ok(crate::voice::wav_bytes(&crate::poly::pcm16(&audio), sr, 2))
}

/// `want` 比 `base` 改了什么，写成叠在 `base` 上的那一份（见 `yinse_synth::merge` 的规矩）。写不出来（比如列表变短了）就是 None。
fn overlay(base: &Value, want: &Value) -> Option<Value> {
    match (base, want) {
        (Value::Object(b), Value::Object(w)) => {
            let mut out = Map::new();
            for (k, v) in w {
                match b.get(k) {
                    Some(old) if old == v => {}
                    Some(old) => {
                        out.insert(k.clone(), overlay(old, v)?);
                    }
                    None => {
                        out.insert(k.clone(), v.clone());
                    }
                }
            }
            // base 里有、这里没有的：叠不掉
            b.keys().all(|k| w.contains_key(k)).then_some(Value::Object(out))
        }
        (Value::Array(b), Value::Array(w)) => {
            let objects = b.iter().chain(w.iter()).all(Value::is_object);
            if objects && !w.is_empty() && w.len() == b.len() {
                Some(Value::Array(b.iter().zip(w).map(|(b, w)| overlay(b, w)).collect::<Option<Vec<_>>>()?))
            } else if w.len() > b.len() || !objects || (b.is_empty() && w.is_empty()) {
                // 长了、或者不是对象的列表：整个换（空的换不掉有东西的）
                (!w.is_empty() || b.is_empty()).then(|| want.clone())
            } else {
                None
            }
        }
        _ => Some(want.clone()),
    }
}

/// 存盘：照着别的音色的（有 `base`）只记改了的；记不下来、或者本来就是整个写的，就整个写。
fn save(state: &State, body: &Value) -> Result<Value, String> {
    let spec = body["spec"].as_str().ok_or("spec")?;
    let path = modal::resolve(rel_of(spec)?);
    let dir = path.parent().ok_or("no folder")?.to_path_buf();
    if !mine(state, &path) {
        return Err("this instrument is in a library: make your own from it first".into());
    }
    let own: Value = serde_json::from_str(&std::fs::read_to_string(&path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let name = own["name"].as_str().unwrap_or("").to_string();
    if body["rack"].is_object() {
        let mut r = body["rack"].clone();
        r["format"] = json!(muser_engine::rack::FORMAT);
        r["name"] = json!(name);
        for k in ["zh", "description"] {
            if let Some(t) = body[k].as_str() {
                r[k] = json!(t);
            }
        }
        let text = file_text(&r);
        muser_engine::rack::parse(&text, &path)?;
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok(json!({ "saved": path.display().to_string(), "how": "whole" }));
    }
    let mut want = body["patch"].clone();
    want["format"] = json!(ys::FORMAT);
    want["name"] = json!(name);
    for k in ["zh", "description"] {
        if let Some(t) = body[k].as_str() {
            want[k] = json!(t);
        }
    }
    // 读一遍，取读好以后的样子（没写的都补上了）
    let read = |v: &Value| -> Result<Value, String> { Ok(ys::patch_value(&ys::parse(&v.to_string(), &path)?)) };
    let full = read(&want)?;
    // 自己文件夹里的 wav 写回相对的名字
    let local = |mut v: Value| -> Value {
        for t in v.get_mut("tables").and_then(Value::as_object_mut).into_iter().flat_map(|m| m.values_mut()) {
            if let Some(w) = t.get("wav").and_then(Value::as_str).and_then(|w| Path::new(w).strip_prefix(&dir).ok().map(|p| p.display().to_string())) {
                t["wav"] = json!(w);
            }
        }
        v
    };
    let mut how = "whole";
    let mut doc = local(full.clone());
    if let Some(base) = own["base"].as_str() {
        let base_inst = ys::load(base.trim().strip_prefix("yinse:").unwrap_or(base))?;
        let mut from = ys::patch_value(base_inst);
        // 说明、来源不跟着 base 走；名字是自己的
        for k in ["zh", "description", "source", "license"] {
            from[k] = json!("");
        }
        from["name"] = json!(name);
        if let Some(Value::Object(mut over)) = overlay(&from, &full) {
            over.insert("format".into(), json!(ys::FORMAT));
            over.insert("name".into(), json!(name));
            over.insert("base".into(), json!(base));
            let over = local(Value::Object(over));
            // 叠回去读出来和要的一样才算数
            if read(&over).is_ok_and(|got| got == full) {
                (doc, how) = (over, "changes");
            }
        }
    }
    if how == "whole" {
        // 整个写的：空的说明、默认的零碎不必留
        if let Some(o) = doc.as_object_mut() {
            o.retain(|k, v| !(matches!(k.as_str(), "zh" | "description" | "source" | "license") && v.as_str() == Some("")) && !(k == "range" && v.is_null()));
        }
    }
    let text = file_text(&doc);
    ys::parse(&text, &path)?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(json!({ "saved": path.display().to_string(), "how": how }))
}

/// 做一件自己的：照着库里的一件（`from`），或者从一个最简单的开始。
fn create(state: &State, body: &Value) -> Result<Value, String> {
    let name = body["name"].as_str().unwrap_or("").trim().to_string();
    if !name_ok(&name) {
        return Err("a name of lower-case letters, digits, - and _".into());
    }
    let as_rack = body["kind"] == "rack" || body["from"].as_str().is_some_and(|f| f.starts_with("yinse:rack/"));
    let family = if as_rack { "rack" } else { "synth" };
    let dir = state.home.join("instruments").join(family).join("local").join(&name);
    let file = dir.join(format!("{name}.yinse.json"));
    if file.exists() {
        return Err(format!("yinse:{family}/local/{name} already exists"));
    }
    let doc = match body["from"].as_str() {
        Some(from) => {
            let rel = rel_of(from)?;
            let src = modal::resolve(rel);
            if mine(state, &src) || as_rack {
                // 自己的一件再抄一份：整个抄，连它文件夹里的 wav
                let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&src).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
                v["name"] = json!(name);
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                for e in std::fs::read_dir(src.parent().unwrap_or(Path::new("."))).into_iter().flatten().flatten() {
                    if e.path().extension().is_some_and(|x| x == "wav") {
                        let _ = std::fs::copy(e.path(), dir.join(e.file_name()));
                    }
                }
                v
            } else {
                ys::load(rel)?;
                json!({ "format": ys::FORMAT, "name": name, "description": "", "base": from })
            }
        }
        None if as_rack => json!({ "format": muser_engine::rack::FORMAT, "name": name, "description": "", "range": [36, 96], "macros": [],
            "devices": [{ "id": "synth", "type": "instrument", "instrument": "yinse:synth/cloudbeer/supersaw" },
                        { "id": "hall", "type": "effect", "effect": { "type": "reverb", "size": 0.7, "decay_seconds": 2.5, "mix": 0.2 } }],
            "cables": [{ "from": "synth", "to": "hall" }, { "from": "hall", "to": "out" }] }),
        None => json!({ "format": ys::FORMAT, "name": name, "description": "", "range": [36, 96], "tables": { "a": "saw" },
            "osc": [{ "table": "a", "level": 0.8 }, { "table": "a", "level": 0.0 }],
            "filter": { "model": "lp24", "cutoff": 2500.0, "resonance": 0.15 },
            "env": { "amp": { "attack": 0.005, "decay": 0.3, "sustain": 0.8, "release": 0.2 } } }),
    };
    let text = file_text(&doc);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(&file, &text).map_err(|e| e.to_string())?;
    let loaded = if as_rack { muser_engine::rack::load(&file.display().to_string()).map(|_| ()) } else { ys::load(&file.display().to_string()).map(|_| ()) };
    if let Err(e) = loaded {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    Ok(json!({ "spec": format!("yinse:{family}/local/{name}") }))
}

fn handle(mut req: tiny_http::Request, port: u16, state: &State) {
    use tiny_http::Method;
    if !host_allowed(&req, port) {
        respond_json(req, 403, &json!({ "error": "only requests from the local page are accepted" }));
        return;
    }
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("").to_string();
    let q: std::collections::BTreeMap<String, String> = query(&url).into_iter().map(|(k, v)| (k, crate::poly::percent_decode(&v))).collect();
    let body: Value = if *req.method() == Method::Post { read_body(&mut req).unwrap_or(Value::Null) } else { Value::Null };
    let answer = |req: tiny_http::Request, r: Result<Value, String>| match r {
        Ok(v) => respond_json(req, 200, &v),
        Err(e) => respond_json(req, 400, &json!({ "error": e })),
    };
    match (req.method().clone(), path.as_str()) {
        (Method::Get, "/") => {
            let r = tiny_http::Response::from_string(crate::web::themed(PAGE))
                .with_header(header("Content-Type", "text/html; charset=utf-8"))
                .with_header(header("Cache-Control", "no-store"));
            let _ = req.respond(r);
        }
        (Method::Get, "/api/list") => respond_json(req, 200, &list(state)),
        (Method::Get, "/api/open") => answer(req, open(state, q.get("spec").map_or("", String::as_str))),
        (Method::Get, "/api/catalog") => respond_json(req, 200, &catalog()),
        (Method::Post, "/api/device") => respond_json(req, 200, &device_knobs(&body)),
        (Method::Post, "/api/shape") => answer(req, ys::table_shape(&body["table"], &state.home, 128, 24).map(|s| json!({ "shape": s }))),
        (Method::Post, "/api/play") => match play(state, &body) {
            Ok(wav) => {
                let r = tiny_http::Response::from_data(wav).with_header(header("Content-Type", "audio/wav")).with_header(header("Cache-Control", "no-store"));
                let _ = req.respond(r);
            }
            Err(e) => respond_json(req, 400, &json!({ "error": e })),
        },
        (Method::Post, "/api/check") => {
            let r = instrument_of(state, &body).and_then(|i| {
                let pitch = body["pitch"].as_u64().map(|p| p.min(127) as u8);
                muser_engine::synth_check::check(&i, &Default::default(), pitch, body["tempo"].as_f64().unwrap_or(120.0), 8.0)
            });
            answer(req, r.map(|r| json!({ "text": muser_engine::synth_check::text(&r).lines().skip(1).collect::<Vec<_>>().join("\n") })));
        }
        (Method::Post, p) if p.starts_with("/api/live/") => answer(req, live(state, &p["/api/live/".len()..], &body)),
        (Method::Post, "/api/save") => answer(req, save(state, &body)),
        (Method::Post, "/api/create") => answer(req, create(state, &body)),
        _ => respond_json(req, 404, &json!({ "error": "not found" })),
    }
}

pub fn run(project: Option<String>, port: u16, open_page: bool) -> Result<()> {
    let project = project.map(|p| std::path::absolute(&p).unwrap_or_else(|_| PathBuf::from(p)));
    let beside = match &project {
        Some(p) => p.parent().unwrap_or(Path::new(".")).join("yinse"),
        None => std::path::absolute("yinse").unwrap_or_else(|_| PathBuf::from("yinse")),
    };
    muser_core::note_local_yinse(&beside);
    let home = modal::user_library();
    let (server, port) = crate::web::bind(port)?;
    let state = State {
        home,
        beside,
        project,
        draft: std::env::temp_dir().join(format!("muser-synth-edit-{port}.yinse.json")),
        #[cfg(feature = "device")]
        keys: std::sync::Mutex::new(None),
    };
    let url = format!("http://127.0.0.1:{port}/");
    println!("muser yinse edit started: {url}  (local only, no auth; Ctrl+C to quit)");
    println!("your instruments are saved in {} (this machine's library: every project finds them)", state.home.display());
    if open_page {
        crate::web::open_browser(&url);
    }
    let (server, state) = (Arc::new(server), Arc::new(state));
    for req in server.incoming_requests() {
        let state = state.clone();
        std::thread::spawn(move || handle(req, port, &state));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_changes_are_written() {
        let base = json!({ "name": "a", "filter": { "cutoff": 400.0, "model": "lp24" }, "osc": [{ "level": 0.8, "fm": 0.0 }, { "level": 0.2, "fm": 0.0 }],
            "mod": [{ "source": "lfo1", "target": "pitch", "amount": 1.0 }], "lfo": [], "range": [24, 60] });
        // 改一个数、第二个振荡器的一样、多一条调制
        let mut want = base.clone();
        want["filter"]["cutoff"] = json!(900.0);
        want["osc"][1]["fm"] = json!(0.3);
        want["mod"].as_array_mut().unwrap().push(json!({ "source": "env2", "target": "filter.cutoff", "amount": 2.0 }));
        let over = overlay(&base, &want).unwrap();
        assert_eq!(over, json!({ "filter": { "cutoff": 900.0 }, "osc": [{}, { "fm": 0.3 }], "mod": want["mod"] }));
        // 一样的：什么都不用写
        assert_eq!(overlay(&base, &base).unwrap(), json!({}));
        // 少了一条调制：叠不出来
        let mut fewer = base.clone();
        fewer["mod"] = json!([]);
        assert!(overlay(&base, &fewer).is_none());
        // 数的列表整个换
        let mut range = base.clone();
        range["range"] = json!([36, 72]);
        assert_eq!(overlay(&base, &range).unwrap(), json!({ "range": [36, 72] }));
        // 文件开头是 format、name
        let text = file_text(&json!({ "osc": [], "name": "x", "format": "muser-yinse-synth", "base": "yinse:synth/a/b" }));
        assert!(
            text.starts_with("{\n  \"format\": \"muser-yinse-synth\",\n  \"name\": \"x\",\n  \"base\"") && serde_json::from_str::<Value>(&text).is_ok(),
            "{text}"
        );
        assert!(serde_json::from_str::<Value>(&file_text(&json!({ "name": "x" }))).is_ok());
        assert!(name_ok("my-bass_2") && !name_ok("My Bass") && !name_ok(""));
    }
}
