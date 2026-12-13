//! `muser view`：给人听、调音量的页面，由本地服务与引擎联动。
//!
//! - 服务只监听 127.0.0.1。页面不下载整首音频：按播放进度向服务分段取已经混好的立体声（16-bit PCM），
//!   页面内存只占几秒钟，曲子多长都行。
//! - 边渲染边播放：引擎流式渲染，开头一小段好了就能播（乐器边演奏边出声，同时录进缓存），
//!   波形与电平随渲染进度补齐。
//! - 页面上改音量、静音、独奏，服务用引擎重新渲染（乐器输出有缓存，只重跑效果、总线与主总线），
//!   新版本渲染过当前播放位置后从这里无缝换上。独奏只用于试听，不写进工程。
//! - 「保存」只把改过的 `gain_db` / `muted` 写回工程文件；工程文件被别人（AI）改了会自动重新渲染、页面刷新。
//! - `--device`：声音从本机声卡出（`muser_engine::playback::Player`），页面只做遥控；改推子、静音、独奏
//!   在播放中即时生效，不等重新渲染。浏览器模式的渲染照常进行（波形、电平，并填充跳转用的乐器缓存）。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{anyhow, bail, Result};
use muser_core::routing::{self, Node};
use muser_core::Project;
use muser_engine::{AudioBuffer, RenderCache, RenderSettings, Renderer, METER_WINDOW};
use serde_json::{json, Value};

use crate::web::{header, host_allowed, query, read_body, respond_json};

const PAGE: &str = include_str!("view.html");
/// 页面上的波形条数。
const PEAKS: usize = 2000;

/// 立体声 f32 的前 `n` 帧 → 交错的 16-bit PCM（小端），追加到 `out`。
fn pcm16(audio: &AudioBuffer<f32>, n: usize, out: &mut Vec<u8>) {
    let (l, r) = (audio.channel(0), audio.channel(1));
    out.reserve(n * 4);
    for f in 0..n {
        for s in [l[f], r[f]] {
            out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
        }
    }
}

/// 交错的 16-bit 立体声 PCM → WAV 文件。
fn wav16(pcm: &[u8], sample_rate: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(44 + pcm.len());
    let len = pcm.len() as u32;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// 下载用的 Content-Disposition：ASCII 文件名兜底，`filename*` 给出 UTF-8 原名。
fn attachment(name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
    let encoded: String =
        name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// 波形：整首分成 [`PEAKS`] 段，每段每 4 帧取一个样本的峰值。`audio` 的前 `n` 帧是整首的第 `at` 帧起。
fn add_peaks(peaks: &mut [f32], total: usize, audio: &AudioBuffer<f32>, at: usize, n: usize) {
    let per = total.max(1).div_ceil(PEAKS).max(1);
    for i in 0..n {
        let f = at + i;
        if (f % per).is_multiple_of(4) {
            let p = &mut peaks[(f / per).min(PEAKS - 1)];
            *p = p.max(audio.channel(0)[i].abs().max(audio.channel(1)[i].abs()));
        }
    }
}

/// 电平：每 [`METER_WINDOW`] 帧一组 `[左峰值, 右峰值]`。`audio` 的前 `n` 帧是整首的第 `at` 帧起。
fn add_meter(meter: &mut Vec<[f32; 2]>, audio: &AudioBuffer<f32>, at: usize, n: usize) {
    for i in 0..n {
        let w = (at + i) / METER_WINDOW;
        if meter.len() <= w {
            meter.push([0.0; 2]);
        }
        for (c, m) in meter[w].iter_mut().enumerate() {
            *m = m.max(audio.channel(c)[i].abs());
        }
    }
}

/// 标准 base64。
fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// 电平：线性峰值 → 0..=255（-60 dBFS..=0 dBFS 线性映射到 dB 刻度），交错 L/R，base64。
fn encode_meter(peaks: &[[f32; 2]]) -> String {
    let q = |p: f32| {
        let db = 20.0 * f64::from(p.max(1e-9)).log10();
        (((db + 60.0) / 60.0).clamp(0.0, 1.0) * 255.0).round() as u8
    };
    base64(&peaks.iter().flat_map(|[l, r]| [q(*l), q(*r)]).collect::<Vec<u8>>())
}

/// 效果器在信号流图里的显示：类型、简短标签、侧链键。
fn chain(list: &[muser_core::EffectSlot]) -> Vec<Value> {
    use muser_core::Effect;
    list.iter()
        .map(|slot| {
            let e = &slot.effect;
            let (label, sidechain) = match e {
                Effect::Plugin { path, id, params, .. } => {
                    let stem = Path::new(path).file_stem().map_or_else(|| path.clone(), |s| s.to_string_lossy().to_string());
                    // LV2 的 id 是 URI（同一个 bundle 含很多插件），取末段区分；VST3 的十六进制 id 不显示。
                    let uri_tail = id.as_deref().filter(|i| i.contains('/')).and_then(|i| i.rsplit(['/', '#']).next());
                    let pick = ["effect", "@preset", "type", "FX Type"].iter().find_map(|k| params.get(*k).and_then(Value::as_str)).or(uri_tail);
                    (pick.map_or(stem.clone(), |p| format!("{stem}: {p}")), None)
                }
                Effect::Compressor { .. } | Effect::Vocoder { .. } => (e.type_name().to_string(), e.sidechain().map(str::to_string)),
                Effect::Eq { shape, .. } => (format!("eq {shape}"), None),
                e => (e.type_name().to_string(), None),
            };
            // 当前的取值（页面的效果器面板用）：内置效果器的参数、插件的路径与参数。
            let mut values = serde_json::to_value(e).unwrap_or_default();
            if let Some(o) = values.as_object_mut() {
                o.remove("type");
            }
            json!({ "type": e.type_name(), "label": label, "sidechain": sidechain, "bypass": slot.bypass, "values": values })
        })
        .collect()
}

/// 页面提交的一项改动。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, PartialEq)]
struct Change {
    node: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gain_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    muted: Option<bool>,
    /// 效果链每一格是否旁通（整条链，按顺序）。`node` 还可以是 `master`（主总线的效果链）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bypass: Option<Vec<bool>>,
    /// 改效果器的参数：效果链第几格 → 要改的字段（写法同工程里那一格，如 `{ "drive_db": 24 }`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fx: Option<BTreeMap<usize, serde_json::Map<String, Value>>>,
}

fn effects_mut<'a>(p: &'a mut Project, id: &str) -> Result<&'a mut Vec<muser_core::EffectSlot>, String> {
    if id == "master" {
        return Ok(&mut p.master_effects);
    }
    match parse_node(id).ok_or_else(|| format!("invalid node '{id}'"))? {
        ("tracks", i) => p.tracks.get_mut(i).map(|t| &mut t.effects),
        (_, i) => p.buses.get_mut(i).map(|b| &mut b.effects),
    }
    .ok_or_else(|| format!("no {id}"))
}

#[derive(serde::Deserialize)]
struct MixBody {
    #[serde(default)]
    changes: Vec<Change>,
    /// 给出时整体替换独奏集合（节点 id）。
    #[serde(default)]
    solo: Option<Vec<String>>,
}

/// 已经开着一个插件窗口时又点了"打开"：是同一个就把它提到最前面；是别的就说清楚是哪个。
/// 插件在窗口标题里的名字：文件名去掉 `.vst3` / `.clap`（`/` 与 Windows 的 `\\` 都当分隔符）。
fn plugin_display_name(spec: &str) -> String {
    let path = muser_engine::plugin::split_spec(spec).0;
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path).trim_end_matches(".vst3").trim_end_matches(".clap").to_string()
}

fn front_or_busy(e: &mut EditSession, same: bool) -> Result<(), String> {
    use std::io::Write;
    if same {
        return writeln!(e.stdin, "{}", json!({ "cmd": "front" })).and_then(|_| e.stdin.flush()).map_err(|err| format!("plugin window has exited: {err}"));
    }
    let what = match &e.fx {
        Some((node, i)) => format!("{} ({node} effect {})", e.label, i + 1),
        None => format!("{} (tracks[{}])", e.label, e.track),
    };
    Err(format!("the window of {what} is still open (maybe behind other windows): close it first"))
}

/// 插件窗口子进程的错误输出转进 view 的日志（插件弹的提示、加载失败都在这里）；Qt 的布局警告这类噪声不转。
fn forward_stderr(child: &mut std::process::Child) {
    let Some(err) = child.stderr.take() else { return };
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
            let l = line.trim();
            let noise = l.is_empty()
                || l.starts_with("qrc:")
                || l.contains("QML")
                || l.starts_with('^')
                || l.starts_with("Rectangle {")
                || l.starts_with("model:")
                || l.starts_with("QFileSystemWatcher")
                || l.starts_with("Requested MSAA");
            if !noise {
                eprintln!("[plugin] {l}");
            }
        }
    });
}

/// 节点的效果链第 `index` 格在工程 JSON 里的位置（JSON pointer）。
fn fx_pointer(node: &str, index: usize) -> Option<String> {
    if node == "master" {
        return Some(format!("/master_effects/{index}"));
    }
    let (kind, i) = parse_node(node)?;
    Some(format!("/{kind}/{i}/effects/{index}"))
}

/// 解析 `tracks[i]` / `buses[i]`。
fn parse_node(id: &str) -> Option<(&str, usize)> {
    let (kind, rest) = id.split_once('[')?;
    let i = rest.strip_suffix(']')?.parse().ok()?;
    matches!(kind, "tracks" | "buses").then_some((kind, i))
}

fn node_id(n: Node) -> String {
    match n {
        Node::Track(i) => format!("tracks[{i}]"),
        Node::Bus(i) => format!("buses[{i}]"),
    }
}

type Fields<'a> = (&'a mut f64, &'a mut bool, &'a mut Vec<muser_core::Automation>);

fn fields<'a>(p: &'a mut Project, id: &str) -> Result<Fields<'a>, String> {
    let (kind, i) = parse_node(id).ok_or_else(|| format!("invalid node '{id}'"))?;
    match kind {
        "tracks" => p.tracks.get_mut(i).map(|t| (&mut t.gain_db, &mut t.muted, &mut t.automation)),
        _ => p.buses.get_mut(i).map(|b| (&mut b.gain_db, &mut b.muted, &mut b.automation)),
    }
    .ok_or_else(|| format!("{id} does not exist"))
}

/// 音量自动化的取值是绝对 dB，会盖过推子。推子改了 `delta` dB 时，把 `gain_db` 自动化整体平移同样的量
/// （DAW 里的 trim），这样有音量自动化的轨推子照样有效。
fn shift_gain_automation(autos: &mut [muser_core::Automation], delta: f64) {
    use muser_core::automation::Shape;
    let clamp = |v: f64| (v + delta).clamp(-80.0, 24.0);
    for a in autos.iter_mut().filter(|a| a.target.trim() == "gain_db") {
        match &mut a.shape {
            Shape::Points { points, .. } => {
                for (_, v) in points.iter_mut() {
                    if let Some(x) = v.as_f64() {
                        *v = json!(clamp(x));
                    }
                }
            }
            Shape::Lfo { min, max, .. } | Shape::Random { min, max, .. } => {
                *min = clamp(*min);
                *max = clamp(*max);
            }
        }
    }
}

fn has_gain_automation(autos: &[muser_core::Automation]) -> bool {
    autos.iter().any(|a| a.target.trim() == "gain_db")
}

fn apply_to_project(p: &mut Project, changes: &[Change]) -> Result<(), String> {
    for c in changes {
        if let Some(b) = &c.bypass {
            let fx = effects_mut(p, &c.node)?;
            if b.len() != fx.len() {
                return Err(format!("{}.bypass must have {} entries (the effect chain length)", c.node, fx.len()));
            }
            for (slot, on) in fx.iter_mut().zip(b) {
                slot.bypass = *on;
            }
        }
        if let Some(edits) = &c.fx {
            let fx = effects_mut(p, &c.node)?;
            for (i, m) in edits {
                let slot = fx.get_mut(*i).ok_or_else(|| format!("{} has no effect #{i}", c.node))?;
                if m.contains_key("type") {
                    return Err("the effect type cannot change here".into());
                }
                let mut v = serde_json::to_value(&*slot).map_err(|e| e.to_string())?;
                v.as_object_mut().ok_or("effect is not an object")?.extend(m.clone());
                let next: muser_core::EffectSlot = serde_json::from_value(v).map_err(|e| format!("{}.effects[{i}]: {e}", c.node))?;
                next.effect.validate()?;
                *slot = next;
            }
        }
        if c.node == "master" {
            if let Some(g) = c.gain_db {
                if !(-80.0..=24.0).contains(&g) {
                    return Err(format!("master.gain_db = {g} is out of range [-80, 24]"));
                }
                p.master_gain_db = g;
            }
            continue;
        }
        let (gain, muted, autos) = fields(p, &c.node)?;
        if let Some(g) = c.gain_db {
            if !(-80.0..=24.0).contains(&g) {
                return Err(format!("{}.gain_db = {g} is out of range [-80, 24]", c.node));
            }
            shift_gain_automation(autos, g - *gain);
            *gain = g;
        }
        if let Some(m) = c.muted {
            *muted = m;
        }
    }
    Ok(())
}

