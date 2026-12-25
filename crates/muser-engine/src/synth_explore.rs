//! 声音探索器（`muser yinse explore`、编辑页的"探索"）：随机拼出几百件合成器音色，每件弹一个音量一量，挑出彼此最不一样的十几件。
//! 听过、喜欢的几件可以当"爹妈"，在附近再变一代。
//!
//! 只扔掉没声音的和坏掉的：刺耳、不在调上都不算毛病（有的音乐就要这个），写成标签给人看。

use std::path::Path;

use serde_json::{json, Value};

use crate::drift::DRIFTS;
use crate::yinse_synth::{self as ys, JOINS, SCALES, WARPS};
use crate::yssinger::fft;
use crate::RenderSettings;

/// 做什么用的：名字、量的时候弹哪个键、按多久（秒）。
pub const KINDS: &[(&str, u8, f64)] = &[("bass", 33, 0.6), ("pluck", 57, 0.3), ("pad", 57, 1.8), ("lead", 69, 0.9), ("strange", 52, 2.4), ("tune", 57, 2.4)];
const SR: u32 = 48_000;

/// 随机数：同一个种子出来的每次一样。
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5DEE_CE66_D1CE_4E5B)
    }
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, a: f64, b: f64) -> f64 {
        ((a + (b - a) * self.unit()) * 1000.0).round() / 1000.0
    }
    /// 按倍数均匀（频率、时间）。
    fn log(&mut self, a: f64, b: f64) -> f64 {
        let v = a * (b / a).powf(self.unit());
        if v > 100.0 {
            v.round()
        } else {
            (v * 1000.0).round() / 1000.0
        }
    }
    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
    pub fn pick<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        &list[((self.unit() * list.len() as f64) as usize).min(list.len() - 1)]
    }
}

/// 两个振荡器的音程（半音）：整数倍的在调上；最后几个不是，出钟、出金属。
const APART: &[f64] = &[-12.0, 0.0, 0.0, 7.0, 12.0, 12.0, 19.0, 24.0, 28.0, 34.0, 5.0, 6.0, 17.6];

/// 随机拼一件。`tables`：能用的波表（库里的），没有就只用基本波形。
pub fn random(kind: &str, d: &mut Dice, tables: &[String]) -> Value {
    let table = |d: &mut Dice| -> Value {
        if !tables.is_empty() && d.chance(0.35) {
            json!(d.pick(tables))
        } else {
            json!(d.pick(&["sine", "sine", "triangle", "saw", "saw", "square"]))
        }
    };
    let count = if d.chance(0.35) { 3 } else { 2 };
    let short = matches!(kind, "bass" | "pluck" | "tune");
    let mut mods: Vec<Value> = Vec::new();
    let mut link = |source: &str, target: String, amount: f64| mods.push(json!({ "source": source, "target": target, "amount": amount }));
    let (mut named, mut osc) = (serde_json::Map::new(), Vec::new());
    for i in 0..count {
        let key = format!("t{}", i + 1);
        named.insert(key.clone(), table(d));
        let apart = if i == 0 { 0.0 } else { *d.pick(if matches!(kind, "strange" | "pluck") { APART } else { &APART[..if kind == "tune" { 9 } else { 11 }] }) };
        let mut o = json!({ "table": key, "level": if i == 0 { 0.8 } else if d.chance(0.6) { 0.0 } else { d.range(0.15, 0.5) }, "position": d.range(0.0, 1.0),
            "semi": apart, "fine": if i == 0 { 0.0 } else { d.range(-6.0, 6.0) }, "random_phase": if short { 0.0 } else { 1.0 } });
        if named[&format!("t{}", i + 1)].as_str().is_some_and(|t| t.starts_with("yinse:")) {
            link(if short { "env2" } else { "lfo1" }, format!("osc{}.position", i + 1), d.range(-0.7, 0.7));
        }
        // 听得见的那个多半是合并出来的；材料之间也能再互相作用
        let n = i + 1;
        if d.chance(if i == 0 { 0.75 } else { 0.25 }) {
            o["join"] = json!({ "mode": d.pick(&JOINS[1..]), "amount": d.range(0.1, 0.8) });
            link(if short || d.chance(0.4) { "env2" } else { "lfo1" }, format!("osc{n}.join"), d.range(-0.6, 0.7));
        }
        // 叠几张波表，在层间飘
        if d.chance(if i == 0 { 0.45 } else { 0.1 }) {
            let layers: Vec<Value> = (0..1 + (d.unit() * 5.0) as usize).map(|_| table(d)).collect();
            let rate = if short { d.log(1.0, 12.0) } else { d.log(0.08, 6.0) };
            o["drift"] = json!({ "tables": layers, "mode": d.pick(&DRIFTS[1..]), "rate": rate, "depth": d.range(0.5, 1.0), "spread": d.range(0.0, 1.0) });
            link(if short { "env2" } else { "velocity" }, format!("osc{n}.layer"), d.range(-0.5, 0.5));
        }
        if d.chance(0.35) {
            o["fm"] = json!(d.range(0.02, 0.4));
            link(if short { "env2" } else { "lfo2" }, format!("osc{n}.fm"), d.range(0.0, 0.4));
        }
        if d.chance(0.2) {
            o["ring"] = json!(d.range(0.3, 1.0));
        }
        if d.chance(0.2) {
            o["warp"] = json!({ "mode": d.pick(&WARPS[1..]), "amount": d.range(0.1, 0.9) });
            link("env2", format!("osc{n}.warp"), d.range(-0.5, 0.5));
        }
        if i > 0 && d.chance(0.12) {
            o["sync"] = json!(true);
        }
        // 两个互相推着走，或者自己推自己
        if d.chance(0.2) {
            o["by"] = json!((d.unit() * f64::from(count)) as usize + 1);
        }
        if i == 0 && !short && d.chance(0.5) {
            o["unison"] = json!({ "voices": 3, "detune": d.range(0.03, 0.25), "spread": 0.8 });
        }
        osc.push(o);
    }
    let sweep = if short { d.range(0.0, 4.0) } else { d.range(-1.5, 2.0) };
    link("env2", "filter.cutoff".into(), sweep);
    link("velocity", "filter.cutoff".into(), 0.8);
    let (amp, cutoff) = match kind {
        "bass" => (json!({ "attack": 0.003, "decay": d.log(0.15, 0.8), "sustain": d.range(0.4, 0.9), "release": 0.08 }), d.log(150.0, 2500.0)),
        "pluck" => (json!({ "attack": 0.002, "decay": d.log(0.15, 1.2), "sustain": 0.0, "release": d.log(0.15, 0.8) }), d.log(400.0, 5000.0)),
        "pad" => (json!({ "attack": d.log(0.05, 0.8), "decay": 1.0, "sustain": 0.9, "release": d.log(0.4, 1.5) }), d.log(500.0, 6000.0)),
        "lead" => (json!({ "attack": d.log(0.003, 0.06), "decay": 0.3, "sustain": 0.85, "release": 0.15 }), d.log(1000.0, 8000.0)),
        _ => {
            (json!({ "attack": d.log(0.002, 0.6), "decay": d.log(0.3, 3.0), "sustain": d.range(0.2, 1.0), "release": d.log(0.2, 2.0) }), d.log(300.0, 10_000.0))
        }
    };
    let steps = |d: &mut Dice| -> Value { (0..8).map(|k| json!([f64::from(k) / 8.0, d.range(0.0, 1.0)])).chain([json!([1.0, 0.0])]).collect() };
    let lfo = |d: &mut Dice, slow: f64, fast: f64| {
        let shape = if d.chance(0.25) { steps(d) } else { json!(d.pick(&["sine", "triangle", "saw_down", "square", "wander", "step", "chaos"])) };
        json!({ "shape": shape, "rate": d.log(slow, fast) })
    };
    let lfos = if kind == "pad" { [lfo(d, 0.08, 1.5), lfo(d, 0.05, 0.6)] } else { [lfo(d, 0.3, 9.0), lfo(d, 0.1, 6.0)] };
    if kind == "strange" {
        // 怪声：音高也在动，LFO 还会快到变成音色
        link("lfo2", format!("osc{}.pitch", count), d.range(-12.0, 12.0));
        // 一半的时候落在音阶上：乱跳变成句子
        if d.chance(0.5) {
            osc[count as usize - 1]["snap"] = json!({ "notes": d.pick(SCALES).1 });
        }
        if d.chance(0.4) {
            link("env2", "pitch".into(), d.range(-12.0, 12.0));
        }
    }
    let mut doc = json!({ "format": ys::FORMAT, "version": ys::VERSION, "tables": named, "osc": osc,
        "filter": { "model": if d.chance(0.12) { *d.pick(&["bp12", "hp12", "notch"]) } else { *d.pick(&["lp12", "lp24"]) }, "cutoff": cutoff, "resonance": d.range(0.0, 0.7), "keytrack": 0.5,
            "drive_db": if d.chance(0.3) { d.range(2.0, 15.0) } else { 0.0 } },
        "env": { "amp": amp, "env2": { "attack": if short { 0.001 } else { d.log(0.01, 1.5) }, "decay": if short { d.log(0.04, 0.5) } else { d.log(0.3, 2.5) }, "sustain": if short { 0.0 } else { d.range(0.0, 0.8) }, "release": 0.3 } },
        "lfo": lfos, "mod": mods, "voice": if matches!(kind, "bass" | "lead") { json!({ "mono": true, "legato": kind == "lead", "glide": if kind == "lead" { 0.03 } else { 0.0 } }) } else { json!({ "polyphony": 8 }) } });
    if kind == "tune" {
        plays_itself(&mut doc, d);
    }
    garnish(kind, &mut doc, d);
    answers_the_hand(kind, &mut doc, d);
    doc
}

