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
/// 正面：一件乐器的样子（选音色、六个大旋钮、层、键盘）。上面那个是"高级"。
const FRONT: &str = include_str!("synth_play.html");

pub(crate) struct State {
    /// 存自己的音色的库：本机的音色库。
    home: PathBuf,
    /// 工程旁边的 `yinse/`（没有工程就是运行的这个目录里的）：里面的也能改。
    beside: PathBuf,
    project: Option<PathBuf>,
    draft: PathBuf,
    /// 现弹现响：接在声卡上的那件乐器（页面上打开键盘演奏才有）。
    #[cfg(feature = "device")]
    keys: std::sync::Mutex<Option<muser_engine::keys::Keys>>,
    /// MIDI 键盘：直接进 muser，不经过页面（页面只看）。只有开着页面的那个进程有。
    #[cfg(feature = "device")]
    midi: Option<crate::midi_in::MidiIn>,
    /// 现在弹的是哪件（乐器、参数、速度）：`muser desk` 和页面都来问。
    now: std::sync::Mutex<Option<Value>>,
}

fn name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 48 && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn same(a: &Path, b: &Path) -> bool {
    a.canonicalize().ok().zip(b.canonicalize().ok()).is_some_and(|(a, b)| a == b)
}

/// 写成文件的样子：`format` 和 `name` 在最前面（认文件是哪一种的时候只看开头一小段；人看也顺）。
/// 用没用到新版本才有的东西（两个以上的振荡器、`by`）：整份文件里哪一层用了都算。
fn needs_v2(v: &Value) -> bool {
    match v {
        Value::Object(o) => {
            // 琶音器：超过 64 步，或者有哪一步指定了弹第几个音、拖了不止一步
            let arp = |k: &str| o.get("arp").and_then(|a| a[k].as_array()).cloned().unwrap_or_default();
            o.get("osc").and_then(Value::as_array).is_some_and(|osc| osc.len() > 2 || osc.iter().any(|x| x["by"].as_u64().is_some_and(|b| b > 0)))
                || arp("steps").len() > 64
                || arp("pick").iter().any(|v| v.as_i64() != Some(0))
                || arp("hold").iter().any(|v| v.as_f64() != Some(1.0))
                || o.get("arp").is_some_and(|a| a["bar"].as_f64().is_some_and(|b| b > 0.0))
                || o.values().any(needs_v2)
        }
        Value::Array(a) => a.iter().any(needs_v2),
        _ => false,
    }
}

/// 哪一层用了混合、合并、新的调制目标（0.10.1 没有：写上版本，它才会说"更新 muser"）。
fn needs_v3(v: &Value) -> bool {
    let new_target =
        |t: &str| t == "width" || t.starts_with("vector.") || (t.starts_with("osc") && [".spread", ".phase", ".stereo"].iter().any(|w| t.ends_with(w)));
    v["osc"].as_array().is_some_and(|o| {
        o.iter().any(|o| {
            o["blend"].is_object() || o["join"].is_object() || o["drift"].is_object() || o["snap"].is_object() || o["stereo"].as_f64().is_some_and(|x| x != 0.0)
        })
    }) || v["vector"].is_object()
        || ["env4", "env5", "env6"].iter().any(|k| v["env"][*k].is_object())
        || v["lfo"].as_array().is_some_and(|l| l.len() > 4 || l.iter().any(|l| ["wander", "step", "chaos"].iter().any(|s| l["shape"] == *s)))
        || v["mod"].as_array().is_some_and(|m| {
            m.iter().any(|m| {
                m["target"].as_str().is_some_and(new_target)
                    || m["source"] == "pressure"
                    || m["source"] == "bend"
                    || !m["via"].is_null()
                    || m["curve"].as_f64().is_some_and(|c| c != 0.0)
            })
        })
        || v["layers"].as_array().is_some_and(|l| l.iter().any(needs_v3))
}

pub(crate) fn file_text(doc: &Value) -> String {
    let mut rest = doc.clone();
    if rest["format"] == ys::FORMAT && needs_v3(&rest) {
        rest["version"] = json!(ys::VERSION);
        for l in rest.get_mut("layers").and_then(Value::as_array_mut).into_iter().flatten().filter(|l| needs_v3(l)) {
            l["version"] = json!(ys::VERSION);
        }
    }
    // 用到了新东西的合成器文件写上版本：老的 muser 读到会说"更新 muser"
    if rest["format"].as_str().is_none_or(|f| f == ys::FORMAT) && rest["version"].as_u64().unwrap_or(0) < 2 && needs_v2(&rest) {
        rest["version"] = json!(2);
    }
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
pub(crate) fn mine(state: &State, path: &Path) -> bool {
    let within = |root: &Path| path.starts_with(root) || path.canonicalize().is_ok_and(|p| root.canonicalize().is_ok_and(|h| p.starts_with(h)));
    // 不在任何一个音色库里的文件（从磁盘上直接载入的）：是你自己的东西，就地改
    if !modal::roots().iter().filter(|r| !r.as_os_str().is_empty()).any(|r| within(r)) && !within(&state.beside) {
        return path.is_file();
    }
    // 本机库里只有 local 这个作者名下的是自己做的（装下来的别人的音色也在这个库里）
    // 本机库里 local 名下的（以前的位置里的也算）、工程旁边的
    let local = |lib: PathBuf, family: &str| lib.join("instruments").join(family).join("local");
    ["synth", "rack", "drum", "preset", "slice"].iter().any(|f| within(&local(state.home.clone(), f)) || within(&local(modal::old_library(), f)))
        || within(&state.beside)
}

/// 各个库里的波表音色和波表：先找到的算数（工程旁边的在最前）。
pub(crate) fn list(state: &State) -> Value {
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
        for (family, owner) in ["synth", "rack", "drum"].into_iter().flat_map(|f| dirs(root.join("instruments").join(f)).into_iter().map(move |o| (f, o))) {
            for dir in dirs(owner.clone()) {
                let (o, n) = (last(&owner), last(&dir));
                let spec = format!("yinse:{family}/{o}/{n}");
                let Ok(text) = std::fs::read_to_string(dir.join(format!("{n}.yinse.json"))) else { continue };
                let Ok(doc) = serde_json::from_str::<Value>(&text) else { continue };
                if (doc["format"] != ys::FORMAT && doc["format"] != muser_engine::rack::FORMAT && doc["format"] != muser_engine::drum_machine::FORMAT)
                    || !seen.insert(spec.clone())
                {
                    continue;
                }
                let own = beside || (home && o == "local");
                let entry = json!({ "spec": spec, "name": n, "owner": o, "zh": doc["zh"], "description": doc["description"], "base": doc["base"],
                    "layers": doc["layers"].as_array().map_or(0, Vec::len), "beside": beside,
                    "kind": family, "devices": doc["devices"].as_array().map_or(0, Vec::len), "pieces": doc["pieces"].as_array().map_or(0, Vec::len) });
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
        "live": cfg!(feature = "device"), "basic": ["sine", "triangle", "saw", "square"], "warps": ys::WARPS, "joins": ys::JOINS, "shapes": ys::LFO_SHAPES, "scales": ys::SCALES, "max_lfo": ys::MAX_LFO, "drifts": muser_engine::drift::DRIFTS, "paths": muser_engine::vector::PATHS, "moves": muser_engine::moves::MOVES.iter().map(|m| m.0).collect::<Vec<_>>(), "explore": muser_engine::synth_explore::KINDS.iter().map(|k| k.0).collect::<Vec<_>>(), "filters": ys::FILTERS })
}

/// 各个库里的波表的写法（探索的时候拿来当材料）。
pub(crate) fn wavetables(state: &State) -> Vec<String> {
    list(state)["wavetables"].as_array().into_iter().flatten().filter_map(|t| t["spec"].as_str().map(str::to_string)).collect()
}

/// 页面上探索出来的东西放哪：临时文件夹，一批一个（种子就是文件夹的名字）。
fn explore_home(state: &State) -> PathBuf {
    state.draft.with_file_name(format!("{}-explore", state.draft.file_name().map_or("muser".into(), |n| n.to_string_lossy().replace(".yinse.json", ""))))
}

/// 页面上勾的几件放到四角，存成自己的一件。
fn explore_corners(state: &State, body: &Value) -> Result<Value, String> {
    let kind = body["kind"].as_str().filter(|k| muser_engine::synth_explore::KINDS.iter().any(|x| x.0 == *k)).ok_or("kind")?;
    let files = body["ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(5)
        .map(|id| explore_at(state, id).map(|(dir, n)| dir.join(&n).join(format!("explore-{n}.yinse.json"))))
        .collect::<Result<Vec<_>, _>>()?;
    let docs = files
        .iter()
        .map(|f| serde_json::from_str(&std::fs::read_to_string(f).map_err(|e| e.to_string())?).map_err(|e| e.to_string()))
        .collect::<Result<Vec<Value>, String>>()?;
    create(state, &json!({ "name": body["name"], "doc": muser_engine::synth_explore::corners(&docs, kind)? }))
}

/// 页面说的编号 `<种子>-<第几个>` 是哪个文件夹、哪一个。只认数字：拼不出别的路径。
fn explore_at(state: &State, id: &str) -> Result<(PathBuf, String), String> {
    let (seed, n) = id.split_once('-').and_then(|(s, n)| Some((s.parse::<u64>().ok()?, n.parse::<u8>().ok()?))).ok_or("which sound?")?;
    Ok((explore_home(state).join(seed.to_string()), format!("{n:02}")))
}

/// 探索一批（或者在 `from` 那几个附近变一代）：另起一个进程做，几百件试过的音色不留在这个进程的内存里。
fn explore(state: &State, body: &Value) -> Result<Value, String> {
    let kind = body["kind"].as_str().filter(|k| muser_engine::synth_explore::KINDS.iter().any(|x| x.0 == *k)).ok_or("kind")?;
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64);
    std::fs::create_dir_all(explore_home(state)).map_err(|e| e.to_string())?;
    let mut run = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    run.args(["yinse", "explore", "--json", "--kind", kind, "--count", "12", "--seed", &seed.to_string(), "-o"])
        .arg(explore_home(state).join(seed.to_string()));
    if let Some(p) = &state.project {
        run.arg(format!("--project={}", p.display()));
    }
    for f in body["from"].as_array().into_iter().flatten().filter_map(Value::as_str).take(8) {
        let f = if f.starts_with("yinse:") {
            rel_of(f)?;
            f.to_string()
        } else {
            let (dir, n) = explore_at(state, f)?;
            dir.join(&n).join(format!("explore-{n}.yinse.json")).display().to_string()
        };
        run.arg(format!("--from={f}"));
    }
    let out = run.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("explore failed").to_string());
    }
    let mut v: Value = String::from_utf8_lossy(&out.stdout).lines().rev().find_map(|l| serde_json::from_str(l).ok()).ok_or("no answer")?;
    // 只留最近几代（要的已经另存了）
    let mut old: Vec<u64> =
        std::fs::read_dir(explore_home(state)).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect();
    old.sort_unstable_by(|a, b| b.cmp(a));
    for gone in old.iter().skip(4) {
        let _ = std::fs::remove_dir_all(explore_home(state).join(gone.to_string()));
    }
    for p in v["picks"].as_array_mut().into_iter().flatten() {
        p["id"] = json!(format!("{seed}-{}", p["id"].as_str().unwrap_or("")));
    }
    Ok(v)
}