/// 把改动写进原始 JSON（只动改了的字段，保留文件里其它写法）。
fn apply_to_json(v: &mut Value, changes: &[Change], working: &Project) -> Result<()> {
    let mut working = working.clone();
    for c in changes {
        if let Some(b) = &c.bypass {
            let list = match c.node.as_str() {
                "master" => v.get_mut("master_effects"),
                id => {
                    let (kind, i) = parse_node(id).ok_or_else(|| anyhow!("invalid node '{id}'"))?;
                    v.get_mut(kind).and_then(|a| a.get_mut(i)).and_then(|o| o.get_mut("effects"))
                }
            }
            .and_then(Value::as_array_mut)
            .ok_or_else(|| anyhow!("the project file has no effect chain for {}", c.node))?;
            for (fx, on) in list.iter_mut().zip(b) {
                if let Some(o) = fx.as_object_mut() {
                    if *on {
                        o.insert("bypass".into(), json!(true));
                    } else {
                        o.remove("bypass");
                    }
                }
            }
        }
        if let Some(edits) = &c.fx {
            let list = match c.node.as_str() {
                "master" => v.get_mut("master_effects"),
                id => {
                    let (kind, i) = parse_node(id).ok_or_else(|| anyhow!("invalid node '{id}'"))?;
                    v.get_mut(kind).and_then(|a| a.get_mut(i)).and_then(|o| o.get_mut("effects"))
                }
            }
            .and_then(Value::as_array_mut)
            .ok_or_else(|| anyhow!("the project file has no effect chain for {}", c.node))?;
            // 只写改了的字段，文件里其它写法不动。
            for (i, m) in edits {
                let o = list.get_mut(*i).and_then(Value::as_object_mut).ok_or_else(|| anyhow!("{} has no effect #{i}", c.node))?;
                o.extend(m.clone());
            }
        }
        if c.node == "master" {
            if let (Some(g), Some(o)) = (c.gain_db, v.as_object_mut()) {
                o.insert("master_gain_db".into(), json!(g));
            }
            continue;
        }
        let autos = fields(&mut working, &c.node).map_err(|e| anyhow!(e))?.2.clone();
        let (kind, i) = parse_node(&c.node).ok_or_else(|| anyhow!("invalid node '{}'", c.node))?;
        let obj = v.get_mut(kind).and_then(|a| a.get_mut(i)).and_then(Value::as_object_mut).ok_or_else(|| anyhow!("the project file has no {}", c.node))?;
        if let Some(g) = c.gain_db {
            obj.insert("gain_db".into(), json!(g));
            if has_gain_automation(&autos) {
                obj.insert("automation".into(), serde_json::to_value(&autos)?);
            }
        }
        if let Some(m) = c.muted {
            obj.insert("muted".into(), json!(m));
        }
    }
    Ok(())
}

/// 工作副本相对文件的改动（只列出确实不同的字段）。
fn diff(file: &Project, working: &Project) -> Vec<Change> {
    let mut out = Vec::new();
    let flags = |fx: &[muser_core::EffectSlot]| fx.iter().map(|e| e.bypass).collect::<Vec<_>>();
    // 效果器参数：每一格里取值不同的字段（旁通另算）。
    let params = |a: &[muser_core::EffectSlot], b: &[muser_core::EffectSlot]| {
        let mut m = BTreeMap::new();
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            let (vx, vy) = (serde_json::to_value(&x.effect).unwrap_or_default(), serde_json::to_value(&y.effect).unwrap_or_default());
            let (Some(ox), Some(oy)) = (vx.as_object(), vy.as_object()) else { continue };
            let d: serde_json::Map<String, Value> = oy.iter().filter(|(k, v)| ox.get(*k) != Some(v)).map(|(k, v)| (k.clone(), v.clone())).collect();
            if !d.is_empty() {
                m.insert(i, d);
            }
        }
        (!m.is_empty()).then_some(m)
    };
    let mut push = |node: String, g0: f64, g1: f64, m0: bool, m1: bool, (a, b): (&[muser_core::EffectSlot], &[muser_core::EffectSlot])| {
        let (b0, b1) = (flags(a), flags(b));
        let c = Change { node, gain_db: (g0 != g1).then_some(g1), muted: (m0 != m1).then_some(m1), bypass: (b0 != b1).then_some(b1), fx: params(a, b) };
        if c.gain_db.is_some() || c.muted.is_some() || c.bypass.is_some() || c.fx.is_some() {
            out.push(c);
        }
    };
    for (i, (a, b)) in file.tracks.iter().zip(&working.tracks).enumerate() {
        push(format!("tracks[{i}]"), a.gain_db, b.gain_db, a.muted, b.muted, (&a.effects, &b.effects));
    }
    for (i, (a, b)) in file.buses.iter().zip(&working.buses).enumerate() {
        push(format!("buses[{i}]"), a.gain_db, b.gain_db, a.muted, b.muted, (&a.effects, &b.effects));
    }
    push("master".into(), file.master_gain_db, working.master_gain_db, false, false, (&file.master_effects, &working.master_effects));
    out
}

/// 独奏：只留下独奏的音轨、以及经过（直接或间接送进）独奏总线的音轨。总线本身不静音。
fn with_solo(p: &Project, solo: &BTreeSet<String>) -> Project {
    let mut q = p.clone();
    if solo.is_empty() {
        return q;
    }
    let Ok(plan) = routing::plan(p) else { return q };
    let mut down: HashMap<Node, Vec<Node>> = HashMap::new();
    for e in &plan.edges {
        if let Some(b) = e.to {
            down.entry(e.from).or_default().push(Node::Bus(b));
        }
    }
    // 插件的直接输出也算"送进"那条总线。
    for t in &plan.taps {
        if let Some(b) = t.to {
            down.entry(Node::Track(t.track)).or_default().push(Node::Bus(b));
        }
    }
    let reaches_solo = |start: Node| {
        let mut stack = vec![start];
        let mut seen = BTreeSet::new();
        while let Some(n) = stack.pop() {
            let id = node_id(n);
            if solo.contains(&id) {
                return true;
            }
            if seen.insert(id) {
                stack.extend(down.get(&n).into_iter().flatten().copied());
            }
        }
        false
    };
    for i in 0..q.tracks.len() {
        if !reaches_solo(Node::Track(i)) {
            q.tracks[i].muted = true;
        }
    }
    q
}

/// 页面需要的工程摘要（不含音频）。
fn summary(working: &Project, solo: &BTreeSet<String>) -> Value {
    let sections: Vec<Value> = muser_engine::arrange::timeline(working)
        .unwrap_or_default()
        .iter()
        .map(|s| json!({ "name": s.name, "occurrence": s.occurrence, "start": s.start, "length": s.length }))
        .collect();
    let blocks = muser_engine::arrange::part_blocks(working);
    // 音色加载不了、换了内置替身的轨（页面上标出来）
    let stood = muser_engine::stand_in::find(working);
    let arranged = muser_engine::arrange::arranged(working);
    let working: &Project = match &arranged {
        Ok(a) => a,
        Err(_) => working,
    };
    let fx = |list: &[muser_core::EffectSlot]| list.iter().map(|e| e.type_name()).collect::<Vec<_>>();
    let mut nodes = Vec::new();
    for (i, t) in working.tracks.iter().enumerate() {
        let id = format!("tracks[{i}]");
        let clips: Vec<Value> = t
            .clips
            .iter()
            .enumerate()
            .map(|(ci, c)| {
                let notes: Vec<Value> =
                    muser_engine::clip_notes(working, i, ci).unwrap_or_default().iter().map(|n| json!([n.start.0, n.length.0, n.pitch])).collect();
                let mut v = json!({ "start": c.start.0, "length": c.length.0, "notes": notes });
                if let Some(a) = &c.audio {
                    let name = std::path::Path::new(&a.file).file_name().map_or(a.file.clone(), |n| n.to_string_lossy().into_owned());
                    v["audio"] = json!(name);
                    if let Some((wave, beats)) = muser_engine::audio::clip_wave(working, c, 400) {
                        v["wave"] = json!(wave.iter().map(|x| (x * 100.0).round() / 100.0).collect::<Vec<_>>());
                        v["wave_beats"] = json!(beats);
                    }
                }
                v
            })
            .collect();
        nodes.push(json!({
            "id": id, "kind": "track", "name": if t.name.is_empty() { id.clone() } else { t.name.clone() },
            "instrument": t.instrument, "label": t.instrument_params.get("@label"), "output": t.output.as_deref().unwrap_or("master"), "sends": t.sends,
            "gain_db": t.gain_db, "muted": t.muted, "solo": solo.contains(&id), "effects": fx(&t.effects), "clips": clips,
            "parts": blocks.get(i).map_or_else(Vec::new, |v| v.iter().map(|(s, l, k)| json!({ "start": s, "length": l, "key": k })).collect::<Vec<_>>()),
            "gain_auto": has_gain_automation(&t.automation), "chain": chain(&t.effects),
            "stand_in": stood.iter().find(|s| s.track == i).map(|s| json!({ "with": s.with, "reason": s.reason })),
        }));
    }
    for (i, b) in working.buses.iter().enumerate() {
        let id = format!("buses[{i}]");
        nodes.push(json!({
            "id": id, "kind": "bus", "name": b.name, "output": b.output.as_deref().unwrap_or("master"), "sends": b.sends,
            "gain_db": b.gain_db, "muted": b.muted, "solo": solo.contains(&id), "effects": fx(&b.effects), "clips": [],
            "gain_auto": has_gain_automation(&b.automation), "chain": chain(&b.effects),
        }));
    }
    // 每小节从第几拍开始（段落可以各有拍号）；多给 16 小节盖住结尾的余响。
    let map = working.bar_map();
    let tm = working.tempo_map();
    let beat_secs: Option<Vec<f64>> =
        (!tm.is_constant()).then(|| (0..working.duration_beats().0 as usize + 64).map(|b| (tm.secs_at(b as f64) * 1e4).round() / 1e4).collect());
    let bar_starts: Vec<f64> = (0..map.bars_until(working.duration_beats().0) + 16).map(|b| map.bar_start(b)).collect();
    json!({
        "name": working.name, "tempo": working.tempo,
        "beats_per_bar": working.bar_beats(),
        "bar_starts": bar_starts,
        // 速度会变时：每一整拍在第几秒（页面在两拍之间按直线插值）；不变时为 null，页面按 tempo 算。
        "beat_secs": beat_secs,
        "time_signature": format!("{}/{}", working.time_signature.numerator, working.time_signature.denominator),
        "duration_beats": working.duration_beats().0,
        "master_gain_db": working.master_gain_db, "master_effects": fx(&working.master_effects),
        "master_chain": chain(&working.master_effects),
        "nodes": nodes, "sections": sections,
    })
}

/// 一个版本：边渲染边往里写，读的一方按已渲染的部分取。
struct Version {
    /// 整首的帧数。
    frames: usize,
    summary: Value,
    progress: Mutex<Progress>,
    grown: Condvar,
}

#[derive(Default)]
struct Progress {
    pcm: Vec<u8>,
    /// 已渲染的帧数。
    rendered: usize,
    peaks: Vec<f32>,
    /// 整首主输出的响度（渲染到结尾才有）。
    loudness: Option<muser_engine::Level>,
    /// 节点 id（或 "master"）→ 电平。
    meters: BTreeMap<String, Vec<[f32; 2]>>,
    /// 渲染到结尾（或失败、被新请求取代）后不再增长。
    done: bool,
    seconds_to_render: f64,
}

struct State {
    /// 文件里的工程（最近一次成功读取）。
    file: Option<Project>,
    /// 工作副本 = 文件 + 页面改动。
    working: Option<Project>,
    /// 录好、贴到工作副本里还没保存的录音（保存时写进工程文件）。
    takes: Vec<crate::takes::Take>,
    /// 页面上剪开 / 挪动过片段的音频轨（按轨名，保存时整条轨的 clips 写回），与给人看的说明。
    clip_dirty: BTreeSet<String>,
    clip_edits: Vec<String>,
    solo: BTreeSet<String>,
    /// 有新的渲染请求（渲染线程处理后清除）。
    requested: bool,
    rendering: bool,
    version: u64,
    current: Option<Arc<Version>>,
    /// 上一版，供正在拉取的旧分段读完。
    previous: Option<(u64, Arc<Version>)>,
    error: Option<String>,
    file_mtime: Option<SystemTime>,
    /// 页面最近取音频的位置（帧），新版本渲染过这里才换上。
    fetching_at: usize,
    /// 声卡播放器当前载入的工程（去掉推子、静音后的 JSON；变了要重新载入）。
    #[cfg(feature = "device")]
    player_shape: Option<String>,
    /// 播放中结构变了的工程（只有声卡播放器用）：等这一版渲染完、乐器输出进了缓存再交给声卡播放器（声卡线程不现场载入乐器，换音色时不卡）。
    #[cfg_attr(not(feature = "device"), allow(dead_code))]
    player_pending: Option<Project>,
}

struct Shared {
    path: PathBuf,
    settings: RenderSettings,
    state: Mutex<State>,
    wake: Condvar,
    /// 乐器输出缓存：渲染线程填充，声卡播放跳转时复用。
    cache: Arc<Mutex<RenderCache>>,
    #[cfg(feature = "device")]
    player: Option<muser_engine::playback::Player>,
    /// 正在进行的音色编辑（插件界面子进程），同一时间一个。
    edit: Mutex<Option<EditSession>>,
}

/// 一次音色编辑：`muser plugin edit --serve` 子进程，插件状态每次自动存盘都同步进工程并重新渲染。
struct EditSession {
    track: usize,
    /// 插件引用（`路径#id`）。
    spec: String,
    label: String,
    stdin: std::process::ChildStdin,
    open: bool,
    synced: Option<SystemTime>,
    /// 已经把 `@state` 写进工程文件。
    wrote: bool,
    out: PathBuf,
    /// 打开前的音轨 JSON 与状态文件内容：放弃时恢复。
    backup: (Value, Option<Vec<u8>>),
    /// 采集：载入的是插件的这个内置音色，状态存在本机音色库里，结束时记进音色库索引。
    capture: Option<(muser_engine::presets::PluginRef, String)>,
    /// 采集没成功等，给页面看。
    error: Option<String>,
    /// 提示（如"载入的是另一个音色，已按它存进音色库"）。
    notice: Option<String>,
    /// 改的是效果器：(节点 id, 效果链第几格)；`None` 时是 `track` 的乐器。
    fx: Option<(String, usize)>,
}

/// 这次打开混音页以来，每条轨（按轨名）在每件乐器上用过的参数和乐器参数的自动化：换走时记下，换回来时还给它。
/// （《星河》的尼龙吉他调好的五个参数，就是试了一下别的音色再换回来丢掉的。）
type Kept = (Option<Value>, Vec<Value>);
static KEPT: std::sync::LazyLock<Mutex<HashMap<(String, String), Kept>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// 换了乐器：旧乐器的参数与针对乐器参数的自动化（`target: instrument`）跟着旧乐器走——记下来，从这条轨上拿掉；
/// 新乐器是这条轨之前用过的，就把它当时的参数和自动化放回来。音量、声像、效果器的自动化一直留着。
fn switch_instrument(t: &mut serde_json::Map<String, Value>, instrument: &str) {
    let of_instrument = |x: &Value| x.get("target").and_then(Value::as_str).map(str::trim) == Some("instrument");
    let name = t.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
    let old = t.get("instrument").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    if old == instrument.trim() {
        return;
    }
    let params = t.remove("instrument_params");
    let mut lanes = Vec::new();
    if let Some(a) = t.get_mut("automation").and_then(Value::as_array_mut) {
        lanes = a.iter().filter(|x| of_instrument(x)).cloned().collect();
        a.retain(|x| !of_instrument(x));
        if a.is_empty() {
            t.remove("automation");
        }
    }
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if params.is_some() || !lanes.is_empty() {
        kept.insert((name.clone(), old), (params, lanes));
    }
    t.insert("instrument".into(), json!(instrument));
    if let Some((params, lanes)) = kept.get(&(name, instrument.trim().to_string())).cloned() {
        if let Some(p) = params {
            t.insert("instrument_params".into(), p);
        }
        if !lanes.is_empty() {
            let a = t.entry("automation").or_insert_with(|| json!([]));
            if let Some(a) = a.as_array_mut() {
                a.extend(lanes);
            }
        }
    }
}