fn add(v: &mut Value, list: &str, x: Value) -> usize {
    if !v[list].is_array() {
        v[list] = json!([]);
    }
    let l = v[list].as_array_mut().expect("just made");
    l.push(x);
    l.len()
}

/// 按住一个键它自己弹：每一步随机换一个音（落在音阶上），重新敲一下；第一步先响按的那个音。
fn plays_itself(v: &mut Value, d: &mut Dice) {
    let beats = *d.pick(&[0.5, 0.5, 0.5, 1.0, 0.75]);
    let ring = d.range(0.2, 0.9);
    v["lfo"] = json!([
        { "shape": "step", "beats": beats },
        { "shape": [[0, 0], [0.02, 1], [ring * 0.6, 0.4], [ring, 0.05], [1, 0]], "beats": beats, "bipolar": false },
        { "shape": [[0, 0], [0.249, 0], [0.25, 1], [1, 1]], "beats": beats * 4.0, "once": true, "bipolar": false }
    ]);
    // 本来跟着起音走的，改成跟着每一步走
    for m in v["mod"].as_array_mut().into_iter().flatten().filter(|m| m["source"] == "env2") {
        m["source"] = json!("lfo2");
    }
    v["env"]["amp"] = json!({ "attack": 0.003, "decay": 0.3, "sustain": 1.0, "release": d.log(0.15, 0.8) });
    let (scale, reach) = (d.pick(&SCALES[..7]).1, d.range(7.0, 16.0));
    for n in 0..v["osc"].as_array().map_or(0, Vec::len) {
        let o = &mut v["osc"][n];
        // 几个振荡器一起走，各自落到音阶上：材料和它的比例会跟着音变，有的音像钟，有的干净
        let level = std::mem::replace(&mut o["level"], json!(0.0));
        o["snap"] = json!({ "notes": scale });
        add(v, "mod", json!({ "source": "lfo1", "target": format!("osc{}.pitch", n + 1), "amount": reach, "via": "lfo3" }));
        add(v, "mod", json!({ "source": "lfo2", "target": format!("osc{}.level", n + 1), "amount": level }));
    }
}