pub(crate) fn rel_of(spec: &str) -> Result<&str, String> {
    spec.trim()
        .strip_prefix("yinse:")
        // 也可以是一个文件的完整路径：从磁盘上直接载入的一件
        .filter(|r| r.starts_with("synth/") || r.starts_with("rack/") || r.starts_with("drum/") || (Path::new(r).is_absolute() && r.ends_with(".yinse.json")))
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
                                .filter(|p| !p.0.starts_with("macro") && p.0 != "glide" && (i.vector.is_some() || !p.0.starts_with("vector_")))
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

// —— 正面：选音色（不把清单放进页面里：点哪一类才去找，一次一页）、一件乐器的旋钮 ——

/// 一个库里某一类的乐器：（写法, 名字, 作者, 中文名, 说明）。有 index.json 就读它，没有就看文件夹（只看名字，不读每件的文件）。
type Found = (String, String, String, String, String, Option<String>);

fn family_in(root: &Path, family: &str) -> Vec<Found> {
    let mut out = Vec::new();
    if let Some(index) = std::fs::read_to_string(root.join("index.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        let prefix = format!("yinse:{family}/");
        for i in index["instruments"].as_array().into_iter().flatten().filter(|i| i["spec"].as_str().is_some_and(|s| s.starts_with(&prefix))) {
            let text = |k: &str| i[k].as_str().unwrap_or("").to_string();
            out.push((text("spec"), text("name"), text("owner"), text("zh"), text("description"), Some(text("kind"))));
        }
        return out;
    }
    let dirs = |p: PathBuf| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        v.sort();
        v
    };
    let last = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for a in dirs(root.join("instruments").join(family)) {
        let n = last(&a);
        if a.join(format!("{n}.yinse.json")).is_file() {
            out.push((format!("yinse:{family}/{n}"), n, String::new(), String::new(), String::new(), None));
            continue;
        }
        for b in dirs(a.clone()) {
            let m = last(&b);
            if b.join(format!("{m}.yinse.json")).is_file() {
                out.push((format!("yinse:{family}/{n}/{m}"), m, n.clone(), String::new(), String::new(), None));
            }
        }
    }
    out
}

/// 有哪几类：我的、库里有的各类（看文件夹的名字）、内置的。
fn cats(_state: &State) -> Value {
    let mut families: Vec<String> = Vec::new();
    for root in modal::roots() {
        for e in std::fs::read_dir(root.join("instruments")).into_iter().flatten().flatten().filter(|e| e.path().is_dir()) {
            let n = e.file_name().to_string_lossy().into_owned();
            // 预设都是自己存的，在"我的"里
            if !n.starts_with('.') && n != "preset" && !families.contains(&n) {
                families.push(n);
            }
        }
    }
    // 常用的排前面
    let order = ["synth", "rack", "drum", "kit", "strike", "pluck", "bow", "blow", "voice", "slice"];
    families.sort_by_key(|f| (order.iter().position(|o| o == f).unwrap_or(order.len()), f.clone()));
    json!({ "kinds": ys::KINDS, "cats": std::iter::once("mine".to_string()).chain(families).chain(std::iter::once("builtin".to_string())).collect::<Vec<_>>(),
        "added": muser_engine::profile::added_libraries("yinse").iter().map(|p| p.display().to_string()).collect::<Vec<_>>() })
}

/// 一类里的一页。`q`：名字、中文名、说明里有这几个字的。清单每次现找，不留着。
fn browse(state: &State, cat: &str, q: &str, kind: &str, offset: usize, limit: usize) -> Value {
    let q = q.trim().to_lowercase();
    let mut all: Vec<Found> = Vec::new();
    match cat {
        "mine" => {
            for i in list(state)["mine"].as_array().into_iter().flatten() {
                let text = |k: &str| i[k].as_str().unwrap_or("").to_string();
                all.push((text("spec"), text("name"), text("owner"), text("zh"), text("description"), None));
            }
            // 存下来的预设（别的乐器 + 拧好的参数）
            let dir = state.home.join("instruments").join("preset").join("local");
            let mut names: Vec<String> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            for n in names {
                if let Some(doc) = muser_engine::instrument::preset_of(&format!("preset/local/{n}")) {
                    let text = |k: &str| doc[k].as_str().unwrap_or("").to_string();
                    all.push((format!("yinse:preset/local/{n}"), n, "local".into(), text("zh"), text("description"), None));
                }
            }
        }
        "builtin" => {
            for i in muser_engine::instrument::catalog() {
                all.push((i.name.clone(), i.name, i.family, String::new(), i.description, None));
            }
        }
        family if family.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') => {
            let mut seen = std::collections::BTreeSet::new();
            for root in modal::roots() {
                for e in family_in(&root, family) {
                    // 自己做的在"我的"里
                    if seen.insert(e.0.clone()) && !(e.2 == "local" && (same(&root, &state.home) || same(&root, &state.beside))) {
                        all.push(e);
                    }
                }
            }
        }
        _ => {}
    }
    if !q.is_empty() {
        all.retain(|e| [&e.1, &e.3, &e.4, &e.2].iter().any(|t| t.to_lowercase().contains(&q)));
    }
    // 按用途挑（合成器）：清单里写着的照它；没写的（没有 index.json 的库、自己做的）才去读那一件
    if !kind.is_empty() {
        all.retain(|e| match &e.5 {
            Some(k) => k == kind,
            None => e.0.strip_prefix("yinse:").filter(|r| ys::is_synth(r)).and_then(|r| ys::load(r).ok()).is_some_and(|i| i.kind == kind),
        });
    }
    let total = all.len();
    let items: Vec<Value> = all
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(spec, name, owner, mut zh, mut description, _)| {
            // 没有清单的库（本机的）：这一页上的几件，中文名和说明到它自己的文件里看
            if zh.is_empty() && description.is_empty() {
                if let Some(doc) = spec
                    .strip_prefix("yinse:")
                    .and_then(|r| std::fs::read_to_string(modal::resolve(r)).ok())
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                {
                    zh = doc["zh"].as_str().unwrap_or("").to_string();
                    description = doc["description"].as_str().unwrap_or("").to_string();
                }
            }
            let short: String = description.chars().take(140).collect();
            json!({ "spec": spec, "name": name, "owner": owner, "zh": zh, "description": short })
        })
        .collect();
    json!({ "cat": cat, "total": total, "offset": offset, "items": items })
}