/// 这台机器上录的音源，和写进音轨的写法：`$MUSER_YSVOCAL_PATH` 里的写名字（`ysvocal:panlm`）；
/// 别处的写完整的路径——`muser studio` 里选的那个和它旁边的、主目录下 `voices/` 里的。
fn voicebanks() -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = muser_engine::ysvocal::library().into_iter().map(|(name, dir)| (format!("ysvocal:{name}"), dir)).collect();
    let mut roots: Vec<PathBuf> = Vec::new();
    let chosen = std::fs::read_to_string(crate::studio::settings_file())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["voicebank"].as_str().map(PathBuf::from));
    if let Some(parent) = chosen.as_ref().and_then(|c| c.parent()) {
        roots.push(parent.to_path_buf());
    }
    if let Some(home) = muser_engine::plugin::home_dir() {
        roots.push(home.join("voices"));
    }
    let mut others: Vec<PathBuf> = chosen.into_iter().filter(|c| crate::studio::is_voicebank(c)).collect();
    for root in roots {
        let mut found: Vec<PathBuf> =
            std::fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir() && crate::studio::is_voicebank(p)).collect();
        found.sort();
        others.extend(found);
    }
    let same = |a: &Path, b: &Path| a.canonicalize().ok().zip(b.canonicalize().ok()).is_some_and(|(a, b)| a == b);
    for p in others {
        if !out.iter().any(|(_, d)| same(d, &p)) {
            out.push((format!("ysvocal:{}", p.display()), p));
        }
    }
    out
}