/// 添一点会动的：现成的动法、左右错开、多几条 LFO（多半是不重复的）、材料一样一样地进来（每样一条包络）。
fn garnish(kind: &str, v: &mut Value, d: &mut Dice) {
    if kind != "bass" {
        if d.chance(0.35) {
            let _ = crate::moves::add(v, d.pick(&["swirl", "swirl", "hollow", "sway", "breathe"]));
        }
        if d.chance(0.3) {
            v["osc"][0]["stereo"] = json!(d.range(0.05, 0.25));
        }
    }
    for _ in 0..2 {
        if !d.chance(0.45) || v["lfo"].as_array().map_or(0, Vec::len) >= ys::MAX_LFO {
            continue;
        }
        let mut to = vec![("osc1.position", 0.5), ("filter.cutoff", 1.5), ("osc1.pitch", 0.12)];
        if kind != "bass" {
            to.push(("osc1.pan", 0.7));
        }
        if v["osc"][0]["join"].is_object() {
            to.push(("osc1.join", 0.5));
        }
        if v["osc"][0]["drift"].is_object() {
            to.push(("osc1.layer", 0.5));
        }
        let (target, most) = *d.pick(&to);
        let n = add(v, "lfo", json!({ "shape": d.pick(&["wander", "wander", "step", "chaos", "triangle"]), "rate": d.log(0.15, 6.0) }));
        add(v, "mod", json!({ "source": format!("lfo{n}"), "target": target, "amount": (d.range(0.3, 1.0) * most * 1000.0).round() / 1000.0 }));
    }
    if matches!(kind, "pad" | "strange") && d.chance(0.35) {
        let mut attack = d.log(0.2, 0.8);
        for n in 1..v["osc"].as_array().map_or(0, Vec::len).min(4) {
            let env = format!("env{}", n + 2);
            v["env"][&env] = json!({ "attack": (attack * 1000.0).round() / 1000.0, "decay": 1.0, "sustain": 1.0, "release": 0.6 });
            v["osc"][n]["level"] = json!(0.0);
            add(v, "mod", json!({ "source": env, "target": format!("osc{}.level", n + 1), "amount": d.range(0.25, 0.6), "curve": 0.5 }));
            attack *= d.range(1.5, 2.5);
        }
    }
}

/// 手上的：按下去更亮、开始抖；弯音轮和调制轮推音色。没人碰的时候一点不变，所以量的、试听的都听不出来。
fn answers_the_hand(kind: &str, v: &mut Value, d: &mut Dice) {
    let colour = if v["osc"][0]["drift"].is_object() {
        "osc1.layer"
    } else if v["osc"][0]["join"].is_object() {
        "osc1.join"
    } else {
        "osc1.position"
    };
    // 已经接了的不动；滤波器没开的，推截止没有用，推音色
    let has = |v: &Value, s: &str| v["mod"].as_array().into_iter().flatten().any(|m| m["source"] == s || m["via"] == s);
    let filtered = v["filter"]["model"].as_str().is_some_and(|m| m != "off");
    if !has(v, "pressure") {
        let (to, most) = if filtered { ("filter.cutoff", d.range(0.8, 2.5)) } else { (colour, 0.5) };
        add(v, "mod", json!({ "source": "pressure", "target": to, "amount": most }));
        if kind != "tune" && v["lfo"].as_array().map_or(0, Vec::len) < ys::MAX_LFO {
            let n = add(v, "lfo", json!({ "shape": "sine", "rate": d.range(4.8, 6.2) }));
            add(v, "mod", json!({ "source": format!("lfo{n}"), "target": "pitch", "amount": 0.35, "via": "pressure" }));
        }
    }
    if !has(v, "wheel") {
        add(v, "mod", json!({ "source": "wheel", "target": colour, "amount": if d.chance(0.5) { d.range(0.3, 0.7) } else { d.range(-0.7, -0.3) } }));
    }
    if has(v, "bend") {
        return;
    }
    // 主音、低音、拨弦的弯音轮还是弯音高；长的声音一半弯的是音色
    if matches!(kind, "pad" | "strange" | "tune") && d.chance(0.5) {
        v["pitch_bend"] = json!(0.0);
        add(v, "mod", json!({ "source": "bend", "target": colour, "amount": 0.5 }));
        add(v, "mod", json!({ "source": "bend", "target": "filter.cutoff", "amount": 1.5 }));
    } else {
        add(v, "mod", json!({ "source": "bend", "target": "filter.cutoff", "amount": 0.5 }));
    }
}

/// 几件（两到四件）放到四角，一个点在中间走：合成一件新的。每件已经调到差不多一样响（`level_db`）。
/// `kind`：短的声音等不到点转过来，用"一拍跳一个角"。
pub fn corners(docs: &[Value], kind: &str) -> Result<Value, String> {
    if !(2..=4).contains(&docs.len()) {
        return Err("two, three or four sounds go into the corners".into());
    }
    let layers: Vec<Value> = docs
        .iter()
        .map(|doc| {
            let mut l = doc.clone();
            let o = l.as_object_mut().ok_or("not an instrument")?;
            let level = o.remove("level_db").and_then(|v| v.as_f64()).unwrap_or(0.0);
            for k in ["format", "name", "zh", "description", "kind", "range", "source", "license", "arp"] {
                o.remove(k);
            }
            o.insert("gain_db".into(), json!(level));
            Ok(l)
        })
        .collect::<Result<_, String>>()?;
    let short = matches!(kind, "bass" | "pluck");
    Ok(json!({ "format": ys::FORMAT, "version": ys::VERSION, "kind": if kind == "strange" { "fx" } else if kind == "tune" { "pluck" } else { kind },
        "description": format!("In the corners: {}", docs.iter().map(recipe).collect::<Vec<_>>().join(" / ")), "layers": layers,
        "vector": { "path": if short { "step" } else { "circle" }, "beats": if short { docs.len() } else { 8 }, "x": 0.5, "y": 0.5, "depth": 1.0 } }))
}