/// 一件乐器给正面看的样子：名字、说明、音域、能拧的东西；波表合成器还有它的层。
fn info(state: &State, spec: &str) -> Result<Value, String> {
    let spec = spec.trim();
    // 一台鼓机的预设：照鼓机的样子给（鼓件、每件的旋钮），旋钮现在的位置是预设里存的
    if let Some(p) = spec.strip_prefix("yinse:").and_then(muser_engine::instrument::preset_of) {
        let inner = muser_engine::instrument::behind_preset(spec);
        if inner.strip_prefix("yinse:").is_some_and(muser_engine::drum_machine::is_drum) {
            let mut v = info(state, &inner)?;
            v["spec"] = json!(spec);
            v["editable"] = json!(spec.strip_prefix("yinse:").is_some_and(|r| mine(state, &modal::resolve(r))));
            v["zh"] = p["zh"].clone();
            v["preset"] = json!({ "instrument": p["instrument"], "params": p["params"] });
            v["arp"] = p["arp"].clone();
            return Ok(v);
        }
    }
    let knob = |name: &str, min: f64, max: f64, value: f64, unit: &str| json!({ "name": name, "min": min, "max": max, "value": value, "unit": unit });
    let synth_kind = spec.strip_prefix("yinse:").filter(|r| r.starts_with("synth/") || r.starts_with("rack/") || r.starts_with("drum/") || r.starts_with('/'));
    if let Some(rel) = synth_kind.filter(|r| ys::is_synth(r) || muser_engine::rack::is_rack(r) || muser_engine::drum_machine::is_drum(r)) {
        if ys::is_synth(rel) {
            let cur = open_at(state, spec, rel)?;
            let stack = cur["stack"].as_array().cloned().unwrap_or_default();
            // 六个大旋钮：各层里写的（第一层的算数）；宏：各层的，同名的只算一次
            let play: Vec<Value> = ys::PLAY.iter().map(|(k, lo, hi, _)| knob(k, *lo, *hi, stack[0]["patch"]["play"][*k].as_f64().unwrap_or(0.0), "")).collect();
            let mut macros: Vec<Value> = Vec::new();
            for l in &stack {
                for m in l["patch"]["macros"].as_array().into_iter().flatten() {
                    let n = m["name"].as_str().unwrap_or("");
                    if !n.is_empty() && !macros.iter().any(|k| k["name"] == n) {
                        macros.push(knob(n, 0.0, 1.0, m["value"].as_f64().unwrap_or(0.0), ""));
                    }
                }
            }
            let layers: Vec<Value> = stack
                .iter()
                .map(|l| {
                    let p = &l["patch"];
                    let what = l["base"].as_str().map(|b| b.trim_start_matches("yinse:synth/").to_string()).unwrap_or_else(|| {
                        let o = &p["osc"][0];
                        if o["blend"].is_object() && o["blend"]["play"] != false {
                            let file = |s: &str| o["blend"][s]["wav"].as_str().unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
                            format!("{} × {}", file("a"), file("b"))
                        } else if o["sample"].is_object() {
                            o["sample"]["wav"].as_str().unwrap_or("").rsplit('/').next().unwrap_or("").to_string()
                        } else {
                            p["tables"][o["table"].as_str().unwrap_or("")].as_str().map_or("wavetable".to_string(), |t| t.trim_start_matches("yinse:wavetable/").to_string())
                        }
                    });
                    json!({ "what": what, "gain_db": l["gain_db"], "send": l["send"], "effects": p["effects"].as_array().map(|e| e.iter().filter_map(|e| e["type"].as_str()).collect::<Vec<_>>()) })
                })
                .collect();
            return Ok(
                json!({ "spec": spec, "kind": "synth", "editable": cur["editable"], "zh": cur["zh"], "description": cur["description"], "range": cur["range"], "summary": cur["summary"],
                "play": play, "knobs": macros, "layers": layers, "use": cur["kind"],
                "arp": if stack.len() > 1 { cur["arp"].clone() } else { stack[0]["patch"]["arp"].clone() }, "has_aux": cur["aux"].as_array().is_some_and(|a| !a.is_empty()),
                "mono": stack[0]["patch"]["voice"]["mono"] }),
            );
        }
        let cur = open_at(state, spec, rel)?;
        let kind = if cur["drum"].is_object() { "drum" } else { "rack" };
        let knobs: Vec<Value> = cur["rack"]["macros"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| knob(m["name"].as_str().unwrap_or(""), 0.0, 1.0, m["value"].as_f64().unwrap_or(0.0), ""))
            .collect();
        let pieces: Vec<Value> = cur["drum"]["pieces"].as_array().into_iter().flatten().map(|p| json!({ "name": p["name"], "key": p["keys"][0] })).collect();
        return Ok(
            json!({ "spec": spec, "kind": kind, "editable": cur["editable"], "zh": cur["zh"], "description": cur["description"], "range": cur["range"], "summary": cur["summary"],
            "play": [], "knobs": knobs, "layers": [], "pieces": pieces, "arp": cur["rack"]["arp"],
            // 每个鼓件的旋钮（工程里写 `<鼓件>.<旋钮>`）
            "piece_knobs": if kind == "drum" { muser_engine::drum_machine::KNOBS.iter().map(|(n, lo, hi, d, _)| knob(n, *lo, *hi, *d, "")).collect::<Vec<_>>() } else { Vec::new() } }),
        );
    }
    // 别的乐器（内置的、库里的钢琴古筝唢呐 …）：它自己有什么参数就是什么。预设：旋钮现在的位置就是它存的
    let preset = spec.strip_prefix("yinse:").and_then(muser_engine::instrument::preset_of);
    let d = muser_engine::instrument::describe(spec).ok_or_else(|| format!("'{spec}' is not an instrument muser knows"))?;
    let mut knobs = Vec::new();
    for p in &d.params {
        let v = serde_json::to_value(p).unwrap_or(Value::Null);
        if let (Some(n), Some(lo), Some(hi)) = (v["name"].as_str(), v["min"].as_f64(), v["max"].as_f64()) {
            knobs.push(knob(n, lo, hi, v["current"].as_f64().unwrap_or(lo), v["unit"].as_str().unwrap_or("")));
        }
    }
    let drums = serde_json::to_value(d.notes).is_ok_and(|n| n.to_string().to_lowercase().contains("drum"));
    let own = preset.is_some() && spec.strip_prefix("yinse:").is_some_and(|r| mine(state, &modal::resolve(r)));
    // 切片乐器：每一片一个垫子（第一片前面那个键是整段）；切点、录音在哪、能不能改给页面画
    let sliced = spec.strip_prefix("yinse:").filter(|r| muser_engine::slice::is_slice(r)).and_then(|r| muser_engine::slice::load(r).ok());
    let slice_view = sliced.map(|l| {
        let audio = l.path.parent().unwrap_or(Path::new(".")).join(&l.file.audio);
        json!({ "audio": audio.display().to_string(), "cuts": l.file.slices, "beats": l.file.beats, "first_key": l.file.first_key, "editable": mine(state, &l.path) })
    });
    let slices: Vec<Value> = sliced
        .map(|l| {
            let first = l.file.first_key;
            std::iter::once(json!({ "name": "all", "key": first.saturating_sub(1) }))
                .chain((0..l.file.slices.len()).map(|i| json!({ "name": (i + 1).to_string(), "key": (usize::from(first) + i).min(127) })))
                .collect()
        })
        .unwrap_or_default();
    Ok(
        json!({ "spec": spec, "kind": if drums { "kit" } else { "other" }, "editable": own, "zh": preset.as_ref().map_or("", |p| p["zh"].as_str().unwrap_or("")), "description": d.description,
        "range": [d.range.0, d.range.1], "summary": d.family, "play": [], "knobs": knobs, "layers": [], "mono": d.polyphony == 1, "pieces": slices,
        "preset": preset.as_ref().map(|p| json!({ "instrument": p["instrument"], "params": p["params"] })),
        "arp": preset.as_ref().map_or(Value::Null, |p| p["arp"].clone()), "slice": slice_view }),
    )
}

/// 加一个来源：一个音色库的文件夹（里面有 instruments/）记下来以后一直找它；一件乐器的文件（或它的文件夹）直接给出写法。
fn source(path: &str) -> Result<Value, String> {
    let p = PathBuf::from(&*muser_engine::plugin::expand_home(path.trim()));
    if path.trim().is_empty() || !p.exists() {
        return Err(format!("'{path}' is not there"));
    }
    if p.is_dir() && p.join("instruments").is_dir() {
        muser_engine::profile::add_library("yinse", &p)?;
        return Ok(json!({ "added": p.display().to_string() }));
    }
    let file =
        if p.is_dir() { p.join(format!("{}.yinse.json", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())) } else { p.clone() };
    if file.is_file() && file.to_string_lossy().ends_with(".yinse.json") {
        return Ok(json!({ "spec": format!("yinse:{}", file.display()) }));
    }
    Err(format!("'{}' is neither a sound library (a folder with instruments/ in it) nor an instrument (a .yinse.json file or its folder)", p.display()))
}