/// 两个插件引用是不是同一个插件（`#id` 可省略：省略时文件里只有一个插件）。
fn same_plugin(a: &str, b: &str) -> bool {
    let (pa, ia) = muser_engine::plugin::split_spec(a);
    let (pb, ib) = muser_engine::plugin::split_spec(b);
    pa == pb && (ia.is_none() || ib.is_none() || ia == ib)
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl Shared {
    fn request_render(&self, st: &mut State) {
        st.requested = true;
        self.wake.notify_all();
        #[cfg(feature = "device")]
        if let (Some(player), Some(w)) = (&self.player, &st.working) {
            let p = with_solo(w, &st.solo);
            // 只改了推子、静音时即时生效；别的变了（文件被改）重新载入。
            let mut shape = p.clone();
            for t in &mut shape.tracks {
                (t.gain_db, t.muted) = (0.0, false);
                t.automation.retain(|a| a.target.trim() != "gain_db");
            }
            for b in &mut shape.buses {
                (b.gain_db, b.muted) = (0.0, false);
                b.automation.retain(|a| a.target.trim() != "gain_db");
            }
            shape.master_gain_db = 0.0;
            let shape = serde_json::to_string(&shape).unwrap_or_default();
            if st.player_shape.as_deref() == Some(shape.as_str()) {
                match st.player_pending.as_mut() {
                    Some(pending) => *pending = p,
                    None => player.set_mix(p),
                }
            } else if player.status().playing && st.player_shape.is_some() {
                // 正在播放时结构变了（换音色、改音符…）：旧的接着放，这一版渲染完、乐器输出进了缓存再在当前位置换上，
                // 免得声卡线程现场载入乐器而卡顿。
                st.player_shape = Some(shape);
                st.player_pending = Some(p);
            } else if p.tracks.iter().any(|t| t.instrument.trim().starts_with("plugin:")) {
                // 第一次载入 / 没在播放，但工程里有插件乐器：也先挂着，等这一版渲染完、
                // 乐器输出进了缓存再交（见 render_loop）。声卡线程自己建渲染器会另起一个插件实例，
                // 而 Kontakt 这类插件在第二个实例上会永久卡在载入采样，且它握着 cache 锁，
                // 会把页面渲染线程一起拖死在 store_instruments 上。
                st.player_shape = Some(shape);
                st.player_pending = Some(p);
            } else {
                // 没在播放（或第一次载入）且只有内置乐器：立刻交给声卡，边渲染边播。
                st.player_shape = Some(shape);
                st.player_pending = None;
                player.load(p);
            }
        }
    }

    /// 从磁盘读工程（启动时、文件变化时）。页面上未保存的推子、静音、效果器改动在新文件上重新套用
    /// （插件窗口存状态也会改文件，不能因此丢掉页面上的改动）；套不上（结构变了）才丢弃。录音、剪辑片段的改动丢弃。
    fn reload(&self) {
        let m = mtime(&self.path);
        let loaded = std::fs::read_to_string(&self.path)
            .map_err(|e| format!("read failed: {e}"))
            .and_then(|t| Project::from_json(&t).map(|p| p.at_file(&self.path)).map_err(|e| format!("parse failed: {e}")));
        let mut st = self.state.lock().unwrap();
        st.file_mtime = m;
        match loaded {
            Ok(p) => {
                let had_changes = match (&st.file, &st.working) {
                    (Some(f), Some(w)) => !diff(f, w).is_empty(),
                    _ => false,
                };
                let pending = match (&st.file, &st.working) {
                    (Some(f), Some(w)) => diff(f, w),
                    _ => Vec::new(),
                };
                let mut working = p.clone();
                let kept = !pending.is_empty() && apply_to_project(&mut working, &pending).is_ok();
                if !kept {
                    working = p.clone();
                }
                if (had_changes && !kept) || !st.takes.is_empty() || !st.clip_edits.is_empty() {
                    eprintln!("[view] the project file changed; discarding the page's unsaved edits (the recording files are still in recordings/ and can be placed again)");
                } else if kept {
                    eprintln!("[view] the project file changed; the page's unsaved mix edits are kept on top of it");
                }
                st.takes.clear();
                st.clip_dirty.clear();
                st.clip_edits.clear();
                // 结构变了（音轨/总线增删）时，独奏可能指向别的节点：清空。
                let same_shape = st.file.as_ref().is_some_and(|f| f.tracks.len() == p.tracks.len() && f.buses.len() == p.buses.len());
                if !same_shape {
                    st.solo.clear();
                }
                st.working = Some(working);
                st.file = Some(p);
                self.request_render(&mut st);
            }
            Err(e) => {
                eprintln!("[view] {e}");
                st.error = Some(e);
            }
        }
    }

    /// 渲染线程：总是渲染最新的工作副本。渲染中来了新请求就放下当前这版，从头渲染新的。
    fn render_loop(&self) {
        loop {
            let project = {
                let mut st = self.state.lock().unwrap();
                while !st.requested {
                    st = self.wake.wait(st).unwrap();
                }
                st.requested = false;
                st.rendering = true;
                st.working.as_ref().map(|w| (with_solo(w, &st.solo), summary(w, &st.solo)))
            };
            let Some((project, summary)) = project else {
                self.state.lock().unwrap().rendering = false;
                continue;
            };
            let t0 = std::time::Instant::now();
            muser_engine::trace(|| "view: render start".to_string());
            // 复制一份缓存（Arc 克隆）在锁外建渲染器：插件实例化要几秒，不能攥着共享锁。
            let snapshot = self.cache.lock().unwrap().snapshot();
            muser_engine::trace(|| "view: cache snapshot taken".to_string());
            let renderer = {
                let r = Renderer::new(&project, self.settings, Some(&snapshot), false);
                muser_engine::trace(|| format!("view: renderer built ok={}", r.is_ok()));
                r
            }
            .map(|r| r.with_meters().recording());
            let mut r = match renderer {
                Ok(r) => r,
                Err(e) => {
                    self.fail(format!("{e:#}"));
                    continue;
                }
            };
            let total = r.total_frames();
            muser_engine::trace(|| format!("view: process loop start, total={total}"));
            let v = Arc::new(Version {
                frames: total,
                summary,
                progress: Mutex::new(Progress { peaks: vec![0.0; PEAKS], ..Default::default() }),
                grown: Condvar::new(),
            });
            // 还没有可播的版本时立即换上，否则等渲染过页面的播放位置。
            let mut published = false;
            if self.state.lock().unwrap().current.is_none() {
                self.publish(&v);
                published = true;
            }
            let mut block = AudioBuffer::<f32>::new(2, 8192);
            let mut loud = muser_engine::SongLoudness::new(f64::from(self.settings.sample_rate));
            let outcome = loop {
                let n = match r.process(&mut block) {
                    Ok(0) => break Ok(true),
                    Ok(n) => n,
                    Err(e) => break Err(format!("{e:#}")),
                };
                {
                    let mut pr = v.progress.lock().unwrap();
                    let at = pr.rendered;
                    pcm16(&block, n, &mut pr.pcm);
                    loud.add(&mut block, n);
                    add_peaks(&mut pr.peaks, total, &block, at, n);
                    add_meter(pr.meters.entry("master".into()).or_default(), &block, at, n);
                    pr.rendered = at + n;
                    // 节点电平每秒更新一次（复制有代价）。
                    if pr.rendered / 48_000 != at / 48_000 {
                        muser_engine::trace(|| format!("view: rendered {}/{} frames", pr.rendered, total));
                        for m in r.meters() {
                            pr.meters.insert(node_id(m.node), m.peaks);
                        }
                    }
                    pr.seconds_to_render = t0.elapsed().as_secs_f64();
                }
                v.grown.notify_all();
                let st = self.state.lock().unwrap();
                let past_playhead = v.progress.lock().unwrap().rendered >= st.fetching_at + self.settings.sample_rate as usize;
                let superseded = st.requested;
                drop(st);
                if !published && past_playhead {
                    self.publish(&v);
                    published = true;
                }
                if superseded {
                    break Ok(false);
                }
            };
            {
                let mut pr = v.progress.lock().unwrap();
                if matches!(outcome, Ok(true)) {
                    for m in r.meters() {
                        pr.meters.insert(node_id(m.node), m.peaks);
                    }
                    pr.loudness = Some(loud.level());
                }
                pr.done = true;
                pr.seconds_to_render = t0.elapsed().as_secs_f64();
            }
            v.grown.notify_all();
            match outcome {
                Ok(true) => {
                    if !published {
                        self.publish(&v);
                    }
                    muser_engine::trace(|| "view: render done, storing instruments".to_string());
                    let mut cache = self.cache.lock().unwrap();
                    muser_engine::trace(|| "view: instrument cache locked".to_string());
                    r.store_instruments(&mut cache);
                    muser_engine::trace(|| "view: instruments stored".to_string());
                    let entries = cache.len();
                    let bytes = cache.bytes() as f64 / 1e6;
                    // 先把这一版的渲染器（含插件实例）放掉，再把工程交给声卡线程：
                    // 万一声卡那边要自己建乐器（比如带直接输出的插件不在缓存里），
                    // 也不会和这一份实例同时存在。
                    drop(cache);
                    drop(r);
                    muser_engine::trace(|| "view: renderer dropped, handing to player".to_string());
                    let mut st = self.state.lock().unwrap();
                    self.hand_to_player(&mut st);
                    st.rendering = st.requested;
                    st.error = None;
                    eprintln!("[view] version {}: rendered {:.1}s (instrument cache {entries} entries, {bytes:.0} MB)", st.version, t0.elapsed().as_secs_f64());
                }
                Ok(false) => {}
                Err(e) => self.fail(e),
            }
        }
    }

    /// 换上新版本（上一版留着，让正在取的分段读完）。
    fn publish(&self, v: &Arc<Version>) {
        let mut st = self.state.lock().unwrap();
        if let Some(cur) = st.current.take() {
            st.previous = Some((st.version, cur));
        }
        st.version += 1;
        st.current = Some(Arc::clone(v));
    }

    /// 把等着的工程交给声卡播放器（在当前位置换上）。
    fn hand_to_player(&self, st: &mut State) {
        #[cfg(feature = "device")]
        if let (Some(player), Some(p)) = (&self.player, st.player_pending.take()) {
            player.load(p);
        }
        let _ = st;
    }

    fn fail(&self, msg: String) {
        eprintln!("[view] render failed: {msg}");
        let mut st = self.state.lock().unwrap();
        // 渲染失败也交过去：声卡那边报出同样的错误，或用能渲染的部分。
        self.hand_to_player(&mut st);
        st.rendering = st.requested;
        st.error = Some(msg);
    }

    fn mix(&self, body: MixBody) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        let working = st.working.as_mut().ok_or("the project has not loaded successfully")?;
        let mut next = working.clone();
        apply_to_project(&mut next, &body.changes)?;
        *working = next;
        if let Some(solo) = body.solo {
            for id in &solo {
                parse_node(id).ok_or_else(|| format!("invalid node '{id}'"))?;
            }
            st.solo = solo.into_iter().collect();
        }
        self.request_render(&mut st);
        Ok(())
    }

    fn save(&self) -> Result<usize, String> {
        let mut st = self.state.lock().unwrap();
        let (Some(file), Some(working)) = (&st.file, &st.working) else { return Err("the project has not loaded successfully".into()) };
        let changes = diff(file, working);
        let transpose = (file.transpose != working.transpose).then_some(working.transpose);
        if changes.is_empty() && st.takes.is_empty() && st.clip_dirty.is_empty() && transpose.is_none() {
            return Ok(0);
        }
        let takes = st.takes.clone();
        // 剪开 / 挪动过的音频轨：整条轨的片段照工作副本写回。
        let edited: Vec<(String, Value)> = st
            .clip_dirty
            .iter()
            .filter_map(|n| working.tracks.iter().find(|t| &t.name == n).map(|t| (n.clone(), serde_json::to_value(&t.clips).unwrap_or(Value::Null))))
            .collect();
        let n_edits = st.clip_edits.len();
        let write = || -> Result<()> {
            let text = std::fs::read_to_string(&self.path)?;
            let mut v: Value = serde_json::from_str(&text)?;
            apply_to_json(&mut v, &changes, working)?;
            for t in &takes {
                crate::takes::place_json(&mut v, t, &working.tempo_map())?;
            }
            if let (Some(n), Some(o)) = (transpose, v.as_object_mut()) {
                if n == 0 {
                    o.remove("transpose");
                } else {
                    o.insert("transpose".into(), json!(n));
                }
            }
            for (name, clips) in &edited {
                let t = v
                    .get_mut("tracks")
                    .and_then(Value::as_array_mut)
                    .and_then(|a| a.iter_mut().find(|t| t.get("name").and_then(Value::as_str) == Some(name.as_str())))
                    .ok_or_else(|| anyhow!("the project file has no track '{name}'"))?;
                t["clips"] = clips.clone();
            }
            std::fs::write(&self.path, serde_json::to_string_pretty(&v)? + "\n")?;
            Ok(())
        };
        write().map_err(|e| format!("save failed: {e:#}"))?;
        st.file = st.working.clone();
        st.takes.clear();
        st.clip_dirty.clear();
        st.clip_edits.clear();
        // 自己写的文件不触发重新加载。
        st.file_mtime = mtime(&self.path);
        let n = changes.len() + takes.len() + n_edits + usize::from(transpose.is_some());
        eprintln!("[view] saved {n} change(s) to {}", self.path.display());
        Ok(n)
    }

    /// 可选的音色：内置乐器、`$MUSER_SFZ_PATH` 里的 SFZ、`$MUSER_YINSE_PATH` 音色库里的 yinse 乐器（直接换）、扫描到的 VST3 / CLAP 乐器插件（在插件窗口里选）。
    fn sound_choices() -> Vec<Value> {
        let mut out: Vec<Value> = muser_engine::instrument::catalog()
            .into_iter()
            .map(|i| json!({ "spec": i.name, "name": i.name, "vendor": i.family, "description": i.description, "format": "builtin" }))
            .collect();
        // 人声：内置的几个声部，和这台机器上录的音源（`ysvocal:<文件夹>`）
        out.extend(
            muser_engine::instrument::catalog()
                .into_iter()
                .filter(|i| i.name.starts_with("yinse.voice."))
                .map(|i| json!({ "spec": i.name, "name": i.name, "vendor": "built-in", "description": i.description, "format": "vocal" })),
        );
        out.extend(voicebanks().into_iter().map(|(spec, dir)| {
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let takes = muser_engine::voice_record::recorded_anywhere(&dir, 60.0).len();
            json!({ "spec": spec, "name": name, "vendor": "voicebank", "description": format!("{} · {takes} syllables", dir.display()), "format": "vocal", "path": dir.display().to_string() })
        }));
        // 训练出来的歌手（`yssinger:<名字>`）：歌手目录里有导出的模型的
        for root in muser_engine::yssinger::roots() {
            let mut found: Vec<PathBuf> =
                std::fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.path()).filter(|d| d.join(muser_engine::yssinger::FILE).is_file()).collect();
            found.sort();
            for dir in found {
                let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let steps = muser_engine::yssinger::describe(&dir.join(muser_engine::yssinger::FILE)).and_then(|h| h["steps"].as_u64()).unwrap_or(0);
                out.push(json!({ "spec": format!("yssinger:{name}"), "name": name, "vendor": "trained singer", "description": format!("{} · a model of this voice trained with muser-singer ({steps} steps); sings pinyin lyrics", dir.display()), "format": "vocal" }));
            }
        }
        out.extend(muser_engine::sfz::library().into_iter().map(|(rel, path)| {
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| rel.clone());
            let group = rel.split('/').next().filter(|g| *g != rel).unwrap_or("").to_string();
            json!({ "spec": format!("sfz:{rel}"), "name": name, "vendor": group, "format": "sfz" })
        }));
        out.extend(muser_engine::modal::library().into_iter().map(|e| {
            let source = [e.source, e.license].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            let description = [e.description, source].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" — ");
            json!({ "spec": e.spec, "name": e.name, "vendor": e.family, "description": description, "format": "yinse" })
        }));
        if cfg!(all(any(target_os = "macos", windows), feature = "host")) {
            if let Ok((list, _)) = muser_engine::plugin::scan(false) {
                out.extend(
                    list.into_iter()
                        .filter(|p| p.kind == "instrument" && (p.format == "vst3" || p.format == "clap"))
                        .map(|p| json!({ "spec": format!("plugin:{}#{}", p.path, p.id), "name": p.name, "vendor": p.vendor, "format": p.format })),
                );
            }
        }
        out
    }

    /// 直接换成一个不需要插件窗口的音色（内置乐器名或 `sfz:…`）：写进工程文件（文件监视会重新渲染）。
    fn sound_use(&self, ti: usize, instrument: &str, label: &str) -> Result<(), String> {
        if self.edit.lock().unwrap().as_ref().is_some_and(|e| e.open && e.track == ti) {
            return Err("this track's plugin window is still open: finish or discard it first".into());
        }
        let write = || -> Result<()> {
            let text = std::fs::read_to_string(&self.path)?;
            let mut v: Value = serde_json::from_str(&text)?;
            let t = v
                .get_mut("tracks")
                .and_then(|t| t.get_mut(ti))
                .and_then(Value::as_object_mut)
                .ok_or_else(|| anyhow!("the project file has no tracks[{ti}]"))?;
            if t.get("instrument").and_then(Value::as_str) != Some(instrument) {
                switch_instrument(t, instrument);
            }
            let label = label.trim();
            if !label.is_empty() {
                let p = t.entry("instrument_params").or_insert_with(|| json!({}));
                if let Some(p) = p.as_object_mut() {
                    p.insert("@label".into(), json!(label));
                }
            }
            std::fs::write(&self.path, serde_json::to_string_pretty(&v)? + "\n")?;
            Ok(())
        };
        write().map_err(|e| format!("failed to write back to the project: {e:#}"))
    }

    /// 打开第 `ti` 条音轨的音色编辑：`spec` 是要用的乐器插件（和现在的不同就换乐器，从插件的初始音色开始）。
    /// `fresh`：从插件的初始状态开始（载入一个新音色），否则从这条轨现在的音色开始调。
    fn edit_open(self: &Arc<Self>, ti: usize, spec: &str, label: &str, fresh: bool) -> Result<(), String> {
        self.edit_open_with(ti, spec, label, None, fresh)
    }

    /// 插件的一个内置音色：能直接换成状态的（自动 / 已采集）写进工程；要在插件窗口里载入的开一个采集窗口
    /// （在 Finder / 资源管理器里选中音色文件，人或 agent 把它载入后点完成），状态存进本机音色库，下次直接用。
    fn preset_use(self: &Arc<Self>, ti: usize, spec: &str, file: &str) -> Result<&'static str, String> {
        use muser_engine::presets;
        let p = presets::plugin_ref(spec)?;
        let x = presets::find(&p, file)?;
        if x.load != presets::Load::Manual {
            let state = presets::state_for(&p, &x)?;
            let write = || -> Result<()> {
                let text = std::fs::read_to_string(&self.path)?;
                let mut v: Value = serde_json::from_str(&text)?;
                let t = v
                    .get_mut("tracks")
                    .and_then(|t| t.get_mut(ti))
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| anyhow!("the project file has no tracks[{ti}]"))?;
                let same = t.get("instrument").and_then(Value::as_str).and_then(|i| i.strip_prefix("plugin:")).is_some_and(|c| same_plugin(c, &p.spec()[7..]));
                if !same {
                    switch_instrument(t, &p.spec());
                }
                t.insert("instrument_params".into(), json!({ "@state": state.display().to_string(), "@label": x.name }));
                std::fs::write(&self.path, serde_json::to_string_pretty(&v)? + "\n")?;
                Ok(())
            };
            write().map_err(|e| format!("failed to write back to the project: {e:#}"))?;
            return Ok("used");
        }
        // 这条轨的采集窗口已经开着：换成载入这个音色，窗口不用关。
        {
            use std::io::Write;
            let mut edit = self.edit.lock().unwrap();
            if let Some(e) = edit.as_mut().filter(|e| e.open && e.track == ti && e.capture.is_some() && same_plugin(&e.spec, &p.spec()[7..])) {
                let title = format!("{} - load '{}', then click Done in muser", p.name, x.name);
                e.label = x.name.clone();
                e.capture = Some((p, x.file));
                let line = json!({ "cmd": "title", "title": title });
                writeln!(e.stdin, "{line}").and_then(|_| e.stdin.flush()).map_err(|err| format!("plugin window has exited: {err}"))?;
                return Ok("retarget");
            }
        }
        let label = x.name.clone();
        self.edit_open_with(ti, &p.spec(), &label, Some((p, x.file)), true)?;
        Ok("capture")
    }

    fn edit_open_with(
        self: &Arc<Self>,
        ti: usize,
        spec: &str,
        label: &str,
        capture: Option<(muser_engine::presets::PluginRef, String)>,
        fresh: bool,
    ) -> Result<(), String> {
        let spec = spec.strip_prefix("plugin:").unwrap_or(spec);
        if !cfg!(any(target_os = "macos", windows)) {
            return Err("the plugin UI is currently supported on macOS and Windows only".into());
        }
        let mut edit = self.edit.lock().unwrap();
        if let Some(e) = edit.as_mut().filter(|e| e.open) {
            let same = e.fx.is_none() && e.track == ti && capture.is_none() && !fresh;
            return front_or_busy(e, same);
        }
        let (name, current, mut params) = {
            let st = self.state.lock().unwrap();
            let file = st.file.as_ref().ok_or("the project has not loaded successfully")?;
            let t = file.tracks.get(ti).ok_or_else(|| format!("no tracks[{ti}]"))?;
            if t.instrument == "audio" {
                return Err("an audio track has no instrument".into());
            }
            (if t.name.is_empty() { format!("track{ti}") } else { t.name.clone() }, t.instrument.clone(), t.instrument_params.clone())
        };
        let keep = current.strip_prefix("plugin:").is_some_and(|c| same_plugin(c, spec));
        if !keep || capture.is_some() || fresh {
            // 换插件、采集、载入新音色：从插件的初始状态开始。
            params.clear();
        }
        params.remove("@label");
        let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
        let dir = self.path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let dir = std::fs::canonicalize(dir).map_err(|e| format!("{e}"))?;
        let stem = self.path.file_stem().and_then(|s| s.to_str()).unwrap_or("project").trim_end_matches(".muser");
        let out = match &capture {
            Some((p, file)) => muser_engine::presets::library_state_path(p, file),
            None => dir.join(format!("{stem}.{safe}.muserstate")),
        };
        if let Some(d) = out.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let text = std::fs::read_to_string(&self.path).map_err(|e| format!("failed to read the project: {e}"))?;
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("failed to parse the project: {e}"))?;
        let backup = (v["tracks"][ti].clone(), std::fs::read(&out).ok());
        if !keep || capture.is_some() || fresh {
            // 换插件 / 重新采集 / 新音色：旧的状态文件不能沿用（放弃时从 backup 恢复）。
            let _ = std::fs::remove_file(&out);
        }
        let plugin_name = plugin_display_name(spec);
        let mut child = std::process::Command::new(std::env::current_exe().map_err(|e| format!("{e}"))?)
            .args([
                "plugin",
                "edit",
                spec,
                "--serve",
                "--params",
                &Value::Object(params).to_string(),
                "--title",
                &match &capture {
                    Some(_) => format!("{plugin_name} - load '{label}', then click Done in muser · {name}"),
                    None => format!("{plugin_name} — {name} · muser"),
                },
                "-o",
            ])
            .arg(&out)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to start the plugin UI: {e}"))?;
        forward_stderr(&mut child);
        let stdin = child.stdin.take().ok_or("the child process has no stdin")?;
        let stdout = child.stdout.take().ok_or("the child process has no stdout")?;
        let label = if label.trim().is_empty() { plugin_name } else { label.trim().to_string() };
        eprintln!("[view] opened the UI of {spec} (tracks[{ti}]); state syncs to {}", out.display());
        *edit = Some(EditSession {
            track: ti,
            spec: spec.to_string(),
            label,
            stdin,
            open: true,
            synced: None,
            wrote: false,
            out,
            backup,
            capture,
            error: None,
            notice: None,
            fx: None,
        });
        drop(edit);
        self.watch_editor(child, stdout);
        Ok(())
    }

    /// 编辑子进程：每次存了状态就同步进工程，窗口关了收尾。
    fn watch_editor(self: &Arc<Self>, mut child: std::process::Child, stdout: std::process::ChildStdout) {
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
                if line.contains("\"saved\"") {
                    me.edit_synced();
                }
            }
            let _ = child.wait();
            me.edit_finish();
            eprintln!("[view] plugin window closed");
        });
    }

    /// 打开一个插件效果器的窗口（`node` 的效果链第 `index` 格）：人在窗口里调，状态随时存进
    /// `<工程名>.<节点>.fx<index>.muserstate`，写进那一格的 `params."@state"`。
    fn fx_open(self: &Arc<Self>, node: &str, index: usize) -> Result<(), String> {
        if !cfg!(any(target_os = "macos", windows)) {
            return Err("the plugin UI is currently supported on macOS and Windows only".into());
        }
        let mut edit = self.edit.lock().unwrap();
        if let Some(e) = edit.as_mut().filter(|e| e.open) {
            return front_or_busy(e, e.fx.as_ref().is_some_and(|(n, i)| n == node && *i == index));
        }
        let text = std::fs::read_to_string(&self.path).map_err(|e| format!("failed to read the project: {e}"))?;
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("failed to parse the project: {e}"))?;
        let pointer = fx_pointer(node, index).ok_or_else(|| format!("invalid node '{node}'"))?;
        let slot = v.pointer(&pointer).cloned().ok_or_else(|| format!("{node} has no effect #{index}"))?;
        if slot["type"] != "plugin" {
            return Err("only plugin effects have their own window; built-in effects are adjusted on the page".into());
        }
        let path = slot["path"].as_str().ok_or("the plugin effect has no path")?;
        let spec = match slot["id"].as_str() {
            Some(id) => format!("{path}#{id}"),
            None => path.to_string(),
        };
        let mut params = slot["params"].as_object().cloned().unwrap_or_default();
        // 状态文件是相对工程的：交给子进程前换成绝对路径。
        let dir = self.path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let dir = std::fs::canonicalize(dir).map_err(|e| format!("{e}"))?;
        if let Some(st) = params.get("@state").and_then(Value::as_str).map(|s| dir.join(s)) {
            params.insert("@state".into(), json!(st.display().to_string()));
        }
        let stem = self.path.file_stem().and_then(|s| s.to_str()).unwrap_or("project").trim_end_matches(".muser");
        let safe: String = node.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect::<String>().trim_matches('-').to_string();
        let out = dir.join(format!("{stem}.{safe}.fx{index}.muserstate"));
        let backup = (slot, std::fs::read(&out).ok());
        let plugin_name = plugin_display_name(&spec);
        let mut child = std::process::Command::new(std::env::current_exe().map_err(|e| format!("{e}"))?)
            .args([
                "plugin",
                "edit",
                &spec,
                "--serve",
                "--params",
                &Value::Object(params).to_string(),
                "--title",
                &format!("{plugin_name} — {node} effect {} · muser", index + 1),
                "-o",
            ])
            .arg(&out)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to start the plugin UI: {e}"))?;
        forward_stderr(&mut child);
        let stdin = child.stdin.take().ok_or("the child process has no stdin")?;
        let stdout = child.stdout.take().ok_or("the child process has no stdout")?;
        eprintln!("[view] opened the UI of effect {spec} ({node} #{index}); state syncs to {}", out.display());
        *edit = Some(EditSession {
            track: 0,
            spec,
            label: plugin_name,
            stdin,
            open: true,
            synced: None,
            wrote: false,
            out,
            backup,
            capture: None,
            error: None,
            notice: None,
            fx: Some((node.to_string(), index)),
        });
        drop(edit);
        self.watch_editor(child, stdout);
        Ok(())
    }

    /// 编辑子进程存了一次盘：第一次把乐器、`@state`、`@label` 写进工程文件（文件监视会重新渲染），之后只重新渲染。
    fn edit_synced(&self) {
        let mut edit = self.edit.lock().unwrap();
        let Some(e) = edit.as_mut() else { return };
        e.synced = Some(SystemTime::now());
        if !e.wrote {
            if let Err(err) = self.edit_write(e) {
                eprintln!("[view] failed to write back to the project: {err}");
                return;
            }
            e.wrote = true;
        } else {
            drop(edit);
            let mut st = self.state.lock().unwrap();
            self.request_render(&mut st);
        }
    }

    fn edit_write(&self, e: &EditSession) -> Result<()> {
        let text = std::fs::read_to_string(&self.path)?;
        let mut v: Value = serde_json::from_str(&text)?;
        if let Some((node, i)) = &e.fx {
            let slot = fx_pointer(node, *i)
                .and_then(|p| v.pointer_mut(&p))
                .and_then(Value::as_object_mut)
                .ok_or_else(|| anyhow!("the project file has no {node} effect #{i}"))?;
            // 打开窗口就是要听它：旁通着的打开（放弃时连同旁通一起恢复）。
            slot.remove("bypass");
            let p = slot.entry("params").or_insert_with(|| json!({}));
            let p = p.as_object_mut().ok_or_else(|| anyhow!("params is not an object"))?;
            p.insert("@state".into(), json!(e.out.display().to_string()));
            std::fs::write(
                &self.path,
                serde_json::to_string_pretty(&v)?
                    + "
",
            )?;
            return Ok(());
        }
        let t = v
            .get_mut("tracks")
            .and_then(|t| t.get_mut(e.track))
            .and_then(Value::as_object_mut)
            .ok_or_else(|| anyhow!("the project file has no tracks[{}]", e.track))?;
        let keep = t.get("instrument").and_then(Value::as_str).and_then(|i| i.strip_prefix("plugin:")).is_some_and(|c| same_plugin(c, &e.spec));
        if !keep {
            switch_instrument(t, &format!("plugin:{}", e.spec));
        }
        let p = t.entry("instrument_params").or_insert_with(|| json!({}));
        let p = p.as_object_mut().ok_or_else(|| anyhow!("instrument_params is not an object"))?;
        p.insert("@state".into(), json!(e.out.display().to_string()));
        p.insert("@label".into(), json!(e.label));
        std::fs::write(&self.path, serde_json::to_string_pretty(&v)? + "\n")?;
        Ok(())
    }

    /// 发命令给编辑子进程：`play`（循环试听这条音轨的音符）/ `stop` / `done`（`label` 可改名）/ `cancel`（恢复打开前的样子）。
    fn edit_cmd(&self, cmd: &str, label: Option<&str>) -> Result<(), String> {
        use std::io::Write;
        let mut edit = self.edit.lock().unwrap();
        let e = edit.as_mut().filter(|e| e.open).ok_or("no plugin window is open")?;
        let line = match cmd {
            "play" if e.fx.is_some() => return Err("an effect window has no audition: play the project in the page".into()),
            "play" => {
                let st = self.state.lock().unwrap();
                let p = st.working.as_ref().ok_or("the project has not loaded successfully")?;
                let p = muser_engine::arrange::arranged(p).map_err(|e| e.to_string())?;
                let mut notes = Vec::new();
                for (ci, c) in p.tracks.get(e.track).map(|t| t.clips.as_slice()).unwrap_or_default().iter().enumerate() {
                    for n in muser_engine::clip_notes(&p, e.track, ci).unwrap_or_default() {
                        notes.push((n.pitch, c.start.0 + n.start.0, n.length.0, n.velocity));
                    }
                }
                if notes.is_empty() {
                    return Err("this track has no notes to audition".into());
                }
                // 从第一个音所在的小节起，最多 8 小节一圈。
                let bar = f64::from(p.time_signature.numerator) * 4.0 / f64::from(p.time_signature.denominator);
                let from = (notes.iter().map(|n| n.1).fold(f64::INFINITY, f64::min) / bar).floor() * bar;
                let end = notes.iter().map(|n| n.1 + n.2).fold(0.0, f64::max);
                let beats = ((end - from) / bar).ceil().clamp(1.0, 8.0) * bar;
                let notes: Vec<_> = notes.into_iter().filter(|n| n.1 >= from && n.1 < from + beats).map(|n| (n.0, n.1 - from, n.2, n.3)).collect();
                json!({ "cmd": "play", "notes": notes, "beats": beats, "tempo": p.tempo })
            }
            "stop" | "done" | "cancel" => json!({ "cmd": cmd }),
            _ => return Err(format!("unknown command '{cmd}'")),
        };
        if let Some(l) = label.map(str::trim).filter(|l| !l.is_empty()) {
            if l != e.label {
                e.label = l.to_string();
                if e.wrote {
                    self.edit_write(e).map_err(|err| format!("failed to write back to the project: {err:#}"))?;
                }
            }
        }
        if cmd == "cancel" {
            self.edit_restore(e)?;
            e.wrote = false;
        }
        writeln!(e.stdin, "{line}").and_then(|_| e.stdin.flush()).map_err(|err| format!("plugin window has exited: {err}"))
    }

    /// 编辑窗口关了之后：采集的先听一遍（没声音就恢复原样）、认出实际载入的是哪个音色、记进音色库；
    /// 自己调的存一份进音色库的"我的音色"。听与认要几秒，不拿着锁做。
    fn edit_finish(&self) {
        use muser_engine::presets;
        let job = self
            .edit
            .lock()
            .unwrap()
            .as_ref()
            .filter(|e| e.wrote && e.out.is_file())
            .map(|e| (e.spec.clone(), e.capture.clone(), e.out.clone(), e.label.clone(), e.fx.is_some()));
        let outcome: Option<Result<(String, PathBuf, Option<String>), String>> = job.map(|(spec, capture, out, label, fx)| {
            let p = presets::plugin_ref(&spec)?;
            let Some((_, target)) = capture else {
                if fx {
                    return Ok((label, out, None));
                }
                // 自己调的音色：存进"我的音色"，工程里仍用自己的那份。
                presets::save_mine(&p, &label, &out)?;
                eprintln!("[view] saved to my sounds: {label}");
                return Ok((label, out, None));
            };
            let mut params = serde_json::Map::new();
            params.insert("@state".into(), json!(out.display().to_string()));
            let silent = muser_engine::sounds::describe(&p.spec(), &params, None, true).map_or(true, |c| c.summary.starts_with("Silent:"));
            if silent {
                return Err(format!("'{label}' did not load (the saved state is silent); restored to how it was before opening: try again and wait for it to finish loading in the plugin window before clicking Done"));
            }
            // 实际载入的是哪个：吻合度最高的那个（目标本身吻合就用目标）。
            let all: Vec<presets::Preset> = presets::presets(&p).into_iter().filter(|x| !x.file.ends_with(".muserstate")).collect();
            let ranked = presets::identify(&out, &all);
            let target_score = ranked.iter().find(|(_, x)| x.file == target).map_or(0.0, |r| r.0);
            let (file, name, notice) = match ranked.first() {
                Some((score, best)) if *score >= 0.3 && target_score < 0.3 => {
                    (best.file.clone(), best.name.clone(), Some(format!("the window loaded '{}', not '{label}': saved to the sound library as '{}'", best.name, best.name)))
                }
                _ => (target.clone(), label.clone(), None),
            };
            let fin = presets::library_state_path(&p, &file);
            if fin != out {
                std::fs::rename(&out, &fin).or_else(|_| std::fs::copy(&out, &fin).map(|_| ())).map_err(|e| format!("failed to save to the sound library: {e}"))?;
            }
            presets::record_capture(&p, &file, &fin)?;
            eprintln!("[view] captured {name} -> {}", fin.display());
            Ok((name, fin, notice))
        });
        let mut edit = self.edit.lock().unwrap();
        let Some(e) = edit.as_mut() else { return };
        e.open = false;
        match outcome {
            Some(Ok((name, fin, notice))) => {
                if fin != e.out || name != e.label {
                    (e.out, e.label) = (fin, name);
                    if let Err(err) = self.edit_write(e) {
                        eprintln!("[view] failed to write back to the project: {err}");
                    }
                }
                e.notice = notice;
            }
            Some(Err(msg)) => {
                if let Err(r) = self.edit_restore(e) {
                    eprintln!("[view] restore failed: {r}");
                }
                e.wrote = false;
                eprintln!("[view] {msg}");
                e.error = Some(msg);
            }
            None => {}
        }
    }

    /// 恢复打开编辑之前的音轨与状态文件。
    fn edit_restore(&self, e: &EditSession) -> Result<(), String> {
        if e.wrote {
            let restore = || -> Result<()> {
                let text = std::fs::read_to_string(&self.path)?;
                let mut v: Value = serde_json::from_str(&text)?;
                match &e.fx {
                    Some((node, i)) => {
                        if let Some(slot) = fx_pointer(node, *i).and_then(|p| v.pointer_mut(&p)) {
                            *slot = e.backup.0.clone();
                        }
                    }
                    None => v["tracks"][e.track] = e.backup.0.clone(),
                }
                std::fs::write(&self.path, serde_json::to_string_pretty(&v)? + "\n")?;
                Ok(())
            };
            restore().map_err(|err| format!("failed to restore the project: {err:#}"))?;
        }
        match &e.backup.1 {
            Some(b) => std::fs::write(&e.out, b).map_err(|err| format!("failed to restore the state file: {err}"))?,
            None if e.wrote => {
                let _ = std::fs::remove_file(&e.out);
            }
            None => {}
        }
        Ok(())
    }

    fn edit_status(&self) -> Value {
        let edit = self.edit.lock().unwrap();
        match edit.as_ref() {
            Some(e) => json!({ "open": e.open, "track": e.track, "fx": e.fx, "spec": e.spec, "label": e.label, "error": e.error, "notice": e.notice,
                "synced": e.synced.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()) }),
            None => json!({ "open": false }),
        }
    }

    /// 存下一遍录音，贴到工作副本里（待保存）。
    fn record(&self, track: &str, start: f64, wav: &[u8]) -> Result<crate::takes::Take, String> {
        let take = crate::takes::store(&self.path, track, start, wav).map_err(|e| format!("{e:#}"))?;
        self.use_take(&take.file, true, true)?;
        Ok(take)
    }

    /// 勾选 / 取消清单里的某一遍（待保存）。勾上的可以和别的片段重叠，几遍一起响；
    /// `replace`（刚录完的一遍）换掉大半被它盖住的旧片段。整条轨的片段在保存时照工作副本写回。
    fn use_take(&self, file: &str, on: bool, replace: bool) -> Result<(), String> {
        let take = crate::takes::list(&self.path).into_iter().find(|t| t.file == file).ok_or_else(|| format!("no such take: {file}"))?;
        let mut st = self.state.lock().unwrap();
        let working = st.working.as_mut().ok_or("the project has not loaded successfully")?;
        let mut next = working.clone();
        if on {
            crate::takes::place(&mut next, &take, replace).map_err(|e| format!("{e:#}"))?;
        } else {
            crate::takes::unplace(&mut next, file);
        }
        *working = next;
        if !on && st.file.as_ref().is_some_and(|f| crate::takes::referenced(f, file)) {
            let name = file.rsplit('/').next().unwrap_or(file).to_string();
            st.clip_edits.push(format!("- take {name} (unticked)"));
        }
        st.takes.retain(|t| t.file != take.file);
        if on {
            st.takes.push(take.clone());
        }
        // 轨在文件里已经有了：保存时整条轨的片段照工作副本写回（取消勾选、被换掉的也就去掉了）。
        if st.file.as_ref().is_some_and(|f| f.tracks.iter().any(|t| t.name == take.track)) {
            st.clip_dirty.insert(take.track.clone());
        }
        self.request_render(&mut st);
        Ok(())
    }

    /// 整首变调（待保存）。
    fn set_transpose(&self, semitones: i64) -> Result<(), String> {
        if !(-24..=24).contains(&semitones) {
            return Err("transpose must be between -24 and 24 semitones".into());
        }
        let mut st = self.state.lock().unwrap();
        st.working.as_mut().ok_or("the project has not loaded successfully")?.transpose = semitones as i32;
        self.request_render(&mut st);
        Ok(())
    }

    /// 剪开或挪动音频轨上的一个片段（待保存）：`split` 在第几拍剪成两段，`start` 把片段挪到第几拍。
    fn edit_clip(&self, body: &Value) -> Result<(), String> {
        let num = |k: &str| body.get(k).and_then(Value::as_f64);
        let ti = num("track").ok_or("track is missing")? as usize;
        let ci = num("clip").ok_or("clip is missing")? as usize;
        let mut st = self.state.lock().unwrap();
        let working = st.working.as_mut().ok_or("the project has not loaded successfully")?;
        let delete = body.get("delete").and_then(Value::as_bool).unwrap_or(false);
        let what = match (num("split"), num("start")) {
            _ if delete => crate::clipedit::remove(working, ti, ci),
            (Some(at), _) => crate::clipedit::split(working, ti, ci, at),
            (None, Some(to)) => crate::clipedit::move_to(working, ti, ci, to),
            _ => return Err("split, start or delete is required".into()),
        }
        .map_err(|e| format!("{e:#}"))?;
        let name = working.tracks[ti].name.clone();
        st.clip_dirty.insert(name);
        st.clip_edits.push(what);
        self.request_render(&mut st);
        Ok(())
    }

    /// 删掉一遍。只是贴在工作副本里（还没保存）的，连那个片段一起拿掉；已经保存进工程的不删。
    fn delete_take(&self, file: &str) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        if st.file.as_ref().is_some_and(|f| crate::takes::referenced(f, file)) {
            return Err(format!("{file} is already saved in the project: first switch to another take in the project or delete that clip"));
        }
        crate::takes::delete(&self.path, file, false).map_err(|e| format!("{e:#}"))?;
        st.takes.retain(|t| t.file != file);
        // 删完变成空的、文件里也没有的新音频轨，一起去掉。
        let names: Vec<String> = st.file.as_ref().map(|f| f.tracks.iter().map(|t| t.name.clone()).collect()).unwrap_or_default();
        if let Some(w) = st.working.as_mut() {
            for t in &mut w.tracks {
                t.clips.retain(|c| c.audio.as_ref().is_none_or(|a| a.file != file));
            }
            w.tracks.retain(|t| !(t.clips.is_empty() && t.instrument.trim() == muser_core::audio::INSTRUMENT && !names.contains(&t.name)));
        }
        self.request_render(&mut st);
        Ok(())
    }

    fn reset(&self) {
        let mut st = self.state.lock().unwrap();
        st.working = st.file.clone();
        st.takes.clear();
        st.clip_dirty.clear();
        st.clip_edits.clear();
        st.solo.clear();
        self.request_render(&mut st);
    }

    fn status(&self) -> Value {
        let st = self.state.lock().unwrap();
        let progress = st.current.as_ref().map_or(0.0, |v| {
            let pr = v.progress.lock().unwrap();
            if pr.done {
                1.0
            } else {
                pr.rendered as f64 / v.frames.max(1) as f64
            }
        });
        json!({ "version": st.version, "rendering": st.rendering || st.requested, "progress": progress, "error": st.error, "device": self.device_status() })
    }

    fn state_json(&self) -> Value {
        let st = self.state.lock().unwrap();
        let changes = match (&st.file, &st.working) {
            (Some(f), Some(w)) => diff(f, w),
            _ => Vec::new(),
        };
        let mut out = match &st.current {
            Some(v) => {
                let pr = v.progress.lock().unwrap();
                let mut s = v.summary.clone();
                s["frames"] = json!(v.frames);
                s["rendered"] = json!(pr.rendered);
                s["peaks"] = json!(pr.peaks.iter().map(|p| (p * 1000.0).round() / 1000.0).collect::<Vec<_>>());
                s["render_seconds"] = json!((pr.seconds_to_render * 10.0).round() / 10.0);
                s["meters"] = json!(pr.meters.iter().map(|(k, m)| (k.clone(), encode_meter(m))).collect::<BTreeMap<_, _>>());
                s["meter_window"] = json!(METER_WINDOW);
                // 整首的响度：积分响度、最响的三秒、峰值
                s["loudness"] = json!(pr.loudness);
                s
            }
            None => json!({}),
        };
        out["ready"] = json!(st.current.is_some());
        out["device_mode"] = json!(!self.device_status().is_null());
        out["sample_rate"] = json!(self.settings.sample_rate);
        out["version"] = json!(st.version);
        out["rendering"] = json!(st.rendering || st.requested);
        out["error"] = json!(st.error);
        if let Some(f) = &st.file {
            let mut fv = serde_json::Map::new();
            for (i, t) in f.tracks.iter().enumerate() {
                fv.insert(format!("tracks[{i}]"), json!(t.gain_db));
            }
            for (i, b) in f.buses.iter().enumerate() {
                fv.insert(format!("buses[{i}]"), json!(b.gain_db));
            }
            out["file_values"] = Value::Object(fv);
        }
        out["changes"] = json!(changes);
        out["takes_pending"] = json!(st.takes);
        out["clip_edits"] = json!(st.clip_edits);
        out["transpose"] = json!(st.working.as_ref().map_or(0, |w| w.transpose));
        out["transpose_pending"] = json!(match (&st.file, &st.working) {
            (Some(f), Some(w)) if f.transpose != w.transpose => Some(w.transpose),
            _ => None,
        });
        let used = |p: &Option<Project>, f: &str| p.as_ref().is_some_and(|w| crate::takes::referenced(w, f));
        out["takes"] = json!(crate::takes::list(&self.path)
            .iter()
            .map(|t| json!({ "take": t, "in_use": used(&st.working, &t.file), "saved": used(&st.file, &t.file) }))
            .collect::<Vec<_>>());
        out["lyrics"] = json!(st.file.as_ref().and_then(|f| f.lyrics.clone()));
        out["karaoke"] = json!(st.file.as_ref().map(muser_engine::lyric::karaoke).unwrap_or_default());
        out["solo"] = json!(st.solo);
        out["project_path"] = json!(self.path.display().to_string());
        out["sound_edit"] = json!(cfg!(all(any(target_os = "macos", windows), feature = "host")));
        out
    }

    fn device_status(&self) -> Value {
        #[cfg(feature = "device")]
        if let Some(p) = &self.player {
            return json!(p.status());
        }
        Value::Null
    }

    /// 声卡播放的走带：`play` / `pause` / `seek`（`seconds`）/ `monitor`（`db`）。
    fn transport(&self, body: &Value) -> Result<(), String> {
        #[cfg(feature = "device")]
        if let Some(p) = &self.player {
            let num = |k: &str| body.get(k).and_then(Value::as_f64).ok_or_else(|| format!("{k} is required"));
            match body.get("action").and_then(Value::as_str) {
                Some("play") => p.play(),
                Some("pause") => p.pause(),
                Some("seek") => p.seek(num("seconds")?),
                Some("monitor") => p.set_monitor_db(num("db")?),
                _ => return Err("action must be play / pause / seek / monitor".into()),
            }
            return Ok(());
        }
        let _ = body;
        Err("not started with --device; sound plays in the browser".into())
    }

    /// 声卡模式录音：`start`（`seconds` 从哪里录、`count_beats` 预备拍、`beat_seconds`、`bar_beats`、`nudge_ms`）、
    /// `stop`（`track`：录进哪条轨；存成一遍并贴到工作副本，返回这一遍）、`measure`（测延迟，返回 `ms`）。
    fn device_record(&self, body: &Value) -> Result<Value, String> {
        #[cfg(feature = "device")]
        if let Some(p) = &self.player {
            let num = |k: &str| body.get(k).and_then(Value::as_f64).ok_or_else(|| format!("{k} is required"));
            return match body.get("action").and_then(Value::as_str) {
                Some("start") => {
                    let count = num("count_beats").unwrap_or(0.0).clamp(0.0, 64.0) as usize;
                    let bar = num("bar_beats").unwrap_or(4.0).clamp(1.0, 64.0) as usize;
                    p.record_start(num("seconds")?, count, num("beat_seconds")?, bar, num("nudge_ms").unwrap_or(0.0).clamp(-1000.0, 1000.0))?;
                    Ok(json!({ "ok": true }))
                }
                Some("stop") => {
                    let r = p.record_stop()?;
                    if r.samples.len() < r.sample_rate as usize / 10 {
                        return Err("recording too short".into());
                    }
                    let mut buf = muser_engine::AudioBuffer::<f32>::new(1, r.samples.len());
                    buf.channel_mut(0).copy_from_slice(&r.samples);
                    let mut wav = Vec::new();
                    muser_engine::wav::write(&mut wav, &buf, r.sample_rate, muser_engine::WavFormat::Int24).map_err(|e| format!("{e:?}"))?;
                    let tm = self.state.lock().unwrap().working.as_ref().ok_or("the project has not loaded successfully")?.tempo_map();
                    let beat = tm.beat_at(r.start as f64 / f64::from(r.sample_rate));
                    let track = body.get("track").and_then(Value::as_str).filter(|t| !t.trim().is_empty()).unwrap_or("vocal");
                    let take = self.record(track, beat, &wav)?;
                    Ok(json!({ "ok": true, "take": take, "dropped": r.dropped }))
                }
                Some("measure") => Ok(json!({ "ok": true, "ms": p.measure_latency()? })),
                _ => Err("action must be start / stop / measure".into()),
            };
        }
        let _ = body;
        Err("not started with --device: recording is done in the browser".into())
    }

    /// 导出文件名的主干：工程文件名去掉 `.muser.json` / `.json`。
    fn export_stem(&self) -> String {
        let name = self.path.file_name().map_or("muser".into(), |n| n.to_string_lossy().into_owned());
        let stem = name.strip_suffix(".json").unwrap_or(&name);
        stem.strip_suffix(".muser").unwrap_or(stem).to_string()
    }

    /// 当前混音（含页面上的推子、静音、独奏）导出成 MIDI。
    fn export_midi(&self) -> Result<Vec<u8>, String> {
        let working = self.state.lock().unwrap().working.clone().ok_or("the project has not been loaded yet")?;
        muser_engine::midi::export(&working).map(|m| m.bytes).map_err(|e| e.to_string())
    }

    /// 当前工程导出成 ABC（标准写法或 YuE2 写法，选项都用缺省）。
    fn export_abc(&self, yue2: bool) -> Result<Vec<u8>, String> {
        use muser_engine::abc_export::{AbcOptions, Dialect};
        let working = self.state.lock().unwrap().working.clone().ok_or("the project has not been loaded yet")?;
        let opts = AbcOptions::new(if yue2 { Dialect::Yue2 } else { Dialect::Standard });
        muser_engine::abc_export::export(&working, &opts).map(|o| o.text.into_bytes()).map_err(|e| e.to_string())
    }

    /// 当前版本（正在听的混音）编码成 MP3（320 kbit/s）。
    fn export_mp3(&self) -> Result<Vec<u8>, String> {
        let wav = self.export_wav()?;
        let pcm = &wav[44..];
        let n = pcm.len() / 4;
        let mut buf = muser_engine::AudioBuffer::<f32>::new(2, n);
        for c in 0..2 {
            for (i, x) in buf.channel_mut(c).iter_mut().enumerate() {
                let k = i * 4 + c * 2;
                *x = f32::from(i16::from_le_bytes([pcm[k], pcm[k + 1]])) / 32768.0;
            }
        }
        let working = self.state.lock().unwrap().working.clone().ok_or("the project has not been loaded yet")?;
        muser_engine::mp3_bytes(&working, &buf, self.settings.sample_rate).map_err(|e| e.to_string())
    }

    /// 导入 DAW 用的包（MIDI、整首混音、每轨分轨、说明），打成一个 zip。要从头渲染一遍（含分轨）。
    fn export_daw(&self) -> Result<Vec<u8>, String> {
        let working = self.state.lock().unwrap().working.clone().ok_or("the project has not been loaded yet")?;
        let dir = std::env::temp_dir().join(format!(
            "muser-daw-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        ));
        let r = muser_engine::daw::export_daw(&working, &dir, self.settings, &mut |_, _, _| {}).map_err(|e| e.to_string()).and_then(|_| {
            let mut files = Vec::new();
            let mut stack = vec![dir.clone()];
            while let Some(d) = stack.pop() {
                for entry in std::fs::read_dir(&d).map_err(|e| e.to_string())?.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else {
                        let rel = path.strip_prefix(&dir).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
                        files.push((format!("{}/{rel}", self.export_stem()), std::fs::read(&path).map_err(|e| e.to_string())?));
                    }
                }
            }
            files.sort_by(|a, b| a.0.cmp(&b.0));
            Ok(crate::zipfile::store(&files))
        });
        let _ = std::fs::remove_dir_all(&dir);
        r
    }

    /// 给可视化 / 视频用的数据（音符、自动化、段落、每帧电平），JSON。
    fn export_data(&self) -> Result<Vec<u8>, String> {
        let working = self.state.lock().unwrap().working.clone().ok_or("the project has not been loaded yet")?;
        let v = muser_engine::export_data::export(&working, Some(30), self.settings).map_err(|e| e.to_string())?;
        serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())
    }

    /// 当前版本（正在听的混音）整首的 16-bit WAV。还在渲染时等它渲染完。
    fn export_wav(&self) -> Result<Vec<u8>, String> {
        let v = self.state.lock().unwrap().current.clone().ok_or("no rendered version yet")?;
        let (pr, _) = v.grown.wait_timeout_while(v.progress.lock().unwrap(), Duration::from_secs(600), |pr| !pr.done).unwrap();
        if pr.rendered < v.frames {
            return Err("this version has not finished rendering (it failed or was superseded by a newer change); export later".into());
        }
        Ok(wav16(&pr.pcm[..v.frames * 4], self.settings.sample_rate))
    }

    /// 某版本的一段 PCM。还没渲染到的部分最多等 2 秒，返回已有的（可能为空）。
    /// 版本不在了返回 None（页面会重新取状态）。
    fn pcm(&self, version: u64, from: usize, frames: usize) -> Option<(Vec<u8>, usize)> {
        let mut st = self.state.lock().unwrap();
        let v = match (&st.current, &st.previous) {
            (Some(c), _) if st.version == version => c.clone(),
            (_, Some((pv, p))) if *pv == version => p.clone(),
            _ => return None,
        };
        st.fetching_at = from;
        drop(st);
        let from = from.min(v.frames);
        let (pr, _) = v.grown.wait_timeout_while(v.progress.lock().unwrap(), Duration::from_secs(2), |pr| pr.rendered <= from && !pr.done).unwrap();
        // 播放头跑到还没渲染到的地方（比如重启 view 后页面还在原来的位置）：返回空的，页面过会儿再取。
        let have = pr.rendered.min(pr.pcm.len() / 4);
        let from = from.min(have);
        let to = (from + frames.min(48_000 * 10)).min(have);
        Some((pr.pcm[from * 4..to * 4].to_vec(), v.frames))
    }
}