/// 能动的数：在哪（`*` 是列表里的每一个）、最小、最大、是不是按倍数。
const GENES: &[(&str, f64, f64, bool)] = &[
    ("osc/*/position", 0.0, 1.0, false),
    ("osc/*/fine", -25.0, 25.0, false),
    ("osc/*/fm", 0.0, 1.0, false),
    ("osc/*/ring", 0.0, 1.0, false),
    ("osc/*/join/amount", 0.0, 1.0, false),
    ("osc/*/warp/amount", 0.0, 1.0, false),
    ("osc/*/drift/layer", 0.0, 1.0, false),
    ("osc/*/drift/depth", 0.0, 1.0, false),
    ("osc/*/drift/spread", 0.0, 1.0, false),
    ("osc/*/drift/rate", 0.05, 14.0, true),
    ("osc/*/unison/detune", 0.0, 0.5, false),
    ("osc/*/blend/mix", 0.0, 1.0, false),
    ("filter/cutoff", 80.0, 14_000.0, true),
    ("filter/resonance", 0.0, 0.9, false),
    ("filter/drive_db", 0.0, 24.0, false),
    ("env/amp/attack", 0.001, 2.0, true),
    ("env/amp/decay", 0.05, 4.0, true),
    ("env/amp/release", 0.03, 3.0, true),
    ("env/env2/attack", 0.001, 2.0, true),
    ("env/env2/decay", 0.02, 4.0, true),
    ("env/env2/sustain", 0.0, 1.0, false),
    ("env/env3/attack", 0.001, 6.0, true),
    ("env/env4/attack", 0.001, 6.0, true),
    ("env/env5/attack", 0.001, 6.0, true),
    ("osc/*/stereo", -0.25, 0.25, false),
    ("lfo/*/rate", 0.03, 14.0, true),
    ("mod/*/amount", -12.0, 12.0, false),
];

fn each(v: &mut Value, path: &str, f: &mut impl FnMut(&mut Value)) {
    let Some((head, rest)) = path.split_once('/') else {
        if let Some(x) = v.get_mut(path).filter(|x| x.is_number()) {
            f(x);
        }
        return;
    };
    if head == "*" {
        v.as_array_mut().into_iter().flatten().for_each(|x| each(x, rest, f));
    } else if let Some(x) = v.get_mut(head) {
        each(x, rest, f);
    }
}

/// 在一件的附近变一件：每个数三成的机会挪一挪，偶尔换一种算法、换一个音程。`other`：另一个爹妈——一部分数往它那边靠。
pub fn child(parent: &Value, other: Option<&Value>, d: &mut Dice) -> Value {
    let mut c = parent.clone();
    if let Some(o) = other {
        for part in ["filter", "env", "lfo"] {
            // 调制按名字指着包络和 LFO：两边有的一样多才能整个换
            let names = |v: &Value| v[part].as_object().map(|x| x.keys().cloned().collect::<Vec<_>>());
            if d.chance(0.4) && names(o) == names(&c) && o[part].as_array().map(Vec::len) == c[part].as_array().map(Vec::len) {
                c[part] = o[part].clone();
            }
        }
        if let Some(j) = o["osc"][0].get("join").filter(|_| d.chance(0.5)) {
            c["osc"][0]["join"] = j.clone();
        }
        if let Some(j) = o["osc"][0].get("drift").filter(|_| d.chance(0.5)) {
            c["osc"][0]["drift"] = j.clone();
        }
    }
    for (path, lo, hi, log) in GENES {
        each(&mut c, path, &mut |x| {
            if !d.chance(0.3) {
                return;
            }
            let v = x.as_f64().unwrap_or(*lo);
            let step = (d.unit() + d.unit() - 1.0) * 0.5;
            let new = if *log {
                v.max(*lo) * (hi / lo).powf(step * 0.6)
            } else if path.starts_with("mod") {
                // 调制的单位各不相同：照它自己的大小变
                v * (1.0 + 1.6 * step)
            } else {
                v + (hi - lo) * step
            };
            // 原来就在范围外的（自己手写的）不拉回来
            *x = json!((new.clamp(lo.min(v), hi.max(v)) * 1000.0).round() / 1000.0);
        });
    }
    for (i, o) in c["osc"].as_array_mut().into_iter().flatten().enumerate() {
        if d.chance(if i == 0 { 0.2 } else { 0.08 }) {
            let amount = o["join"]["amount"].as_f64().filter(|a| *a > 0.05).unwrap_or(d.range(0.1, 0.7));
            o["join"] = json!({ "mode": d.pick(&JOINS[1..]), "amount": amount });
        }
        if o["drift"].is_object() && d.chance(0.2) {
            o["drift"]["mode"] = json!(d.pick(&DRIFTS[1..]));
        }
        if i > 0 && d.chance(0.15) {
            o["semi"] = json!(d.pick(APART));
        }
    }
    // 换音阶：几个振荡器一起换
    if d.chance(0.2) {
        let scale = d.pick(&SCALES[..7]).1;
        c["osc"].as_array_mut().into_iter().flatten().filter(|o| o["snap"].is_object()).for_each(|o| o["snap"]["notes"] = json!(scale));
    }
    // 库里来的爹妈多半没接手上的东西：补上，弯音轮照旧弯音高
    answers_the_hand("lead", &mut c, d);
    c
}

/// 量出来的样子。
#[derive(Clone)]
pub struct Look {
    /// 三段时间里各频带的分贝，加上动得多厉害：比两件像不像用。
    shape: Vec<f64>,
    motion: f64,
    /// 波形隔一个周期和自己有多像（1 = 完全在调上）。
    pub tuned: f64,
    pub brightness_hz: f64,
    /// 5 kHz 以上占多少。
    pub high: f64,
    /// 两边是中间的几成（0 = 单声道）。
    pub side: f64,
    /// 多少秒起来，放手的时候比最响的低几分贝。
    pub attack: f64,
    pub end_db: f64,
    rms_db: f64,
    peak_db: f64,
}

/// 可以点名要的样子（`--want`）。
pub const WANTS: &[&str] = &[
    "in tune",
    "bell-like",
    "unpitched",
    "harsh",
    "bright",
    "warm",
    "dark",
    "restless",
    "moving",
    "steady",
    "wide",
    "narrow",
    "soft",
    "punchy",
    "plucked",
    "held",
];