/// 让系统弹一个"选文件夹"的窗口（macOS）。别的系统上页面让人把路径贴进来。
fn pick_folder() -> Result<Value, String> {
    if !cfg!(target_os = "macos") {
        return Err("type the path".into());
    }
    let out = std::process::Command::new("osascript")
        .args(["-e", r#"POSIX path of (choose folder with prompt "A sound library (a folder with instruments/ in it), or the folder of one instrument")"#])
        .output()
        .map_err(|e| e.to_string())?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || path.is_empty() {
        return Err("nothing chosen".into());
    }
    Ok(json!({ "path": path }))
}

/// 别的乐器（物理建模的、内置的、库里采样的）拧好了存成一件新乐器：一件预设——那件乐器 + 这些参数。
/// `spec`：现在弹的这件（它自己是预设的话，新的照它说的那件乐器存，参数叠在它的上面）；`name`：新的名字（改自己的一件预设不用给）。
fn save_preset(state: &State, body: &Value) -> Result<Value, String> {
    let spec = body["spec"].as_str().ok_or("spec")?.trim();
    let old = spec.strip_prefix("yinse:").and_then(muser_engine::instrument::preset_of);
    let (instrument, mut params) = match &old {
        Some(p) => (p["instrument"].as_str().unwrap_or("").to_string(), p["params"].as_object().cloned().unwrap_or_default()),
        None => (spec.to_string(), Map::new()),
    };
    for (k, v) in body["params"].as_object().into_iter().flatten() {
        params.insert(k.clone(), v.clone());
    }
    let name = match body["name"].as_str().map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => n.to_string(),
        None if old.is_some() && spec.starts_with("yinse:preset/local/") => spec.rsplit('/').next().unwrap_or("").to_string(),
        None => return Err("a name for the new instrument".into()),
    };
    if !name_ok(&name) {
        return Err("a name of lower-case letters, digits, - and _".into());
    }
    let d = muser_engine::instrument::describe(&instrument).ok_or_else(|| format!("'{instrument}' is not an instrument muser knows"))?;
    let mut doc = json!({ "format": muser_engine::instrument::PRESET_FORMAT, "name": name, "zh": body["zh"].as_str().or(old.as_ref().and_then(|p| p["zh"].as_str())).unwrap_or(""),
        "description": body["description"].as_str().map(str::to_string).unwrap_or_else(|| format!("preset of {}", d.name.trim_start_matches("yinse:"))), "instrument": instrument, "params": params });
    // 琶音器：给了就带上；没说就留着原来的（改自己的一件预设）；给 false 拿掉
    if body["arp"].is_object() {
        let setup: muser_engine::arp::ArpSetup = serde_json::from_value(body["arp"].clone()).map_err(|e| format!("arp: {e}"))?;
        setup.check()?;
        doc["arp"] = body["arp"].clone();
    } else if body["arp"] != false {
        if let Some(a) = old.as_ref().map(|p| &p["arp"]).filter(|a| a.is_object()) {
            doc["arp"] = a.clone();
        }
    }
    // 先看这些参数那件乐器认不认
    let as_params: muser_core::InstrumentParams = params.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    muser_engine::instrument::check(&instrument, &as_params).map_err(|e| e.to_string())?;
    let dir = state.home.join("instruments").join("preset").join("local").join(&name);
    let file = dir.join(format!("{name}.yinse.json"));
    if file.exists() && body["name"].is_string() && body["force"] != true {
        return Err(format!("yinse:preset/local/{name} already exists"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(&file, file_text(&doc)).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(json!({ "spec": format!("yinse:preset/local/{name}") }))
}

/// 删掉自己的一件（本机库里 local 名下的、工程旁边的）：整个文件夹。库里别人的、磁盘上别处的文件不删。
fn delete(state: &State, spec: &str) -> Result<Value, String> {
    let rel = spec
        .trim()
        .strip_prefix("yinse:")
        .filter(|r| ["synth/", "rack/", "drum/", "preset/"].iter().any(|f| r.starts_with(f)))
        .ok_or("only your own instruments can be deleted")?;
    let file = modal::resolve(rel);
    let dir = file.parent().ok_or("no folder")?;
    let name = rel.rsplit('/').next().unwrap_or("");
    let listed = modal::roots().iter().chain(std::iter::once(&state.beside)).any(|r| !r.as_os_str().is_empty() && dir.starts_with(r));
    if !file.is_file() || !mine(state, &file) || !listed || dir.file_name().is_none_or(|n| n.to_string_lossy() != name) {
        return Err(format!("{spec} is not one of your own instruments"));
    }
    std::fs::remove_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(json!({ "deleted": spec }))
}

/// 切片乐器的切点改了：写回它的文件（自己的才行）。切点是每一片从第几秒起，从小到大；第一片从 0 起。
fn save_slices(state: &State, body: &Value) -> Result<Value, String> {
    let spec = body["spec"].as_str().ok_or("spec")?.trim();
    let rel = spec.strip_prefix("yinse:").filter(|r| muser_engine::slice::is_slice(r)).ok_or("not a slice instrument")?;
    let path = modal::resolve(rel);
    if !mine(state, &path) {
        return Err("this instrument is in a library: cut the recording yourself with `muser yinse slice`".into());
    }
    let mut cuts: Vec<f64> = body["slices"].as_array().ok_or("slices")?.iter().filter_map(Value::as_f64).filter(|c| c.is_finite() && *c >= 0.0).collect();
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() < 0.005);
    if cuts.is_empty() || cuts.len() > 90 {
        return Err("one to ninety slices".into());
    }
    cuts[0] = 0.0;
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    doc["slices"] = json!(cuts.iter().map(|c| (c * 10_000.0).round() / 10_000.0).collect::<Vec<_>>());
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    // 读得了才写
    serde_json::from_str::<muser_engine::slice::SliceFile>(&text).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(json!({ "spec": spec, "slices": cuts.len() }))
}

/// 正面上拧过的东西存进音色：六个大旋钮、宏、每层的音量和发送。库里的音色：先照着它做一件自己的（`name`），存进那一件。
fn save_play(state: &State, body: &Value) -> Result<Value, String> {
    let mut spec = body["spec"].as_str().ok_or("spec")?.to_string();
    let mut cur = open(state, &spec)?;
    if !cur["stack"].is_array() {
        return Err("only wavetable synth instruments keep their knobs in the file; for this one copy the instrument_params into the project".into());
    }
    if cur["editable"] != true {
        let name = body["name"].as_str().ok_or("a name for your own copy")?;
        spec = create(state, &json!({ "name": name, "from": spec }))?["spec"].as_str().unwrap_or("").to_string();
        cur = open(state, &spec)?;
    }
    for l in cur["stack"].as_array_mut().into_iter().flatten() {
        for (k, v) in body["play"].as_object().into_iter().flatten() {
            if !l["patch"]["play"].is_object() {
                l["patch"]["play"] = json!({});
            }
            l["patch"]["play"][k] = v.clone();
        }
        for m in l["patch"]["macros"].as_array_mut().into_iter().flatten() {
            if let Some(v) = m["name"].as_str().and_then(|n| body["macros"].get(n)) {
                m["value"] = v.clone();
            }
        }
    }
    // 琶音器：给了就存进音色（做成"音序"音色）；给 false 就拿掉
    if body["arp"].is_object() || body["arp"] == false {
        let arp = if body["arp"].is_object() { body["arp"].clone() } else { Value::Null };
        if cur["stack"].as_array().map_or(0, Vec::len) > 1 {
            cur["arp"] = arp;
        } else {
            cur["stack"][0]["patch"]["arp"] = arp;
        }
    }
    for (i, l) in body["layers"].as_array().into_iter().flatten().enumerate() {
        if let Some(to) = cur["stack"].get_mut(i) {
            for k in ["gain_db", "send"] {
                if l[k].is_number() {
                    to[k] = l[k].clone();
                }
            }
        }
    }
    save(state, &crate::synth_cmd::body_of(&cur))?;
    Ok(json!({ "spec": spec }))
}

/// 一件音色现在的样子：各样东西的值、它每张表的形状、能不能改。
pub(crate) fn open(state: &State, spec: &str) -> Result<Value, String> {
    let rel = rel_of(spec)?;
    open_at(state, spec, rel)
}

/// 同上；`rel` 是 `yinse:` 后面的那一截（也可以是一个文件的完整路径：从文件夹里直接载入的）。
fn open_at(state: &State, spec: &str, rel: &str) -> Result<Value, String> {
    if muser_engine::rack::is_rack(rel) {
        return open_rack(state, spec, rel);
    }
    if muser_engine::drum_machine::is_drum(rel) {
        // 一台鼓机：它的文件原样给页面（每个鼓件的配方）
        let path = modal::resolve(rel);
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?).map_err(|e| e.to_string())?;
        let l = muser_engine::drum_machine::load(rel)?;
        let keys = l.keys();
        return Ok(
            json!({ "spec": spec, "kind": "drum", "path": path.display().to_string(), "editable": mine(state, &path), "zh": doc["zh"], "description": doc["description"],
            "drum": doc, "range": [keys.first(), keys.last()], "summary": format!("drum machine: {} pieces: {}", l.file.pieces.len(), l.pieces_text()) }),
        );
    }
    let path = modal::resolve(rel);
    let own: Value = serde_json::from_str(&std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?).map_err(|e| e.to_string())?;
    let inst = ys::load(rel)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    // 每层一份：读好以后的样子、波表的形状、这一层在文件里写的那几样（照哪件、音量、移调、音区、力度）
    let mut stack = Vec::new();
    for (i, patch) in ys::layer_values(inst).into_iter().enumerate() {
        let mut shapes = Map::new();
        for (k, t) in patch["tables"].as_object().into_iter().flatten() {
            shapes.insert(k.clone(), json!(ys::table_shape(t, dir, 128, 24)?));
        }
        let l = if own["layers"].is_array() { &own["layers"][i] } else { &own };
        let or = |v: &Value, d: Value| if v.is_null() { d } else { v.clone() };
        let layered = own["layers"].is_array();
        stack.push(json!({ "patch": patch, "shapes": shapes, "base": l["base"],
            "send": if layered { or(&l["send"], json!(0.0)) } else { json!(0.0) }, "send_pre": if layered { or(&l["send_pre"], json!(false)) } else { json!(false) },
            "gain_db": if layered { or(&l["gain_db"], json!(0.0)) } else { json!(0.0) }, "transpose": if layered { or(&l["transpose"], json!(0)) } else { json!(0) },
            "keys": if layered { or(&l["keys"], json!([0, 127])) } else { json!([0, 127]) }, "velocities": if layered { or(&l["velocities"], json!([0.0, 1.0])) } else { json!([0.0, 1.0]) } }));
    }
    let common = if own["layers"].is_array() && own["effects"].is_array() { own["effects"].clone() } else { json!([]) };
    let aux = if own["layers"].is_array() && own["aux"].is_array() { own["aux"].clone() } else { json!([]) };
    Ok(json!({ "spec": spec, "path": path.display().to_string(), "editable": mine(state, &path),
        "base": own["base"], "zh": own["zh"], "description": own["description"], "stack": stack, "common": common, "aux": aux, "kind": inst.kind,
        "splice": if own["layers"].is_array() { own["splice"].clone() } else { Value::Null },
        "vector": if own["layers"].is_array() { own["vector"].clone() } else { Value::Null },
        "arp": if own["layers"].is_array() { own["arp"].clone() } else { Value::Null },
        "level_db": if own["layers"].is_array() { own["level_db"].as_f64().unwrap_or(0.0) } else { 0.0 },
        "range": inst.range, "summary": inst.summary() }))
}

/// 一段录音给页面看的样子：多长、每一小段的峰值（最多 400 个）。
fn wave_of(path: &Path) -> Result<Value, String> {
    wave_part(path, 0.0, 1.0)
}

/// 同上，峰值只画 `from`…`to`（0…1）那一段（放大了看）。
fn wave_part(path: &Path, from: f64, to: f64) -> Result<Value, String> {
    let (x, sr) = muser_engine::voice_record::read(path)?;
    let n = x.len();
    let top = x.iter().fold(1e-9f32, |m, v| m.max(v.abs()));
    let (a, b) = (((from * n as f64) as usize).min(n), ((to * n as f64) as usize).min(n));
    let part = if b > a + 8 { &x[a..b] } else { &x[..] };
    let step = part.len().div_ceil(400).max(1);
    let peaks: Vec<f32> = part.chunks(step).map(|c| (c.iter().fold(0f32, |m, v| m.max(v.abs())) / top * 1000.0).round() / 1000.0).collect();
    Ok(json!({ "path": path.display().to_string(), "file": path.file_name().map(|f| f.to_string_lossy().into_owned()), "samples": n, "sr": sr,
        "seconds": (n as f64 / f64::from(sr) * 1000.0).round() / 1000.0, "peaks": peaks }))
}

/// 把一段录音拆成谐波、重新画成一张波表（`<录音的名字>-harmonics.wav`，放在这件音色的文件夹里）：
/// 录音的 `from`…`to`（0…1）那一段里匀着取 `frames` 帧，每帧是那一刻各个泛音的响度和相位。
fn resynth(state: &State, body: &Value) -> Result<Value, String> {
    let file = modal::resolve(rel_of(body["spec"].as_str().unwrap_or(""))?);
    if !mine(state, &file) {
        return Err("this instrument is in a library: make your own from it first".into());
    }
    let src = PathBuf::from(body["path"].as_str().unwrap_or(""));
    let seconds = wave_of(&src)?["seconds"].as_f64().unwrap_or(0.0);
    let (from, to) = (body["from"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) * seconds, body["to"].as_f64().unwrap_or(1.0).clamp(0.0, 1.0) * seconds);
    let count = body["frames"].as_u64().unwrap_or(32).clamp(1, 256) as usize;
    let (frames, info) = muser_engine::wavetable_make::from_recording(&src, count, Some((from, to)))?;
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "recording".into());
    let to_file = file.parent().ok_or("no folder")?.join(format!("{stem}-harmonics-{}.wav", body["osc"].as_u64().unwrap_or(1)));
    muser_engine::wavetable_make::write(&to_file, &frames)?;
    Ok(
        json!({ "wav": to_file.display().to_string(), "frame": frames.first().map_or(2048, Vec::len), "frames": frames.len(), "pitch_hz": (info.pitch_hz * 10.0).round() / 10.0,
        "from_seconds": info.from_seconds, "to_seconds": info.to_seconds, "harmonics": info.harmonics }),
    )
}

/// 页面传上来的一个 wav：放进这件音色自己的文件夹（要是自己的音色），读得了才留下。
fn upload(state: &State, spec: &str, name: &str, bytes: &[u8]) -> Result<Value, String> {
    let file = modal::resolve(rel_of(spec)?);
    if !mine(state, &file) {
        return Err("this instrument is in a library: make your own from it first".into());
    }
    let dir = file.parent().ok_or("no folder")?;
    let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' }).collect();
    let clean = clean.trim_matches(|c| c == '-' || c == '.').to_string();
    let ext = clean.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if clean.is_empty() || !["wav", "flac", "aif", "aiff", "mp3", "ogg"].contains(&ext.as_str()) || clean.ends_with(".yinse.json") {
        return Err("a sound file: wav, flac, aiff, mp3 or ogg".into());
    }
    if bytes.len() < 64 {
        return Err("the file is empty".into());
    }
    let to = dir.join(&clean);
    std::fs::write(&to, bytes).map_err(|e| format!("{}: {e}", to.display()))?;
    match wave_of(&to) {
        Ok(v) => Ok(v),
        Err(e) => {
            let _ = std::fs::remove_file(&to);
            Err(e)
        }
    }
}

/// 把一件乐器的一个长音录成 wav，放进这件音色自己的文件夹：混合的两边只认录音，库里的乐器先这样变成录音。
/// 名字是 `from-<乐器>-<作者>-<哪一类>-<键>.wav`；同一件乐器同一个键再录就换掉。
pub(crate) fn bounce(state: &State, spec: &str, from: &str, note: i64) -> Result<Value, String> {
    let file = modal::resolve(rel_of(spec)?);
    if !mine(state, &file) {
        return Err("this instrument is in a library: make your own from it first".into());
    }
    let from = from.trim();
    if from.is_empty() || !(12..=108).contains(&note) {
        return Err("which instrument, and which key (12 … 108)".into());
    }
    // 没有这件的话渲染会拿内置的顶上：不能录成别的声音
    if muser_engine::instrument::describe(from).is_none() {
        return Err(format!("'{from}' is not an instrument muser knows"));
    }
    const SECONDS: u32 = 4;
    let song = json!({ "name": "bounce", "tempo": 60, "tracks": [{ "name": "a", "instrument": from,
        "clips": [{ "start": 0, "length": SECONDS + 1, "notes": [{ "pitch": note, "start": 0, "length": SECONDS, "velocity": 0.8 }] }] }] });
    let project: muser_core::Project = serde_json::from_value(song).map_err(|e| e.to_string())?;
    let sr = 48_000u32;
    let mut audio = muser_engine::render(&project, RenderSettings { sample_rate: sr, tail_seconds: 0.0, ..RenderSettings::default() })
        .map_err(|e| format!("{from}: {e}"))?;
    let peak = (0..audio.num_channels()).flat_map(|c| audio.channel(c)).fold(0f32, |m, v| m.max(v.abs()));
    if peak < 1e-4 {
        return Err(format!("{from} makes no sound on key {note}"));
    }
    for c in 0..audio.num_channels() {
        audio.channel_mut(c).iter_mut().for_each(|v| *v *= 0.9 / peak);
    }
    // 松手以后的不要：只留按着的那一段
    let mut pcm = crate::poly::pcm16(&audio);
    pcm.truncate((SECONDS * sr) as usize * 4);
    let turned = from.trim_start_matches("yinse:").rsplit('/').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let clean: String = turned.chars().take(60).map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let to = file.parent().ok_or("no folder")?.join(format!("from-{}-{note}.wav", clean.trim_matches('-')));
    std::fs::write(&to, crate::voice::wav_bytes(&pcm, sr, 2)).map_err(|e| format!("{}: {e}", to.display()))?;
    wave_of(&to)
}

/// 混合的一边：量到的音高、是不是自己会落下去；用不了就说为什么。
fn blend_side(body: &Value) -> Result<Value, String> {
    let src: muser_engine::blend::BlendSrc = serde_json::from_value(body.clone()).map_err(|e| e.to_string())?;
    let path = PathBuf::from(&*muser_engine::plugin::expand_home(&src.wav));
    let p = muser_engine::blend::of(&path, &src, &ys::stamp(&path))?;
    Ok(json!({ "note": 69.0 + 12.0 * (p.pitch_hz / 440.0).log2(), "seconds": p.seconds, "decays": p.decays }))
}

/// 一件（一层）写进文件的样子：有 `base` 就只写和它不一样的（叠回去读出来一样才算），不然整个写。返回（内容，"changes" / "whole"）。
fn layer_doc(patch: &Value, base: Option<&str>, name: &str, dir: &Path, path: &Path) -> Result<(Value, &'static str), String> {
    let mut want = patch.clone();
    want["format"] = json!(ys::FORMAT);
    want["name"] = json!(name);
    // 读一遍，取读好以后的样子（没写的都补上了）
    let read = |v: &Value| -> Result<Value, String> { Ok(ys::patch_value(&ys::parse(&v.to_string(), path)?)) };
    let full = read(&want)?;
    // 自己文件夹里的 wav 写回相对的名字
    let local = |mut v: Value| -> Value {
        for t in v.get_mut("tables").and_then(Value::as_object_mut).into_iter().flat_map(|m| m.values_mut()) {
            if let Some(w) = t.get("wav").and_then(Value::as_str).and_then(|w| Path::new(w).strip_prefix(dir).ok().map(|p| p.display().to_string())) {
                t["wav"] = json!(w);
            }
        }
        // 振荡器放的录音、混合的两段也一样
        for o in v.get_mut("osc").and_then(Value::as_array_mut).into_iter().flatten() {
            for at in ["/sample/wav", "/blend/a/wav", "/blend/b/wav"] {
                if let Some(w) = o.pointer_mut(at) {
                    if let Some(p) = w.as_str().and_then(|w| Path::new(w).strip_prefix(dir).ok()).map(|p| p.display().to_string()) {
                        *w = json!(p);
                    }
                }
            }
        }
        v
    };
    let mut how = "whole";
    let mut doc = local(full.clone());
    if let Some(base) = base {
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
    Ok((doc, how))
}

/// 页面上几层叠着的一件（`stack`：每层 `patch`、`base`、音量、移调、音区、力度；`effects`：公共的效果器）写成文件的样子。
/// `layer(第几层, 这层的 patch, 它照的那件)` 给出这一层写进文件的内容（整个写，或者只写和 base 不一样的）。
fn stack_doc(body: &Value, name: &str, layer: impl Fn(usize, &Value, Option<&str>) -> Result<Value, String>) -> Result<Value, String> {
    let mut layers = Vec::new();
    for (i, l) in body["stack"].as_array().into_iter().flatten().enumerate() {
        let mut doc = layer(i, &l["patch"], l["base"].as_str())?;
        let o = doc.as_object_mut().ok_or("a layer must be an object")?;
        // 层里不写这些：名字是整件的，说明、音域也是
        for k in ["format", "name", "zh", "description", "source", "license", "range", "version", "kind", "arp"] {
            o.remove(k);
        }
        if l["gain_db"].as_f64().is_some_and(|g| g != 0.0) {
            o.insert("gain_db".into(), l["gain_db"].clone());
        }
        if l["transpose"].as_i64().is_some_and(|t| t != 0) {
            o.insert("transpose".into(), l["transpose"].clone());
        }
        if l["send"].as_f64().is_some_and(|v| v > 0.0) {
            o.insert("send".into(), l["send"].clone());
            if l["send_pre"] == true {
                o.insert("send_pre".into(), json!(true));
            }
        }
        if l["keys"].is_array() && l["keys"] != json!([0, 127]) {
            o.insert("keys".into(), l["keys"].clone());
        }
        if l["velocities"].is_array() && (l["velocities"][0].as_f64() != Some(0.0) || l["velocities"][1].as_f64() != Some(1.0)) {
            o.insert("velocities".into(), l["velocities"].clone());
        }
        layers.push(doc);
    }
    let mut doc = json!({ "format": ys::FORMAT, "name": name, "layers": layers });
    if body["effects"].as_array().is_some_and(|e| !e.is_empty()) {
        doc["effects"] = body["effects"].clone();
    }
    if body["level_db"].as_f64().is_some_and(|v| v != 0.0) {
        doc["level_db"] = body["level_db"].clone();
    }
    if body["kind"].as_str().is_some_and(|k| !k.is_empty()) {
        doc["kind"] = body["kind"].clone();
    }
    if body["arp"].is_object() {
        doc["arp"] = body["arp"].clone();
    }
    if body["aux"].as_array().is_some_and(|e| !e.is_empty()) {
        doc["aux"] = body["aux"].clone();
    }
    if body["range"].is_array() {
        doc["range"] = body["range"].clone();
    }
    for k in ["splice", "vector"].into_iter().filter(|k| body[*k].is_object()) {
        doc[k] = body[k].clone();
        // 0.10.1 只看层里的版本：两处都写，它才会说"更新 muser"，不会把几段叠在一起放
        doc["version"] = json!(ys::VERSION);
        doc["layers"][0]["version"] = json!(ys::VERSION);
    }
    Ok(doc)
}

/// 去掉了第 `gone` 层（0 起）：接起来的几段里用它的那几段也去掉，后面的层号往前挪；剩不下两段就不接了。
pub(crate) fn splice_without(splice: &mut Value, gone: usize) {
    let Some(steps) = splice["steps"].as_array_mut() else { return };
    steps.retain(|s| s["layer"].as_u64() != Some(gone as u64 + 1));
    for s in steps.iter_mut().filter(|s| s["layer"].as_u64() > Some(gone as u64 + 1)) {
        s["layer"] = json!(s["layer"].as_u64().unwrap_or(1) - 1);
    }
    if steps.len() < 2 {
        *splice = Value::Null;
    }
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
                let keys = Keys::start()?;
                if let Some(midi) = &state.midi {
                    midi.set_target(Some(keys.input()));
                }
                *slot = Some(keys);
            }
            let keys = slot.as_ref().ok_or("no audio device")?;
            let instrument = instrument_of(state, body)?;
            let params: muser_core::InstrumentParams =
                body["params"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
            keys.set_instrument(&instrument, &params, body["tempo"].as_f64().unwrap_or(120.0).clamp(30.0, 300.0))?;
            // 记下来：写得出名字的记名字（页面上正改着的草稿不算），参数、速度跟着
            let tempo = body["tempo"].as_f64().unwrap_or(120.0).clamp(30.0, 300.0);
            let spec = body["spec"].as_str().map_or_else(|| json!(instrument), |s| json!(s));
            *state.now.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(json!({ "spec": spec, "params": body["params"].as_object().cloned().unwrap_or_default(), "tempo": tempo }));
            Ok(status(keys))
        }
        "off" => {
            if let Some(midi) = &state.midi {
                midi.set_target(None);
            }
            *state.now.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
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
                "param" => {
                    let (name, value) = (body["name"].as_str().unwrap_or(""), body["value"].as_f64().unwrap_or(0.0));
                    keys.set_param(name, value);
                    if let Some(now) = state.now.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
                        now["params"][name] = json!(value);
                    }
                }
                "pedal" => keys.pedal(body["down"].as_bool().unwrap_or(false)),
                // 演奏用的琶音器（不属于乐器）：给一份设置就开，null 就关
                "arp" => {
                    let setup: Option<muser_engine::arp::ArpSetup> =
                        if body["arp"].is_object() { Some(serde_json::from_value(body["arp"].clone()).map_err(|e| format!("arp: {e}"))?) } else { None };
                    keys.set_arp(setup, body["tempo"].as_f64().unwrap_or(120.0).clamp(30.0, 300.0))?;
                }
                // 演奏用的效果器（不属于乐器）：整串换，或者拧其中一个的一个参数
                "effects" => {
                    let list: Vec<muser_core::EffectSlot> = serde_json::from_value(body["effects"].clone()).map_err(|e| format!("effects: {e}"))?;
                    keys.set_effects(list)?;
                }
                "effect-param" => keys.set_effect_param(
                    body["index"].as_u64().unwrap_or(0) as usize,
                    body["name"].as_str().unwrap_or(""),
                    body["value"].as_f64().unwrap_or(0.0),
                ),
                "bend" => keys.bend(body["value"].as_i64().unwrap_or(0).clamp(-8192, 8191) as i16),
                "wheel" => keys.wheel(body["value"].as_u64().unwrap_or(0).min(127) as u8),
                "press" => keys.press(body["key"].as_u64().map(|k| k.min(127) as u8), body["value"].as_u64().unwrap_or(0).min(127) as u8),
                "all-off" => keys.all_off(),
                "status" => return Ok(status(keys)),
                "motion" => return Ok(serde_json::to_value(keys.motion()).unwrap_or(Value::Null)),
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

fn song_time(state: &State) -> Value {
    let Some(doc) = state.project.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
        return json!({});
    };
    let (n, d) = (doc["time_signature"]["numerator"].as_u64().unwrap_or(4), doc["time_signature"]["denominator"].as_u64().unwrap_or(4));
    json!({ "name": doc["name"], "tempo": doc["tempo"].as_f64(), "meter": [n, d] })
}

/// 伴奏型的清单：内置的在前，自己存的在后（`mine`）。`beats`：这个型一圈几拍。
fn arp_patterns() -> Value {
    use muser_engine::arp;
    let beats = |v: &Value| {
        let n = ["steps", "transpose", "pick", "hold"].iter().map(|k| v[*k].as_array().map_or(0, Vec::len)).max().unwrap_or(0).max(1);
        (n as f64 * v["rate"].as_f64().unwrap_or(0.25) * 1000.0).round() / 1000.0
    };
    let mut out: Vec<Value> = arp::PATTERNS
        .iter()
        .map(|(name, zh, en, text)| {
            let setup = serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
            json!({ "name": name, "zh": zh, "description": en, "beats": beats(&setup), "setup": setup })
        })
        .collect();
    for (name, a) in arp::user_patterns() {
        let mut setup = serde_json::to_value(&a).unwrap_or(Value::Null);
        if let Some(o) = setup.as_object_mut() {
            o.remove("on");
            o.remove("latch");
        }
        out.push(json!({ "name": name, "zh": name, "description": "", "beats": beats(&setup), "mine": true, "setup": setup }));
    }
    json!(out)
}

fn live_now(state: &State) -> Value {
    let now = state.now.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let mut v = json!({ "playing": now.is_some(), "midi": midi_seen(state, 0) });
    if let Some(n) = now {
        v["spec"] = n["spec"].clone();
        v["params"] = n["params"].clone();
        v["tempo"] = n["tempo"].clone();
        v["status"] = live(state, "status", &Value::Null).unwrap_or(Value::Null);
    }
    v
}

#[cfg(feature = "device")]
fn midi_seen(state: &State, since: u64) -> Value {
    match &state.midi {
        Some(m) => m.wait(since, std::time::Duration::from_secs(20)),
        None => json!({ "seq": 0, "devices": [], "held": [] }),
    }
}

#[cfg(not(feature = "device"))]
fn midi_seen(_: &State, _: u64) -> Value {
    // 没有声卡的版本：也没有 MIDI（seq 0：页面过一会儿再问）
    json!({ "seq": 0, "devices": [], "held": [] })
}

#[cfg(feature = "device")]
fn midi_bend_range(state: &State, semitones: f64) -> Value {
    if let Some(m) = &state.midi {
        m.set_bend_range(semitones);
    }
    json!({})
}

#[cfg(not(feature = "device"))]
fn midi_bend_range(_: &State, _: f64) -> Value {
    json!({})
}

pub(crate) fn instrument_of(state: &State, body: &Value) -> Result<String, String> {
    if body["drum"].is_object() {
        let mut d = body["drum"].clone();
        d["format"] = json!(muser_engine::drum_machine::FORMAT);
        let text = file_text(&d);
        muser_engine::drum_machine::parse(&text, &state.draft)?;
        std::fs::write(&state.draft, text).map_err(|e| format!("{}: {e}", state.draft.display()))?;
        return Ok(format!("yinse:{}", state.draft.display()));
    }
    if body["rack"].is_object() {
        let mut r = body["rack"].clone();
        r["format"] = json!(muser_engine::rack::FORMAT);
        let text = file_text(&r);
        muser_engine::rack::parse(&text, &state.draft)?;
        std::fs::write(&state.draft, text).map_err(|e| format!("{}: {e}", state.draft.display()))?;
        return Ok(format!("yinse:{}", state.draft.display()));
    }
    if body["stack"].is_array() {
        // 几层叠着的：每层整个写（试听用，不必省）
        let doc = stack_doc(body, "draft", |_, patch, _| Ok(patch.clone()))?;
        let text = file_text(&doc);
        ys::parse(&text, &state.draft)?;
        std::fs::write(&state.draft, text).map_err(|e| format!("{}: {e}", state.draft.display()))?;
        return Ok(format!("yinse:{}", state.draft.display()));
    }
    match &body["patch"] {
        Value::Null => body["spec"].as_str().map(str::to_string).ok_or_else(|| "spec or patch".to_string()),
        p => draft(state, p),
    }
}

/// 弹几个音听听：`notes` 是 [[音, 第几拍起, 几拍, 力度], …]。返回 wav 和它多响（LUFS：页面比两个版本的时候调到一样响）。
fn play(state: &State, body: &Value) -> Result<(Vec<u8>, f64), String> {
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
        "tracks": [{ "name": "a", "instrument": instrument, "instrument_params": body["params"].as_object().cloned().unwrap_or_default(), "effects": body["effects"].as_array().cloned().unwrap_or_default(),
                     "clips": [{ "start": 0, "length": end + 1.0, "notes": notes }] }] });
    let project: muser_core::Project = serde_json::from_value(v).map_err(|e| e.to_string())?;
    let sr = 48_000u32;
    let audio =
        muser_engine::render(&project, RenderSettings { sample_rate: sr, tail_seconds: 2.5, ..RenderSettings::default() }).map_err(|e| format!("{e}"))?;
    let lufs = muser_engine::audition::analyze(&audio, f64::from(sr), (0, audio.num_frames())).lufs;
    Ok((crate::voice::wav_bytes(&crate::poly::pcm16(&audio), sr, 2), lufs))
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
pub(crate) fn save(state: &State, body: &Value) -> Result<Value, String> {
    let spec = body["spec"].as_str().ok_or("spec")?;
    let path = modal::resolve(rel_of(spec)?);
    let dir = path.parent().ok_or("no folder")?.to_path_buf();
    if !mine(state, &path) {
        return Err("this instrument is in a library: make your own from it first".into());
    }
    let own: Value = serde_json::from_str(&std::fs::read_to_string(&path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let name = own["name"].as_str().unwrap_or("").to_string();
    if body["drum"].is_object() {
        let mut d = body["drum"].clone();
        d["format"] = json!(muser_engine::drum_machine::FORMAT);
        d["name"] = json!(name);
        for k in ["zh", "description"] {
            if let Some(t) = body[k].as_str() {
                d[k] = json!(t);
            }
        }
        let text = file_text(&d);
        muser_engine::drum_machine::parse(&text, &path)?;
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok(json!({ "saved": path.display().to_string(), "how": "whole" }));
    }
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
    let about = |doc: &mut Value| {
        for k in ["zh", "description"] {
            if let Some(t) = body[k].as_str().filter(|t| !t.is_empty()) {
                doc[k] = json!(t);
            }
        }
    };
    if body["stack"].is_array() {
        // 几层叠着的：每层只写和它照的那件不一样的
        let hows = std::cell::RefCell::new(Vec::new());
        let mut doc = stack_doc(body, &name, |i, patch, base| {
            let (mut d, how) = layer_doc(patch, base, &format!("{name} #{}", i + 1), &dir, &path)?;
            hows.borrow_mut().push(how);
            if let Some(o) = d.as_object_mut() {
                o.retain(|_, v| v.as_str() != Some("") && !v.is_null());
            }
            Ok(d)
        })?;
        about(&mut doc);
        let text = file_text(&doc);
        ys::parse(&text, &path)?;
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        let how = if hows.borrow().iter().all(|h| *h == "changes") { "changes" } else { "whole" };
        return Ok(json!({ "saved": path.display().to_string(), "how": how }));
    }
    let mut want = body["patch"].clone();
    for k in ["zh", "description"] {
        if let Some(t) = body[k].as_str() {
            want[k] = json!(t);
        }
    }
    // 照哪件：页面说了算（几层的改回一层的时候，文件里原来没有）
    let base = body.get("base").filter(|b| !b.is_null()).or_else(|| own.get("base")).and_then(Value::as_str);
    let (mut doc, how) = layer_doc(&want, base, &name, &dir, &path)?;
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
pub(crate) fn create(state: &State, body: &Value) -> Result<Value, String> {
    let name = body["name"].as_str().unwrap_or("").trim().to_string();
    if !name_ok(&name) {
        return Err("a name of lower-case letters, digits, - and _".into());
    }
    let as_drum = body["kind"] == "drum" || body["from"].as_str().is_some_and(|f| f.starts_with("yinse:drum/"));
    let as_rack = as_drum || body["kind"] == "rack" || body["from"].as_str().is_some_and(|f| f.starts_with("yinse:rack/"));
    let family = if as_drum {
        "drum"
    } else if as_rack {
        "rack"
    } else {
        "synth"
    };
    // 放哪：本机的音色库；`where: "project"` 放在工程旁边的 yinse/ 里（跟着工程走）
    let root = if body["where"] == "project" { &state.beside } else { &state.home };
    let dir = root.join("instruments").join(family).join("local").join(&name);
    let file = dir.join(format!("{name}.yinse.json"));
    if file.exists() {
        if body["force"] != true {
            return Err(format!("yinse:{family}/local/{name} already exists"));
        }
        let _ = std::fs::remove_file(&file);
    }
    let doc = match body["from"].as_str() {
        // 给了整份内容的（命令行照配方新建）
        _ if body["doc"].is_object() => {
            let mut d = body["doc"].clone();
            d["format"] = json!(ys::FORMAT);
            d["name"] = json!(name);
            d
        }
        Some(from) => {
            let rel = rel_of(from)?;
            let src = modal::resolve(rel);
            let whole: Value = serde_json::from_str(&std::fs::read_to_string(&src).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            // 几层的音色不能整件当 base（层、公共和辅助的效果器都在最外面）：也整个抄
            if mine(state, &src) || as_rack || whole["layers"].is_array() || Path::new(rel).is_absolute() {
                // 自己的一件再抄一份：整个抄，连它文件夹里的 wav
                let mut v = whole;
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
        None if as_drum => json!({ "format": muser_engine::drum_machine::FORMAT, "name": name, "description": "", "pieces": [
            { "name": "kick", "keys": [36], "tones": [{ "hz": 55, "bend": 12, "bend_s": 0.02, "decay": 0.4 }] },
            { "name": "snare", "keys": [38], "tones": [{ "hz": 180, "decay": 0.15 }], "noise": [{ "filter": "bandpass", "hz": 4000, "q": 0.5, "decay": 0.18, "level": 1.5 }] },
            { "name": "hat", "keys": [42], "choke": "hat", "noise": [{ "filter": "highpass", "hz": 7000, "q": 1.0, "decay": 0.06 }] },
            { "name": "open_hat", "keys": [46], "choke": "hat", "noise": [{ "filter": "highpass", "hz": 7000, "q": 1.0, "decay": 0.5 }] }] }),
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
    let loaded = if as_drum {
        muser_engine::drum_machine::load(&file.display().to_string()).map(|_| ())
    } else if as_rack {
        muser_engine::rack::load(&file.display().to_string()).map(|_| ())
    } else {
        ys::load(&file.display().to_string()).map(|_| ())
    };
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
    // 传一个 wav 上来（原样的字节）：放进这件音色自己的文件夹
    if *req.method() == Method::Post && path == "/api/upload" {
        let mut bytes = Vec::new();
        let read = std::io::Read::read_to_end(&mut std::io::Read::take(req.as_reader(), 80 << 20), &mut bytes);
        let r = match read {
            Ok(_) => upload(state, q.get("spec").map_or("", String::as_str), q.get("name").map_or("", String::as_str), &bytes),
            Err(e) => Err(e.to_string()),
        };
        match r {
            Ok(v) => respond_json(req, 200, &v),
            Err(e) => respond_json(req, 400, &json!({ "error": e })),
        }
        return;
    }
    let body: Value = if *req.method() == Method::Post { read_body(&mut req).unwrap_or(Value::Null) } else { Value::Null };
    let answer = |req: tiny_http::Request, r: Result<Value, String>| match r {
        Ok(v) => respond_json(req, 200, &v),
        Err(e) => respond_json(req, 400, &json!({ "error": e })),
    };
    match (req.method().clone(), path.as_str()) {
        (Method::Get, "/" | "/edit") => {
            let r = tiny_http::Response::from_string(crate::web::themed(if path == "/edit" { PAGE } else { FRONT }))
                .with_header(header("Content-Type", "text/html; charset=utf-8"))
                .with_header(header("Cache-Control", "no-store"));
            let _ = req.respond(r);
        }
        (Method::Get, "/synth-shell.css" | "/synth-surfaces.css") => {
            let css = if path == "/synth-shell.css" { include_str!("synth_shell.css") } else { include_str!("synth_surfaces.css") };
            let r = tiny_http::Response::from_string(css)
                .with_header(header("Content-Type", "text/css; charset=utf-8"))
                .with_header(header("Cache-Control", "no-store"));
            let _ = req.respond(r);
        }
        (Method::Get, "/api/list") => respond_json(req, 200, &list(state)),
        (Method::Get, "/api/open") => answer(req, open(state, q.get("spec").map_or("", String::as_str))),
        (Method::Get, "/api/catalog") => respond_json(req, 200, &catalog()),
        (Method::Get, "/api/cats") => respond_json(req, 200, &cats(state)),
        (Method::Get, "/api/browse") => {
            let n = |k: &str, d: usize| q.get(k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(d);
            respond_json(
                req,
                200,
                &browse(
                    state,
                    q.get("cat").map_or("mine", String::as_str),
                    q.get("q").map_or("", String::as_str),
                    q.get("kind").map_or("", String::as_str),
                    n("offset", 0),
                    n("limit", 60).clamp(1, 200),
                ),
            );
        }
        (Method::Get, "/api/info") => answer(req, info(state, q.get("spec").map_or("", String::as_str))),
        // MIDI 键盘现在的样子（设备、按着的键、轮子、踏板）：页面只看。带着上回的 seq 来问，有变化才回（最多等 20 秒）
        // 现在弹的是什么（muser desk 用；页面打开的时候也先问一声，接着弹那一件）
        // 有名字的伴奏型（琶音器那一块的"载入…"）
        (Method::Get, "/api/arp/patterns") => answer(req, Ok(arp_patterns())),
        // 正在做的那首歌的速度和拍号（没有工程就是空的）：演奏台的速度、拍子跟着它
        (Method::Get, "/api/song") => answer(req, Ok(song_time(state))),
        // 存一个自己的伴奏型（`setup` 不写就是删掉）：记在这台机器上，哪件乐器、命令行都能载
        (Method::Post, "/api/arp/save") => answer(
            req,
            (|| {
                let setup: Option<muser_engine::arp::ArpSetup> =
                    if body["setup"].is_object() { Some(serde_json::from_value(body["setup"].clone()).map_err(|e| format!("arp: {e}"))?) } else { None };
                muser_engine::arp::save_user_pattern(body["name"].as_str().unwrap_or(""), setup.as_ref())?;
                Ok(arp_patterns())
            })(),
        ),
        (Method::Get, "/api/live/now") => answer(req, Ok(live_now(state))),
        (Method::Post, "/api/quit") => {
            answer(req, Ok(json!({})));
            std::thread::sleep(std::time::Duration::from_millis(150));
            std::process::exit(0);
        }
        (Method::Get, "/api/midi") => answer(req, Ok(midi_seen(state, q.get("since").and_then(|s| s.parse().ok()).unwrap_or(0)))),
        (Method::Post, "/api/midi/bend-range") => answer(req, Ok(midi_bend_range(state, body["semitones"].as_f64().unwrap_or(2.0)))),
        (Method::Post, "/api/source") => answer(req, source(body["path"].as_str().unwrap_or(""))),
        (Method::Post, "/api/pick") => answer(req, pick_folder()),
        // 这台机器上还没有合成器的音色：把官方库里的波表合成器、机架、鼓机装下来（要联网）
        (Method::Post, "/api/starter") => answer(
            req,
            crate::synth_install::starter(crate::DEFAULT_YINSE_REPO)
                .map(|(n, failed)| json!({ "installed": n, "failed": failed }))
                .map_err(|e| format!("{e:#}")),
        ),
        (Method::Post, "/api/source-remove") => {
            answer(req, muser_engine::profile::remove_library("yinse", Path::new(body["path"].as_str().unwrap_or(""))).map(|()| json!({})))
        }
        (Method::Post, "/api/delete") => answer(req, delete(state, body["spec"].as_str().unwrap_or(""))),
        (Method::Post, "/api/save-play") => answer(req, save_play(state, &body)),
        (Method::Post, "/api/save-preset") => answer(req, save_preset(state, &body)),
        (Method::Post, "/api/save-slices") => answer(req, save_slices(state, &body)),
        (Method::Post, "/api/resynth") => answer(req, resynth(state, &body)),
        (Method::Post, "/api/move") => {
            let mut patch = body["patch"].clone();
            answer(req, muser_engine::moves::add(&mut patch, body["name"].as_str().unwrap_or("")).map(|did| json!({ "patch": patch, "did": did })))
        }
        (Method::Post, "/api/explore") => answer(req, explore(state, &body)),
        (Method::Post, "/api/explore/corners") => answer(req, explore_corners(state, &body)),
        (Method::Get, "/api/explore/wav") => {
            let wav = explore_at(state, q.get("id").map_or("", String::as_str))
                .and_then(|(dir, n)| std::fs::read(dir.join(format!("{n}.wav"))).map_err(|e| e.to_string()));
            match wav {
                Ok(wav) => {
                    let _ = req.respond(
                        tiny_http::Response::from_data(wav).with_header(header("Content-Type", "audio/wav")).with_header(header("Cache-Control", "no-store")),
                    );
                }
                Err(e) => respond_json(req, 404, &json!({ "error": e })),
            }
        }
        (Method::Post, "/api/bounce") => {
            answer(req, bounce(state, body["spec"].as_str().unwrap_or(""), body["from"].as_str().unwrap_or(""), body["note"].as_i64().unwrap_or(57)))
        }
        (Method::Post, "/api/blend-side") => answer(req, blend_side(&body)),
        (Method::Post, "/api/loop-find") => answer(
            req,
            ys::find_loop(Path::new(body["path"].as_str().unwrap_or("")), body["start"].as_f64().unwrap_or(0.0), body["end"].as_f64().unwrap_or(1.0))
                .map(|e| json!({ "end": e })),
        ),
        (Method::Get, "/api/wave") => {
            let part = |k: &str, d: f64| q.get(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(d).clamp(0.0, 1.0);
            answer(req, wave_part(Path::new(q.get("path").map_or("", String::as_str)), part("from", 0.0), part("to", 1.0)))
        }
        (Method::Post, "/api/device") => respond_json(req, 200, &device_knobs(&body)),
        (Method::Post, "/api/shape") => answer(req, ys::table_shape(&body["table"], &state.home, 128, 24).map(|s| json!({ "shape": s }))),
        (Method::Post, "/api/play") => match play(state, &body) {
            Ok((wav, lufs)) => {
                let r = tiny_http::Response::from_data(wav)
                    .with_header(header("Content-Type", "audio/wav"))
                    .with_header(header("Cache-Control", "no-store"))
                    .with_header(header("X-Lufs", &format!("{lufs:.2}")));
                let _ = req.respond(r);
            }
            Err(e) => respond_json(req, 400, &json!({ "error": e })),
        },
        (Method::Post, "/api/check") => {
            let r = if body["drum"].is_object() || body["spec"].as_str().is_some_and(|s| s.starts_with("yinse:drum/")) {
                Err("the check is for pitched instruments; a drum machine is compared piece by piece by ear".to_string())
            } else {
                instrument_of(state, &body)
            }
            .and_then(|i| {
                let pitch = body["pitch"].as_u64().map(|p| p.min(127) as u8);
                muser_engine::synth_check::check(&i, &Default::default(), pitch, body["tempo"].as_f64().unwrap_or(120.0), 8.0)
            });
            answer(req, r.map(|r| json!({ "text": muser_engine::synth_check::text(&r).lines().skip(1).collect::<Vec<_>>().join("\n") })));
        }
        // 正在响的音现在的样子：页面上的图和旋钮照着动
        (Method::Get, "/api/live/motion") => answer(req, live(state, "motion", &Value::Null)),
        (Method::Post, p) if p.starts_with("/api/live/") => answer(req, live(state, &p["/api/live/".len()..], &body)),
        (Method::Post, "/api/save") => answer(req, save(state, &body)),
        (Method::Post, "/api/create") => answer(req, create(state, &body)),
        _ => respond_json(req, 404, &json!({ "error": "not found" })),
    }
}

/// 命令行用的：不开页面，只要"自己的音色放哪、工程旁边是哪"。
pub(crate) fn state_for(project: Option<&str>) -> State {
    let project = project.map(|p| std::path::absolute(p).unwrap_or_else(|_| PathBuf::from(p)));
    let beside = match &project {
        Some(p) => p.parent().unwrap_or(Path::new(".")).join("yinse"),
        None => std::path::absolute("yinse").unwrap_or_else(|_| PathBuf::from("yinse")),
    };
    muser_core::note_local_yinse(&beside);
    State {
        home: modal::user_library(),
        beside,
        project,
        draft: std::env::temp_dir().join(format!("muser-synth-cmd-{}.yinse.json", std::process::id())),
        #[cfg(feature = "device")]
        keys: std::sync::Mutex::new(None),
        #[cfg(feature = "device")]
        midi: None,
        now: std::sync::Mutex::new(None),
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
        #[cfg(feature = "device")]
        midi: Some(crate::midi_in::MidiIn::start()),
        now: std::sync::Mutex::new(None),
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
    fn a_splice_is_kept_when_saved() {
        let splice = json!({ "steps": [{ "layer": 1, "seconds": 0.1 }, { "layer": 2, "beats": 1.0 }, { "layer": 3 }] });
        let layer = json!({ "patch": { "osc": [] } });
        let doc = stack_doc(&json!({ "stack": [layer, layer, layer], "splice": splice }), "x", |_, p, _| Ok(p.clone())).unwrap();
        assert_eq!((&doc["splice"], &doc["version"], &doc["layers"][0]["version"]), (&splice, &json!(ys::VERSION), &json!(ys::VERSION)));
        let turning = stack_doc(&json!({ "stack": [layer, layer], "vector": { "path": "eight" } }), "x", |_, p, _| Ok(p.clone())).unwrap();
        assert_eq!((&turning["vector"]["path"], &turning["layers"][0]["version"], &turning["splice"]), (&json!("eight"), &json!(ys::VERSION), &Value::Null));
        let mut s = splice;
        splice_without(&mut s, 1);
        assert_eq!(s["steps"], json!([{ "layer": 1, "seconds": 0.1 }, { "layer": 2 }]));
        splice_without(&mut s, 0);
        assert!(s.is_null());
    }

    /// 混合：库里的乐器先录成 wav，放在音色自己的文件夹里，文件里写相对的名字、写上版本；读回来是完整的路径。
    #[test]
    fn a_blend_side_can_be_an_instrument() {
        let home = std::env::temp_dir().join(format!("muser-blend-edit-{}", std::process::id()));
        let mut state = state_for(None);
        state.beside = home.clone();
        let dir = home.join("instruments/synth/local/two");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("two.yinse.json");
        std::fs::write(&file, file_text(&json!({ "format": ys::FORMAT, "name": "two", "tables": { "a": "saw" }, "osc": [{ "table": "a", "level": 0.8 }] })))
            .unwrap();
        let spec = format!("yinse:{}", file.display());
        let a = bounce(&state, &spec, &spec, 57).unwrap();
        assert!(blend_side(&json!({ "wav": a["path"] })).unwrap()["note"].as_f64().is_some_and(|n| (n - 57.0).abs() < 0.2));
        for bad in ["no.such.thing", "yinse:synth/nobody/nothing", "../../x"] {
            assert!(bounce(&state, &spec, bad, 57).unwrap_err().contains("not an instrument"), "{bad}");
        }
        let mut cur = open(&state, &spec).unwrap();
        cur["stack"][0]["patch"]["osc"][0]["blend"] = json!({ "a": { "wav": a["path"] }, "b": { "wav": a["path"], "root": 57 }, "mix": 0.25 });
        save(&state, &json!({ "spec": spec, "patch": cur["stack"][0]["patch"] })).unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!((doc["osc"][0]["blend"]["b"]["wav"].as_str(), doc["version"].as_u64()), (a["file"].as_str(), Some(u64::from(ys::VERSION))));
        assert_eq!(open(&state, &spec).unwrap()["stack"][0]["patch"]["osc"][0]["blend"]["a"]["wav"], a["path"]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_explored_sound_is_named_by_numbers_only() {
        let state = state_for(None);
        assert!(explore_at(&state, "123-04").is_ok_and(|(d, n)| d.ends_with("123") && n == "04"));
        for bad in ["", "04", "../x-1", "1-../../x", "/etc-1", "1-1/.."] {
            assert!(explore_at(&state, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_an_older_muser_cannot_read_says_so() {
        for new in [
            json!({ "lfo": [{ "shape": "wander" }] }),
            json!({ "lfo": [{}, {}, {}, {}, {}] }),
            json!({ "env": { "env4": {} } }),
            json!({ "osc": [{ "snap": { "notes": [0, 7] } }] }),
            json!({ "mod": [{ "source": "bend", "target": "level", "amount": 1 }] }),
        ] {
            assert!(needs_v3(&new), "{new}");
        }
        assert!(!needs_v3(
            &json!({ "lfo": [{ "shape": "sine" }, {}, {}, {}], "env": { "env2": {} }, "osc": [{}], "mod": [{ "source": "wheel", "target": "level", "amount": 1 }] })
        ));
    }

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