/// 效果器的描述表，给面板画旋钮和下拉框用。音箱的机型和箱体、哇音的踏板不是固定的几个：是这台机器的音色库里装了的那些，在这里填进去。
fn effect_specs() -> Value {
    let mut specs = json!(muser_core::effect::EFFECT_SPECS);
    let library = muser_engine::fx_library::library();
    // amp / cabinet 按类找；踏板有好几种（哇音、弹簧箱、旋转音箱），按文件的格式找
    let of = |kind: &str| library.iter().filter(|e| e.kind == kind || e.format == kind).map(|e| e.spec.clone()).collect::<Vec<_>>();
    let choice = |name: &str, first: &[&str], kind: &str, description: &str| {
        let mut choices: Vec<String> = first.iter().map(|s| (*s).to_string()).collect();
        choices.extend(of(kind));
        json!({ "name": name, "choices": choices, "default": first[0], "description": description })
    };
    for spec in specs.as_array_mut().into_iter().flatten() {
        let add: Vec<Value> = match spec["name"].as_str() {
            Some("amp") => vec![
                choice(
                    "model",
                    &[""],
                    "amp",
                    "The amp: a model of the yinse library on this machine (more: muser yinse search amp). Empty is the plain built-in amp.",
                ),
                choice(
                    "cabinet",
                    &["auto", "none"],
                    "cabinet",
                    "Speaker cabinet: auto is the model's own; none when something else follows; or a cabinet of the yinse library.",
                ),
            ],
            Some("wah") => {
                vec![choice(
                    "model",
                    &[""],
                    "muser-yinse-wah",
                    "The pedal: its sweep range and peak, from the yinse library. Empty is the built-in 400 Hz - 2.2 kHz.",
                )]
            }
            Some("spring_reverb") => {
                vec![choice(
                    "model",
                    &[""],
                    "muser-yinse-spring",
                    "The tank: how many springs and how long, from the yinse library. Empty is the plain built-in tank.",
                )]
            }
            Some("rotary") => {
                vec![choice(
                    "model",
                    &[""],
                    "muser-yinse-rotary",
                    "The cabinet: crossover, how far horn and drum swing, from the yinse library. Empty is the plain built-in one.",
                )]
            }
            Some("cabinet") => {
                vec![choice("ir", &[""], "cabinet", "A cabinet of the yinse library (an impulse response file is written in the project file).")]
            }
            _ => continue,
        };
        if let Some(list) = spec["choices"].as_array_mut() {
            list.splice(0..0, add);
        }
    }
    specs
}