impl Look {
    /// 离这几个词还差多少（0 = 都做到了，1 左右 = 有一样差得远）。
    pub fn misses(&self, wants: &[String]) -> f64 {
        let octaves = |a: f64, b: f64| (a.max(1.0) / b.max(1.0)).log2();
        wants
            .iter()
            .map(|w| match w.as_str() {
                "in tune" => (0.8 - self.tuned) / 0.4,
                "bell-like" => ((0.4 - self.tuned) / 0.4).max((self.tuned - 0.8) / 0.2),
                "unpitched" => (self.tuned - 0.4) / 0.4,
                "harsh" => (0.08 - self.high) / 0.08,
                "bright" => octaves(1200.0, self.brightness_hz),
                "warm" => octaves(self.brightness_hz, 1200.0).max(octaves(350.0, self.brightness_hz)).max((self.high - 0.08) / 0.08),
                "dark" => octaves(self.brightness_hz, 350.0).max((self.high - 0.08) / 0.08),
                "restless" => (3.0 - self.motion) / 3.0,
                "moving" => (1.2 - self.motion) / 1.2,
                "steady" => (self.motion - 1.2) / 1.2,
                "wide" => (0.3 - self.side) / 0.3,
                "narrow" => (self.side - 0.05) / 0.3,
                "soft" => (0.12 - self.attack) / 0.12,
                "punchy" => (self.attack - 0.03) / 0.1,
                "plucked" => (self.end_db + 15.0) / 15.0,
                "held" => (-6.0 - self.end_db) / 10.0,
                _ => 0.0,
            })
            .map(|m| m.clamp(0.0, 3.0))
            .sum()
    }
    /// 给人看的几个词。
    pub fn tags(&self) -> Vec<&'static str> {
        let pitch = if self.tuned > 0.8 {
            "in tune"
        } else if self.tuned > 0.4 {
            "bell-like"
        } else {
            "unpitched"
        };
        let colour = if self.high > 0.08 {
            "harsh"
        } else if self.brightness_hz > 1200.0 {
            "bright"
        } else if self.brightness_hz < 350.0 {
            "dark"
        } else {
            "warm"
        };
        let mut out = vec![
            pitch,
            colour,
            if self.motion > 3.0 {
                "restless"
            } else if self.motion > 1.2 {
                "moving"
            } else {
                "steady"
            },
        ];
        if self.side > 0.3 {
            out.push("wide");
        }
        out
    }
    /// 差多远（每个频带平均几分贝）。
    pub fn far(&self, o: &Self) -> f64 {
        self.shape.iter().zip(&o.shape).map(|(a, b)| (a - b).abs()).sum::<f64>() / self.shape.len().min(o.shape.len()) as f64
    }
    /// 差不多一样响要调多少分贝（一个音 -20 dB，峰值不过 -6）。
    pub fn level_db(&self) -> f64 {
        ((-20.0 - self.rms_db).min(-6.0 - self.peak_db).clamp(-24.0, 18.0) * 10.0).round() / 10.0
    }
}

fn render(file: &Path, notes: Value, beats: f64, tail: f64) -> Result<crate::AudioBuffer<f32>, String> {
    // 读不进去的，渲染时会悄悄换成一件内置的来弹：那样量到的就不是它了
    let path = file.display().to_string();
    if !ys::is_synth(&path) {
        return Err(format!("'{path}' does not start with \"format\": \"{}\"", ys::FORMAT));
    }
    ys::load(&path)?;
    let song = json!({ "name": "explore", "tempo": 120, "tracks": [{ "name": "a", "instrument": format!("yinse:{}", file.display()), "clips": [{ "start": 0, "length": beats, "notes": notes }] }] });
    let project: muser_core::Project = serde_json::from_value(song).map_err(|e| e.to_string())?;
    crate::render(&project, RenderSettings { sample_rate: SR, tail_seconds: tail, ..RenderSettings::default() }).map_err(|e| format!("{e}"))
}

/// 弹一个音量一量。没声音、坏掉的是 None。
pub fn look(file: &Path, kind: &str) -> Option<Look> {
    let (_, key, hold) = *KINDS.iter().find(|k| k.0 == kind)?;
    look_at(file, f64::from(key), hold)
}

/// 同上，弹哪个音、按多久自己定（比着一段录音找的时候，和录音一样高、一样长）。
pub fn look_at(file: &Path, key: f64, hold: f64) -> Option<Look> {
    let y = render(file, json!([{ "pitch": key.round() as u8, "start": 0, "length": hold * 2.0, "velocity": 0.8 }]), hold * 2.0, 0.4).ok()?;
    let mix = |sign: f32| -> Vec<f64> { y.channel(0).iter().zip(y.channel(1)).map(|(a, b)| f64::from(a + sign * b) * 0.5).collect() };
    let energy = |x: &[f64]| x.iter().map(|v| v * v).sum::<f64>();
    let (mid, side) = (mix(1.0), mix(-1.0));
    let mut l = measure(&mid, key, hold)?;
    l.side = (energy(&side) / energy(&mid).max(1e-12)).sqrt();
    l.shape.extend([20.0 * l.side.min(1.0); 6]);
    Some(l)
}

/// 量一段声音（48 kHz、单声道）的前 `hold` 秒。
fn measure(y: &[f64], key: f64, hold: f64) -> Option<Look> {
    let peak = y.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if !y.iter().all(|v| v.is_finite()) || !(1e-3..50.0).contains(&peak) {
        return None;
    }
    let held = &y[..((hold * f64::from(SR)) as usize).min(y.len())];
    let rms = (held.iter().map(|v| v * v).sum::<f64>() / held.len() as f64).sqrt();
    // 音量怎么起来、怎么下去（每 10 毫秒一格）
    let steps: Vec<f64> = held.chunks(SR as usize / 100).map(|c| 10.0 * (c.iter().map(|v| v * v).sum::<f64>() / c.len() as f64 + 1e-10).log10()).collect();
    let top = steps.iter().copied().fold(-100.0, f64::max);
    let attack = steps.iter().position(|v| *v > top - 6.0).unwrap_or(0) as f64 * 0.01;
    let tail = &steps[steps.len() - (steps.len() / 8).max(1)..];
    let end_db = tail.iter().sum::<f64>() / tail.len() as f64 - top;
    const N: usize = 4096;
    let edges: Vec<f64> = (0..=24).map(|k| 60.0 * 2f64.powf(f64::from(k) / 3.0)).collect();
    let mut rows: Vec<Vec<f64>> = Vec::new();
    let (mut all, mut high, mut centre) = (0.0, 0.0, 0.0);
    for from in (0..held.len().saturating_sub(N)).step_by(N / 2) {
        let mut re: Vec<f64> = (0..N).map(|i| held[from + i] * (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N as f64).cos())).collect();
        let mut im = vec![0.0; N];
        fft(&mut re, &mut im, false);
        let mut row = vec![0.0; 24];
        for k in 2..N / 2 {
            let (e, hz) = (re[k] * re[k] + im[k] * im[k], k as f64 * f64::from(SR) / N as f64);
            all += e;
            centre += e * hz;
            high += if hz > 5000.0 { e } else { 0.0 };
            if let Some(b) = edges.windows(2).position(|w| (w[0]..w[1]).contains(&hz)) {
                row[b] += e;
            }
        }
        rows.push(row);
    }
    let loudest = rows.iter().map(|r| r.iter().sum::<f64>()).fold(0.0, f64::max);
    let rows: Vec<Vec<f64>> = rows
        .into_iter()
        .filter_map(|r| {
            let sum = r.iter().sum::<f64>();
            (sum > 1e-3 * loudest).then(|| r.iter().map(|e| 10.0 * (e / sum + 1e-4).log10()).collect())
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let motion = rows.windows(2).map(|w| w[0].iter().zip(&w[1]).map(|(a, b)| (a - b).abs()).sum::<f64>() / 24.0).sum::<f64>() / (rows.len().max(2) - 1) as f64;
    let mut shape: Vec<f64> = (0..3).flat_map(|t| rows[(t * (rows.len() - 1)) / 2].clone()).collect();
    shape.extend([motion * 6.0; 8]);
    shape.extend((0..8).map(|k| (steps[k * (steps.len() - 1) / 7] - top).max(-40.0) * 0.5));
    // 隔一个周期像不像自己（容得下一点点跑）
    let (a, n) = ((0.08 * f64::from(SR)) as usize, 6000);
    let period = f64::from(SR) / (440.0 * 2f64.powf((key - 69.0) / 12.0));
    let tuned = ((period * 0.994) as usize..=(period * 1.006) as usize + 1)
        .filter(|l| a + n + l < held.len())
        .map(|l| {
            let (x, z) = (&held[a..a + n], &held[a + l..a + l + n]);
            let dot = |p: &[f64], q: &[f64]| p.iter().zip(q).map(|(a, b)| a * b).sum::<f64>();
            dot(x, z) / (dot(x, x) * dot(z, z) + 1e-18).sqrt()
        })
        .fold(0.0, f64::max);
    Some(Look {
        shape,
        motion,
        tuned,
        brightness_hz: centre / all.max(1e-12),
        high: high / all.max(1e-12),
        side: 0.0,
        attack,
        end_db,
        rms_db: 20.0 * rms.max(1e-6).log10(),
        peak_db: 20.0 * peak.log10(),
    })
}

/// 一段录音量出来的样子，和它的音高（MIDI，量不出就是 57）、多长（秒，最多 3）：照着它找声音用。
pub fn target(wav: &Path) -> Result<(Look, f64, f64), String> {
    let (x, sr) = crate::voice_record::read(wav)?;
    let top = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let from = x.iter().position(|v| v.abs() > 0.02 * top).unwrap_or(0);
    let mut buf = crate::AudioBuffer::<f32>::new(1, x.len() - from);
    buf.channel_mut(0).copy_from_slice(&x[from..]);
    let y: Vec<f64> = manguebyte::dsp::resample(&buf, f64::from(sr), f64::from(SR)).channel(0).iter().map(|v| f64::from(*v)).collect();
    let hold = (y.len() as f64 / f64::from(SR)).min(3.0);
    if hold < 0.25 {
        return Err(format!("{}: needs a quarter of a second of sound or more", wav.display()));
    }
    let key = crate::wavetable_make::from_recording(wav, 1, None).map_or(57.0, |(_, i)| (69.0 + 12.0 * (i.pitch_hz / 440.0).log2()).round().clamp(12.0, 108.0));
    // 读进来是单声道的：宽窄不比（`far` 只比两边都有的那几项）
    let l = measure(&y, key, hold).ok_or_else(|| format!("{}: silent", wav.display()))?;
    Ok((l, key, hold))
}

/// 从量过的里面挑 `count` 件彼此最不一样的（返回第几件）。没有音高的最多占三分之一（"怪声"不限，"自己弹的"六分之一：是旋律）。
pub fn choose(looks: &[Option<Look>], known: &[Look], count: usize, kind: &str) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    let mut nearest: Vec<f64> = looks.iter().map(|l| l.as_ref().map_or(-1.0, |l| known.iter().map(|k| l.far(k)).fold(12.0, f64::min))).collect();
    while out.len() < count {
        let wild = out.iter().filter(|i| looks[**i].as_ref().is_some_and(|l| l.tuned <= 0.4)).count();
        let full = kind != "strange" && wild >= if kind == "tune" { count / 6 } else { count.div_ceil(3) };
        let best = (0..looks.len())
            .filter(|i| nearest[*i] >= 0.0 && !out.contains(i) && !(full && looks[*i].as_ref().is_some_and(|l| l.tuned <= 0.4)))
            .max_by(|a, b| nearest[*a].total_cmp(&nearest[*b]));
        let Some(best) = best else { break };
        out.push(best);
        if let Some(b) = &looks[best] {
            for (n, l) in nearest.iter_mut().zip(looks) {
                if let Some(l) = l {
                    *n = n.min(l.far(b));
                }
            }
        }
    }
    out
}