fn handle(shared: &Arc<Shared>, mut req: tiny_http::Request, port: u16) {
    use tiny_http::Method;
    if !host_allowed(&req, port) {
        respond_json(req, 403, &json!({ "error": "only requests from the local page are accepted" }));
        return;
    }
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("").to_string();
    match (req.method(), path.as_str()) {
        (Method::Get, "/") => {
            let r = tiny_http::Response::from_string(crate::web::themed(PAGE))
                .with_header(header("Content-Type", "text/html; charset=utf-8"))
                .with_header(header("Cache-Control", "no-store"));
            let _ = req.respond(r);
        }
        (Method::Get, "/favicon.ico") => {
            let _ = req.respond(tiny_http::Response::empty(204));
        }
        (Method::Get, "/api/state") => respond_json(req, 200, &shared.state_json()),
        (Method::Get, "/api/status") => respond_json(req, 200, &shared.status()),
        (Method::Get, "/api/pcm") => {
            let q = query(&url);
            let num = |k: &str| q.get(k).and_then(|v| v.parse::<u64>().ok());
            let (Some(v), Some(from), Some(frames)) = (num("v"), num("from"), num("frames")) else {
                return respond_json(req, 400, &json!({ "error": "v / from / frames are required" }));
            };
            match shared.pcm(v, from as usize, frames as usize) {
                Some((bytes, total)) => {
                    let r = tiny_http::Response::from_data(bytes)
                        .with_header(header("Content-Type", "application/octet-stream"))
                        .with_header(header("X-Total-Frames", &total.to_string()))
                        .with_header(header("Cache-Control", "no-store"));
                    let _ = req.respond(r);
                }
                None => respond_json(req, 410, &json!({ "error": "version expired" })),
            }
        }
        (
            Method::Get,
            "/api/export.mid"
            | "/api/export.wav"
            | "/api/export.mp3"
            | "/api/export.daw.zip"
            | "/api/export.data.json"
            | "/api/export.abc"
            | "/api/export.yue2.abc",
        ) => {
            let (result, suffix, mime) = match path.as_str() {
                "/api/export.wav" => (shared.export_wav(), "wav", "audio/wav"),
                "/api/export.mp3" => (shared.export_mp3(), "mp3", "audio/mpeg"),
                "/api/export.daw.zip" => (shared.export_daw(), "daw.zip", "application/zip"),
                "/api/export.data.json" => (shared.export_data(), "data.json", "application/json"),
                "/api/export.mid" => (shared.export_midi(), "mid", "audio/midi"),
                "/api/export.abc" => (shared.export_abc(false), "abc", "text/vnd.abc; charset=utf-8"),
                _ => (shared.export_abc(true), "yue2.abc", "text/vnd.abc; charset=utf-8"),
            };
            match result {
                Ok(bytes) => {
                    let name = format!("{}.{suffix}", shared.export_stem());
                    let r = tiny_http::Response::from_data(bytes)
                        .with_header(header("Content-Type", mime))
                        .with_header(header("Content-Disposition", &attachment(&name)))
                        .with_header(header("Cache-Control", "no-store"));
                    let _ = req.respond(r);
                }
                Err(e) => respond_json(req, 409, &json!({ "error": e })),
            }
        }
        (Method::Post, "/api/mix") => match read_body::<MixBody>(&mut req).and_then(|b| shared.mix(b)) {
            Ok(()) => respond_json(req, 200, &json!({ "ok": true })),
            Err(e) => respond_json(req, 400, &json!({ "error": e })),
        },
        (Method::Post, "/api/save") => match shared.save() {
            Ok(n) => respond_json(req, 200, &json!({ "ok": true, "saved": n })),
            Err(e) => respond_json(req, 400, &json!({ "error": e })),
        },
        (Method::Post, "/api/transport") => match read_body::<Value>(&mut req).and_then(|b| shared.transport(&b)) {
            Ok(()) => respond_json(req, 200, &json!({ "ok": true })),
            Err(e) => respond_json(req, 400, &json!({ "error": e })),
        },
        (Method::Post, "/api/device/record") => match read_body::<Value>(&mut req).and_then(|b| shared.device_record(&b)) {
            Ok(v) => respond_json(req, 200, &v),
            Err(e) => respond_json(req, 400, &json!({ "error": e })),
        },
        (Method::Get, "/api/sound/choices") => respond_json(req, 200, &json!(Shared::sound_choices())),
        (Method::Get, "/api/sound/status") => respond_json(req, 200, &shared.edit_status()),
        (Method::Get, "/api/effect-specs") => respond_json(req, 200, &effect_specs()),
        (Method::Post, "/api/fx/open") => {
            let r = read_body::<Value>(&mut req).and_then(|b| {
                let node = b["node"].as_str().ok_or("node is required")?;
                let index = b["index"].as_u64().ok_or("index is required")? as usize;
                shared.fx_open(node, index)
            });
            match r {
                Ok(()) => respond_json(req, 200, &json!({ "ok": true })),
                Err(e) => respond_json(req, 400, &json!({ "error": e })),
            }
        }
        (Method::Post, "/api/sound/open") => {
            let r = read_body::<Value>(&mut req).and_then(|b| {
                let ti = b["track"].as_u64().ok_or("track is required")? as usize;
                let (spec, label) = (b["spec"].as_str().ok_or("spec is required")?, b["label"].as_str().unwrap_or(""));
                if spec.starts_with("plugin:") {
                    shared.edit_open(ti, spec, label, b["fresh"].as_bool().unwrap_or(false))
                } else {
                    shared.sound_use(ti, spec, label)
                }
            });
            match r {
                Ok(()) => respond_json(req, 200, &json!({ "ok": true })),
                Err(e) => respond_json(req, 400, &json!({ "error": e })),
            }
        }
        (Method::Get, "/api/sound/presets") => {
            let spec = query(&url).get("spec").map(|s| crate::poly::percent_decode(s)).unwrap_or_default();
            match muser_engine::presets::plugin_ref(&spec) {
                // 抽屉里只列能直接用的（我的音色、已采集、能自动转换的预设）；要在插件里载入的去插件自己的浏览器里选。
                Ok(p) => respond_json(
                    req,
                    200,
                    &json!(muser_engine::presets::presets(&p).into_iter().filter(|x| x.load != muser_engine::presets::Load::Manual).collect::<Vec<_>>()),
                ),
                Err(e) => respond_json(req, 400, &json!({ "error": e })),
            }
        }
        (Method::Post, "/api/sound/preset") => {
            let r = read_body::<Value>(&mut req).and_then(|b| {
                let ti = b["track"].as_u64().ok_or("track is required")? as usize;
                shared.preset_use(ti, b["spec"].as_str().ok_or("spec is required")?, b["file"].as_str().ok_or("file is required")?)
            });
            match r {
                Ok(how) => respond_json(req, 200, &json!({ "ok": true, "how": how })),
                Err(e) => respond_json(req, 400, &json!({ "error": e })),
            }
        }
        (Method::Post, "/api/sound/cmd") => {
            let r = read_body::<Value>(&mut req).and_then(|b| shared.edit_cmd(b["cmd"].as_str().unwrap_or(""), b["label"].as_str()));
            match r {
                Ok(()) => respond_json(req, 200, &json!({ "ok": true })),
                Err(e) => respond_json(req, 400, &json!({ "error": e })),
            }
        }
        (Method::Post, "/api/record") => {
            let q = query(&url);
            let track = q.get("track").map(|t| percent_decode(t)).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "vocal".into());
            let start = q.get("start").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
            let mut body = Vec::new();
            let limit = 256u64 << 20;
            if std::io::Read::read_to_end(&mut std::io::Read::take(req.as_reader(), limit + 1), &mut body).is_err() || body.len() as u64 > limit {
                return respond_json(req, 413, &json!({ "error": "recording too large or failed to read" }));
            }
            match shared.record(&track, start, &body) {
                Ok(t) => respond_json(req, 200, &json!({ "ok": true, "take": t })),
                Err(e) => respond_json(req, 400, &json!({ "error": e })),
            }
        }
        (Method::Post, "/api/transpose") => {
            let r = read_body::<Value>(&mut req)
                .and_then(|b| b.get("semitones").and_then(Value::as_i64).ok_or_else(|| "semitones is required".to_string()))
                .and_then(|n| shared.set_transpose(n));
            match r {
                Ok(()) => respond_json(req, 200, &json!({ "ok": true })),
                Err(e) => respond_json(req, 400, &json!({ "error": e })),
            }
        }
        (Method::Post, "/api/clip") => match read_body::<Value>(&mut req).and_then(|b| shared.edit_clip(&b)) {
            Ok(()) => respond_json(req, 200, &json!({ "ok": true })),
            Err(e) => respond_json(req, 400, &json!({ "error": e })),
        },
        (Method::Post, "/api/takes/use" | "/api/takes/delete") => {
            let body = read_body::<Value>(&mut req);
            let file = body.as_ref().ok().and_then(|b| b.get("file")).and_then(Value::as_str).unwrap_or_default().to_string();
            let on = body.as_ref().ok().and_then(|b| b.get("on")).and_then(Value::as_bool).unwrap_or(true);
            let r = if url.starts_with("/api/takes/use") { shared.use_take(&file, on, false) } else { shared.delete_take(&file) };
            match r {
                Ok(()) => respond_json(req, 200, &json!({ "ok": true })),
                Err(e) => respond_json(req, 400, &json!({ "error": e })),
            }
        }
        (Method::Post, "/api/reset") => {
            shared.reset();
            respond_json(req, 200, &json!({ "ok": true }));
        }
        _ => respond_json(req, 404, &json!({ "error": "not found" })),
    }
}