/// 两件弹同一小段，调到一样响（响的那个往下调）：听的是音色，不是谁更大声。返回两段声音和它们本来的响度（LUFS）。
pub fn side_by_side(files: [&Path; 2], kind: &str) -> Result<([crate::AudioBuffer<f32>; 2], [f64; 2]), String> {
    // 音色的用途 → 弹哪一段
    let kind = match kind {
        "keys" | "bell" => "pluck",
        "fx" => "strange",
        k => k,
    };
    let mut takes = [played(files[0], kind)?, played(files[1], kind)?];
    let loud = [0, 1].map(|i| crate::audition::analyze(&takes[i], f64::from(SR), (0, takes[i].num_frames())).lufs);
    if let Some(i) = loud.iter().position(|l| !l.is_finite() || *l < -70.0) {
        return Err(format!("{} makes no sound in this phrase", files[i].display()));
    }
    let level = loud[0].min(loud[1]);
    let mut gains = loud.map(|l| 10f64.powf((level - l) / 20.0) as f32);
    let peak = |y: &crate::AudioBuffer<f32>| (0..2).flat_map(|c| y.channel(c)).fold(1e-6f32, |m, v| m.max(v.abs()));
    let top = (peak(&takes[0]) * gains[0]).max(peak(&takes[1]) * gains[1]);
    if top > 0.89 {
        gains = gains.map(|g| g * 0.89 / top);
    }
    for (y, g) in takes.iter_mut().zip(gains) {
        (0..2).for_each(|c| y.channel_mut(c).iter_mut().for_each(|v| *v *= g));
    }
    Ok((takes, loud))
}

/// 这件弹一小段，给人听（立体声，120 拍）。
pub fn phrase(file: &Path, kind: &str) -> Result<crate::AudioBuffer<f32>, String> {
    let mut y = played(file, kind)?;
    let peak = (0..2).flat_map(|c| y.channel(c)).fold(1e-6f32, |m, v| m.max(v.abs()));
    if peak > 0.89 {
        (0..2).for_each(|c| y.channel_mut(c).iter_mut().for_each(|v| *v *= 0.89 / peak));
    }
    Ok(y)
}

fn played(file: &Path, kind: &str) -> Result<crate::AudioBuffer<f32>, String> {
    let run = |keys: &[(u8, f64, f64)]| -> Value {
        keys.iter().map(|(k, s, l)| json!({ "pitch": k, "start": s, "length": l, "velocity": if s.fract() == 0.0 { 0.9 } else { 0.72 } })).collect()
    };
    let (notes, beats) = match kind {
        "bass" => (
            run(&[
                (33, 0.0, 0.6),
                (33, 0.75, 0.25),
                (45, 1.0, 0.4),
                (33, 1.5, 0.45),
                (36, 2.0, 0.6),
                (31, 2.75, 0.6),
                (33, 3.5, 0.4),
                (43, 4.0, 0.5),
                (40, 4.5, 0.4),
                (33, 5.0, 2.5),
            ]),
            8.0,
        ),
        "pluck" => {
            let keys: Vec<(u8, f64, f64)> =
                [57, 64, 69, 72, 76, 72, 69, 64, 53, 60, 65, 69, 72, 69, 65, 60, 57].iter().enumerate().map(|(i, k)| (*k, i as f64 * 0.5, 0.4)).collect();
            (run(&keys), 9.0)
        }
        "pad" => (run(&[(45, 0.0, 5.5), (57, 0.0, 5.5), (60, 0.0, 5.5), (64, 0.0, 5.5), (41, 6.0, 6.0), (57, 6.0, 6.0), (60, 6.0, 6.0), (65, 6.0, 6.0)]), 12.0),
        "lead" => (run(&[(69, 0.0, 0.95), (72, 1.0, 0.5), (76, 1.5, 1.4), (74, 3.0, 0.5), (72, 3.5, 0.5), (67, 4.0, 1.4), (69, 5.5, 3.0)]), 9.0),
        "tune" => (run(&[(57, 0.0, 7.8), (53, 8.0, 7.8)]), 16.0),
        _ => (run(&[(52, 0.0, 5.0), (40, 6.0, 1.5), (59, 8.0, 3.5)]), 12.0),
    };
    render(file, notes, beats, 1.5)
}

/// 一句话说它是怎么来的：`saw + sine · fold · fm`。
pub fn recipe(doc: &Value) -> String {
    let list = doc["osc"].as_array().cloned().unwrap_or_default();
    let name = |o: &Value| doc["tables"][o["table"].as_str().unwrap_or("")].as_str().map_or("wave", |t| t.rsplit('/').next().unwrap_or(t)).to_string();
    let mut out = vec![list.iter().map(name).collect::<Vec<_>>().join(" + ")];
    let mut say = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    for o in &list {
        if let Some(m) = o["join"]["mode"].as_str().filter(|m| *m != "none") {
            say(m.to_string());
        }
        if let Some(m) = o["drift"]["mode"].as_str() {
            say(format!("{m} through {} tables", o["drift"]["tables"].as_array().map_or(0, Vec::len) + 1));
        }
        if let Some(s) = SCALES.iter().find(|s| o["snap"]["notes"] == json!(s.1)) {
            say(format!("on {}", s.0));
        }
        for k in ["fm", "ring"] {
            if o[k].as_f64().is_some_and(|v| v > 0.0) {
                say(k.to_string());
            }
        }
        if o["sync"] == true {
            say("sync".into());
        }
        if let Some(m) = o["warp"]["mode"].as_str().filter(|m| !m.is_empty()) {
            say(format!("warp {m}"));
        }
    }
    let lfos = doc["lfo"].as_array().cloned().unwrap_or_default();
    for shape in ["wander", "step", "chaos"] {
        if lfos.iter().any(|l| l["shape"] == shape) {
            say(format!("random {shape}"));
        }
    }
    if doc["env"]["env3"].is_object() && doc["mod"].as_array().is_some_and(|m| m.iter().any(|m| m["source"] == "env3")) {
        say("one after another".into());
    }
    out.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 随机拼的、变出来的都读得进去；同一个种子一样；挑出来的彼此不同；量得出在不在调上。
    #[test]
    fn makes_measures_and_chooses() {
        let dir = std::env::temp_dir().join(format!("muser-explore-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (kind, ..) in KINDS {
            assert_eq!(random(kind, &mut Dice::new(7), &[]), random(kind, &mut Dice::new(7), &[]));
            let mut d = Dice::new(11);
            for n in 0..60 {
                let a = random(kind, &mut d, &[]);
                let b = child(&a, Some(&random(kind, &mut d, &[])), &mut d);
                for v in [&a, &b] {
                    let mut v = v.clone();
                    v["name"] = json!("x");
                    ys::parse(&v.to_string(), &dir.join("x.yinse.json")).unwrap_or_else(|e| panic!("{kind} {n}: {e}\n{v}"));
                }
            }
        }
        // 自己弹的：几个音都落在音阶上；手上的那几样每件都有
        let mut d = Dice::new(5);
        for (kind, ..) in KINDS {
            let v = random(kind, &mut d, &[]);
            let has = |s: &str| v["mod"].as_array().unwrap().iter().any(|m| m["source"] == s);
            assert!(has("pressure") && has("bend") && has("wheel"), "{kind}");
            assert_eq!(v["osc"][0]["snap"].is_object(), *kind == "tune", "{kind}");
        }
        let plain = json!({ "tables": { "a": "saw" }, "osc": [{ "table": "a", "level": 0.8 }], "filter": { "model": "off" }, "mod": [{ "source": "wheel", "target": "osc1.pan", "amount": 1.0 }] });
        let v = child(&plain, None, &mut d);
        let of = |s: &str| v["mod"].as_array().unwrap().iter().filter(|m| m["source"] == s).map(|m| m["target"].as_str().unwrap()).collect::<Vec<_>>();
        assert_eq!((of("pressure"), of("wheel")), (vec!["osc1.position"], vec!["osc1.pan"]), "wired where it does something; what is there stays");
        let four: Vec<Value> = (0..4).map(|_| random("pad", &mut d, &[])).collect();
        let mut c = corners(&four, "pad").unwrap();
        c["name"] = json!("x");
        ys::parse(&c.to_string(), &dir.join("x.yinse.json")).unwrap();
        assert!(corners(&four[..1], "pad").is_err());
        let put = |file: &Path, mut v: Value| {
            v.as_object_mut().unwrap().remove("format");
            std::fs::write(file, format!("{{\"format\":\"{}\",{}", ys::FORMAT, &v.to_string()[1..])).unwrap();
        };
        // 比两件：轻的重的都调到一样响，不削波
        let one = |level: f64| {
            let file = dir.join(format!("level-{level}.yinse.json"));
            put(&file, json!({ "name": "x", "kind": "keys", "tables": { "a": "saw" }, "osc": [{ "table": "a", "level": level }] }));
            file
        };
        let (soft, hard, none) = (one(0.1), one(0.9), one(0.0));
        let ([a, b], loud) = side_by_side([&soft, &hard], "keys").unwrap();
        let lufs = |y: &crate::AudioBuffer<f32>| crate::audition::analyze(y, f64::from(SR), (0, y.num_frames())).lufs;
        assert!(loud[1] - loud[0] > 15.0 && (lufs(&a) - lufs(&b)).abs() < 0.1, "{loud:?} {} {}", lufs(&a), lufs(&b));
        assert!(side_by_side([&soft, &none], "keys").unwrap_err().contains("no sound"));
        let mut d = Dice::new(3);
        let looks: Vec<Option<Look>> = (0..12)
            .map(|n| {
                let mut v = random("lead", &mut d, &[]);
                v["name"] = json!("x");
                let file = dir.join(format!("{n}.yinse.json"));
                put(&file, v);
                look(&file, "lead")
            })
            .collect();
        let got = choose(&looks, &[], 4, "lead");
        assert_eq!(got.len(), 4);
        assert!(got.iter().all(|a| got.iter().all(|b| a == b || looks[*a].as_ref().unwrap().far(looks[*b].as_ref().unwrap()) > 0.5)), "they differ");
        assert_eq!(got.iter().collect::<std::collections::BTreeSet<_>>().len(), 4);
        let file = dir.join("plain.yinse.json");
        put(&file, json!({ "format": ys::FORMAT, "name": "x", "tables": { "a": "saw" }, "osc": [{ "table": "a", "level": 0.8 }] }));
        assert_eq!(look(&file, "lead").unwrap().tags()[0], "in tune");
        // 点名要的：一把平平的锯齿在调上、按得住，不是拨的
        let saw = look(&file, "lead").unwrap();
        let ask = |w: &[&str]| saw.misses(&w.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert!(ask(&["in tune", "held", "narrow", "steady"]) < 0.01 && ask(&["plucked"]) > 0.5 && ask(&["unpitched"]) > 0.5);
        // 照着一段录音找：自己离自己最近，别的声音远得多
        let wav = dir.join("saw.wav");
        let y = render(&file, json!([{ "pitch": 69, "start": 0, "length": 2.0, "velocity": 0.8 }]), 2.0, 0.0).unwrap();
        crate::wavetable_make::write(&wav, &[y.channel(0).to_vec()]).unwrap();
        let (want, key, hold) = target(&wav).unwrap();
        assert_eq!(key, 69.0);
        let sine = dir.join("sine.yinse.json");
        put(&sine, json!({ "name": "x", "tables": { "a": "sine" }, "osc": [{ "table": "a", "level": 0.8 }] }));
        let near = |f: &Path| look_at(f, key, hold).unwrap().far(&want);
        assert!(near(&file) < 1.0 && near(&sine) > 3.0 * near(&file), "{} {}", near(&file), near(&sine));
        std::fs::write(dir.join("broken.yinse.json"), "{}").unwrap();
        assert!(look(&dir.join("broken.yinse.json"), "lead").is_none(), "what cannot be read is not measured");
        put(&file, json!({ "format": ys::FORMAT, "name": "x", "tables": { "a": "saw" }, "osc": [{ "table": "a", "level": 0.0 }] }));
        assert!(look(&file, "lead").is_none(), "silence is thrown away");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