/// URL 查询参数的 %XX 解码（轨名可以是中文）。
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                Ok(v) => {
                    out.push(v);
                    i += 3;
                    continue;
                }
                Err(_) => out.push(b'%'),
            },
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 启动联动服务，阻塞运行直到进程被中断。`open` 时用系统浏览器打开页面。
pub fn serve(path: &str, settings: RenderSettings, port: u16, open: bool, device: bool) -> Result<()> {
    let path = PathBuf::from(path);
    if !path.is_file() {
        bail!("project file not found: {}", path.display());
    }
    let cache = Arc::new(Mutex::new(RenderCache::new()));
    #[cfg(feature = "device")]
    let player = match device {
        true => Some(muser_engine::playback::Player::start(settings, Arc::clone(&cache)).map_err(|e| anyhow!(e))?),
        false => None,
    };
    #[cfg(not(feature = "device"))]
    if device {
        bail!("this muser was built without the device feature, so sound card playback is unavailable");
    }
    let shared = Arc::new(Shared {
        edit: Mutex::new(None),
        cache,
        #[cfg(feature = "device")]
        player,
        path,
        settings,
        state: Mutex::new(State {
            file: None,
            working: None,
            solo: BTreeSet::new(),
            takes: Vec::new(),
            clip_dirty: BTreeSet::new(),
            clip_edits: Vec::new(),
            requested: false,
            rendering: false,
            version: 0,
            current: None,
            previous: None,
            error: None,
            file_mtime: None,
            fetching_at: 0,
            #[cfg(feature = "device")]
            player_shape: None,
            player_pending: None,
        }),
        wake: Condvar::new(),
    });
    // 只绑定本机回环地址。
    let (server, port) = crate::web::bind(port)?;
    let url = format!("http://127.0.0.1:{port}/");
    {
        let s = Arc::clone(&shared);
        std::thread::spawn(move || s.render_loop());
    }
    shared.reload();
    println!("muser view started: {url}  (local only, no auth; Ctrl+C to quit)");
    // 人自己来看的时候，studio 更合适（几个页面在一个窗口里切换）；studio 起的那一个就不用说了
    if open {
        println!("For all the pages in one window (mixing, lyric editor, voicebank recorder, loop editor): muser studio <project> --open");
    }
    #[cfg(feature = "device")]
    if let Some(p) = &shared.player {
        let s = p.status();
        println!("sound card playback: {} ({} Hz). Play and the faders on the page act on the local sound card.", s.device, s.sample_rate);
    }
    println!("Changes to the project file re-render automatically; click Save on the page to write its edits back to the project file.");
    if open {
        crate::web::open_browser(&url);
    }
    {
        let watcher = Arc::clone(&shared);
        std::thread::spawn(move || {
            // 工程用到的歌声音源的版本：录字页面录了新的字、重录了，这里重新渲染（文件本身没变）
            let voicebanks = |st: &State| -> Vec<String> {
                st.working
                    .iter()
                    .flat_map(|p| &p.tracks)
                    .filter_map(|t| {
                        let i = t.instrument.trim();
                        // 训练出来的歌手：重新练过、导出过（模型文件变了）也算
                        i.strip_prefix("ysvocal:")
                            .map(muser_engine::ysvocal::version)
                            .or_else(|| i.strip_prefix("yssinger:").map(muser_engine::yssinger::version))
                    })
                    .collect()
            };
            let mut banks = voicebanks(&watcher.state.lock().unwrap());
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let now = mtime(&watcher.path);
                let changed = now.is_some() && now != watcher.state.lock().unwrap().file_mtime;
                if changed {
                    eprintln!("[view] the project file changed; re-rendering");
                    watcher.reload();
                }
                let mut st = watcher.state.lock().unwrap();
                let now_banks = voicebanks(&st);
                if now_banks != banks {
                    if !changed && !banks.is_empty() {
                        eprintln!("[view] the voicebank or the trained singer changed (new syllables, or a newly trained model); re-rendering");
                        #[cfg(feature = "device")]
                        {
                            st.player_shape = None;
                        }
                        watcher.request_render(&mut st);
                    }
                    banks = now_banks;
                }
            }
        });
    }
    for req in server.incoming_requests() {
        let s = Arc::clone(&shared);
        std::thread::spawn(move || handle(&s, req, port));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> Project {
        Project::from_json(
            r#"{ "tempo": 120, "buses": [{ "name": "v" }, { "name": "w", "output": "v" }],
                 "tracks": [{ "name": "a", "instrument": "synth.poly", "output": "w", "clips": [] },
                            { "name": "b", "instrument": "synth.poly", "clips": [] },
                            { "name": "c", "instrument": "synth.poly", "sends": { "v": -6 }, "clips": [] }] }"#,
        )
        .unwrap()
    }

    #[test]
    fn apply_changes_to_project_and_json() {
        let mut p = project();
        let ch = vec![
            Change { node: "tracks[0]".into(), gain_db: Some(-4.5), muted: None, bypass: None, fx: None },
            Change { node: "buses[0]".into(), gain_db: None, muted: Some(true), bypass: None, fx: None },
        ];
        apply_to_project(&mut p, &ch).unwrap();
        assert_eq!((p.tracks[0].gain_db, p.buses[0].muted), (-4.5, true));
        assert_eq!(diff(&project(), &p), ch);
        let mut v: Value = serde_json::to_value(project()).unwrap();
        apply_to_json(&mut v, &ch, &p).unwrap();
        assert_eq!(v["tracks"][0]["gain_db"], json!(-4.5));
        assert_eq!(v["buses"][0]["muted"], json!(true));
        let bad = vec![Change { node: "tracks[9]".into(), gain_db: Some(0.0), muted: None, bypass: None, fx: None }];
        assert!(apply_to_project(&mut p, &bad).is_err());
        let bad = vec![Change { node: "tracks[0]".into(), gain_db: Some(99.0), muted: None, bypass: None, fx: None }];
        assert!(apply_to_project(&mut p, &bad).unwrap_err().contains("out of range"));
    }

    #[test]
    fn switching_instrument_drops_its_automation() {
        let mut t = json!({ "instrument": "poly.supersaw", "instrument_params": { "cutoff": 900 },
            "automation": [{ "target": "instrument", "param": "cutoff", "shape": "points", "points": [[0, 160], [8, 9000]] },
                           { "target": "gain_db", "shape": "points", "points": [[0, -30], [8, 0]] }] });
        switch_instrument(t.as_object_mut().unwrap(), "plugin:/k.vst3#X");
        assert_eq!(t["instrument"], "plugin:/k.vst3#X");
        assert!(t.get("instrument_params").is_none());
        assert_eq!(t["automation"].as_array().unwrap().len(), 1);
        assert_eq!(t["automation"][0]["target"], "gain_db");
    }

    #[test]
    fn switching_back_returns_the_parameters() {
        let mut t = json!({ "name": "switch-back-test", "instrument": "guitar.nylon", "instrument_params": { "tone": 7500, "decay": 4.5 },
            "automation": [{ "target": "instrument", "param": "tone", "shape": "points", "points": [[0, 160], [8, 9000]] },
                           { "target": "gain_db", "shape": "points", "points": [[0, -30], [8, 0]] }] });
        let t = t.as_object_mut().unwrap();
        switch_instrument(t, "guitar.steel");
        assert!(t.get("instrument_params").is_none());
        assert_eq!(t["automation"].as_array().unwrap().len(), 1);
        // 在新乐器上调了一个参数，再换回去：两边各自的都在
        t.insert("instrument_params".into(), json!({ "tone": 5000 }));
        switch_instrument(t, "guitar.nylon");
        assert_eq!(t["instrument_params"], json!({ "tone": 7500, "decay": 4.5 }));
        assert_eq!(t["automation"].as_array().unwrap().len(), 2);
        switch_instrument(t, "guitar.steel");
        assert_eq!(t["instrument_params"], json!({ "tone": 5000 }));
        assert_eq!(t["automation"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn bypass_changes_round_trip() {
        let file = Project::from_json(
            r#"{ "tempo": 120, "master_effects": [{ "type": "limiter" }],
                 "tracks": [{ "name": "a", "instrument": "synth.poly", "clips": [], "effects": [{ "type": "reverb" }, { "type": "eq", "bypass": true }] }] }"#,
        )
        .unwrap();
        let mut p = file.clone();
        let ch = vec![
            Change { node: "tracks[0]".into(), gain_db: None, muted: None, bypass: Some(vec![true, false]), fx: None },
            Change { node: "master".into(), gain_db: None, muted: None, bypass: Some(vec![true]), fx: None },
        ];
        apply_to_project(&mut p, &ch).unwrap();
        assert!(p.tracks[0].effects[0].bypass && !p.tracks[0].effects[1].bypass && p.master_effects[0].bypass);
        assert_eq!(diff(&file, &p), ch);
        let mut v: Value = serde_json::to_value(&file).unwrap();
        apply_to_json(&mut v, &ch, &p).unwrap();
        assert_eq!(v["tracks"][0]["effects"][0]["bypass"], json!(true));
        assert!(v["tracks"][0]["effects"][1].get("bypass").is_none(), "关掉旁通时删掉字段");
        assert_eq!(v["master_effects"][0]["bypass"], json!(true));
        let wrong = vec![Change { node: "tracks[0]".into(), gain_db: None, muted: None, bypass: Some(vec![true]), fx: None }];
        assert!(apply_to_project(&mut p, &wrong).unwrap_err().contains("2 entries"));
    }

    /// 效果器参数：页面改了的字段写进工作副本与文件（只写这几个字段），越界报错，`diff` 列得出来。
    #[test]
    fn effect_param_changes_round_trip() {
        let text = r#"{ "tempo": 120, "tracks": [{ "name": "g", "instrument": "guitar.steel", "clips": [], "effects": [{ "type": "distortion", "cabinet": "guitar" }] }] }"#;
        let file = Project::from_json(text).unwrap();
        let mut p = file.clone();
        let edit = |k: &str, v: Value| {
            vec![Change {
                node: "tracks[0]".into(),
                gain_db: None,
                muted: None,
                bypass: None,
                fx: Some(BTreeMap::from([(0, serde_json::Map::from_iter([(k.to_string(), v)]))])),
            }]
        };
        apply_to_project(&mut p, &edit("drive_db", json!(30))).unwrap();
        let d = diff(&file, &p);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].fx.as_ref().unwrap()[&0]["drive_db"], json!(30.0));
        let mut v: Value = serde_json::from_str(text).unwrap();
        apply_to_json(&mut v, &d, &p).unwrap();
        assert_eq!(v["tracks"][0]["effects"][0], json!({ "type": "distortion", "cabinet": "guitar", "drive_db": 30.0 }), "只写改了的字段");
        assert!(apply_to_project(&mut p, &edit("drive_db", json!(99))).unwrap_err().contains("out of range"));
        assert!(apply_to_project(&mut p, &edit("type", json!("reverb"))).is_err());
    }

    #[test]
    fn fader_trims_gain_automation() {
        let mut p = Project::from_json(
            r#"{ "tempo": 120, "tracks": [{ "name": "a", "instrument": "synth.poly", "gain_db": -10, "clips": [],
                 "automation": [{ "target": "gain_db", "shape": "points", "points": [[0, -30], [8, -10]] },
                                { "target": "pan", "shape": "lfo", "period_beats": 4, "min": -0.5, "max": 0.5 }] }] }"#,
        )
        .unwrap();
        let file = p.clone();
        let ch = vec![Change { node: "tracks[0]".into(), gain_db: Some(-6.0), muted: None, bypass: None, fx: None }];
        apply_to_project(&mut p, &ch).unwrap();
        let pts = match &p.tracks[0].automation[0].shape {
            muser_core::automation::Shape::Points { points, .. } => points.iter().map(|(_, v)| v.as_f64().unwrap()).collect::<Vec<_>>(),
            _ => unreachable!(),
        };
        assert_eq!(pts, [-26.0, -6.0], "音量自动化整体平移 +4 dB");
        assert_eq!(p.tracks[0].automation[1], file.tracks[0].automation[1], "声像自动化不变");
        let mut v: Value = serde_json::to_value(&file).unwrap();
        apply_to_json(&mut v, &diff(&file, &p), &p).unwrap();
        assert_eq!(v["tracks"][0]["automation"][0]["points"][0][1], json!(-26.0));
        // 引擎确实听得到：渲染能量随推子变化。
        let mut q = file.clone();
        q.tracks[0].clips = serde_json::from_value(json!([{ "start": 0, "length": 8, "notes": [{ "pitch": 60, "start": 0, "length": 8 }] }])).unwrap();
        let mut louder = q.clone();
        apply_to_project(&mut louder, &[Change { node: "tracks[0]".into(), gain_db: Some(0.0), muted: None, bypass: None, fx: None }]).unwrap();
        let e = |p: &Project| {
            muser_engine::render(p, RenderSettings { tail_seconds: 0.1, ..Default::default() })
                .unwrap()
                .channel(0)
                .iter()
                .map(|s| f64::from(*s).powi(2))
                .sum::<f64>()
        };
        assert!(e(&louder) > e(&q) * 5.0);
    }

    #[test]
    fn solo_follows_routing() {
        let p = project();
        let muted = |solo: &[&str]| {
            let q = with_solo(&p, &solo.iter().map(|s| s.to_string()).collect());
            q.tracks.iter().map(|t| t.muted).collect::<Vec<_>>()
        };
        assert_eq!(muted(&[]), [false, false, false]);
        assert_eq!(muted(&["tracks[1]"]), [true, false, true]);
        // 独奏总线 v：a 经 w 进 v，c 发送到 v。
        assert_eq!(muted(&["buses[0]"]), [false, true, false]);
        assert_eq!(muted(&["buses[1]", "tracks[1]"]), [false, false, true]);
    }

    #[test]
    fn pcm_and_peaks() {
        let mut a = AudioBuffer::<f32>::new(2, 3);
        a.channel_mut(0).copy_from_slice(&[1.0, -1.0, 0.5]);
        let mut b = Vec::new();
        pcm16(&a, 3, &mut b);
        assert_eq!(b.len(), 12);
        assert_eq!(i16::from_le_bytes([b[0], b[1]]), 32767);
        assert_eq!(i16::from_le_bytes([b[4], b[5]]), -32767);
        // 分两次加与一次加相同。
        let total = 3 * PEAKS * 4;
        let mut long = AudioBuffer::<f32>::new(2, total);
        for (i, s) in long.channel_mut(0).iter_mut().enumerate() {
            *s = (i as f32 * 0.37).sin();
        }
        let mut once = vec![0.0; PEAKS];
        add_peaks(&mut once, total, &long, 0, total);
        let mut twice = vec![0.0; PEAKS];
        let half = total / 2 + 3;
        let mut tail = AudioBuffer::<f32>::new(2, total - half);
        for c in 0..2 {
            tail.channel_mut(c).copy_from_slice(&long.channel(c)[half..]);
        }
        add_peaks(&mut twice, total, &long, 0, half);
        add_peaks(&mut twice, total, &tail, half, total - half);
        assert_eq!(once, twice);
        let (mut m1, mut m2) = (Vec::new(), Vec::new());
        add_meter(&mut m1, &long, 0, total);
        add_meter(&mut m2, &long, 0, half);
        add_meter(&mut m2, &tail, half, total - half);
        assert_eq!(m1, m2);
        assert_eq!(m1.len(), total.div_ceil(METER_WINDOW));
    }
}

#[cfg(test)]
mod plugin_name_tests {
    use super::plugin_display_name;

    #[test]
    fn window_titles_use_the_plugin_name_on_every_platform() {
        assert_eq!(plugin_display_name("/Library/Audio/Plug-Ins/VST3/Kontakt 8.vst3#abc"), "Kontakt 8");
        assert_eq!(plugin_display_name(r"C:\Program Files\Common Files\VST3\Kontakt 8 Portable\Kontakt 8.vst3"), "Kontakt 8");
        assert_eq!(plugin_display_name(r"C:\Program Files\Common Files\CLAP\Surge XT.clap#org.surge"), "Surge XT");
        assert_eq!(plugin_display_name("/usr/lib/vst3/Vital.vst3/"), "Vital");
    }
}
