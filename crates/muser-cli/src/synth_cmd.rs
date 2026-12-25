//! `muser yinse new / show / set`：不开页面、不手写文件就能做一件波表合成器音色、看它、改它。给 AI 用的那一面。
//!
//! - `new`：照一种用途的配方起一件（铺底、拨弦、键盘、贝斯、主音、钟），或者照着库里的一件；
//! - `show`：几行字说清楚它现在是什么样（每层的振荡器、滤波器、包络、调制、效果器，六个大旋钮）；
//! - `set`：按路径改（`bright=0.4`、`filter.cutoff=1200`、`layer2.send=0.3`、`effects+=reverb(mix=0.3)`），改完量一遍、说变了什么。
//!
//! 读写都走编辑页的那一套（[`crate::synth_edit`] 的 open / save）：照着别的音色做的只记不一样的地方，写错的在存之前就报。

use std::path::Path;

use crate::synth_edit as ed;
use anyhow::{anyhow, bail, Result};
use muser_engine::{synth_check, yinse_synth as ys};
use serde_json::{json, Value};

/// 起步的配方：(名字, 一句话, 内容)。都不靠库里的东西（波表写在文件里），哪台机器上都能用。
fn recipes() -> Vec<(&'static str, &'static str, Value)> {
    let basic = json!({ "frames": ["sine", "triangle", "saw", "square"] });
    let env = |a: f64, d: f64, s: f64, r: f64| json!({ "attack": a, "decay": d, "sustain": s, "release": r });
    vec![
        (
            "pad",
            "a slow, wide pad for long chords",
            json!({ "range": [36, 96], "tables": { "a": basic, "b": { "frames": ["triangle", "square", "saw"] } },
            "osc": [{ "table": "a", "position": 0.6, "level": 0.6, "unison": { "voices": 5, "detune": 0.16, "blend": 0.8, "spread": 1.0 } },
                    { "table": "b", "position": 0.3, "level": 0.45, "fine": -6, "unison": { "voices": 3, "detune": 0.2, "blend": 0.8, "spread": 0.9 } }],
            "filter": { "model": "lp12", "cutoff": 2200, "resonance": 0.1, "keytrack": 0.3 }, "env": { "amp": { "attack": 0.7, "decay": 1.2, "sustain": 0.85, "release": 1.6, "curve": 1 } },
            "lfo": [{ "shape": "sine", "rate": 0.1, "retrigger": false }], "mod": [{ "source": "lfo1", "target": "osc1.position", "amount": 0.25 }, { "source": "lfo1", "target": "filter.cutoff", "amount": 0.5 }],
            "voice": { "polyphony": 10 }, "effects": [{ "type": "chorus", "rate_hz": 0.4, "depth_ms": 4, "mix": 0.35 }], "level_db": 3.0 }),
        ),
        (
            "pluck",
            "a short plucked note that snaps shut",
            json!({ "range": [36, 96], "tables": { "a": basic },
            "osc": [{ "table": "a", "position": 0.667, "level": 0.8, "unison": { "voices": 3, "detune": 0.07, "blend": 0.5, "spread": 0.7 } }],
            "filter": { "model": "lp24", "cutoff": 380, "resonance": 0.2, "keytrack": 0.6 },
            "env": { "amp": { "attack": 0.002, "decay": 0.5, "sustain": 0.0, "release": 0.25, "curve": 4 }, "env2": { "attack": 0.001, "decay": 0.14, "sustain": 0.0, "release": 0.14, "curve": 5 } },
            "mod": [{ "source": "env2", "target": "filter.cutoff", "amount": 4.2 }, { "source": "velocity", "target": "filter.cutoff", "amount": 1.0 }], "voice": { "polyphony": 12 }, "level_db": 10.9 }),
        ),
        (
            "keys",
            "an electric-piano kind of key: a clear start, a body that fades",
            json!({ "range": [36, 96], "tables": { "a": { "frames": ["sine", "triangle", "saw"] } },
            "osc": [{ "table": "a", "position": 0.3, "level": 0.8, "unison": { "voices": 2, "detune": 0.05, "blend": 0.5, "spread": 0.4 } }], "sub": { "wave": "sine", "level": 0.25, "octave": 0 },
            "filter": { "model": "lp12", "cutoff": 1400, "resonance": 0.08, "keytrack": 0.5 }, "env": { "amp": env(0.003, 1.8, 0.22, 0.35), "env2": env(0.0, 0.5, 0.0, 0.3) },
            "mod": [{ "source": "env2", "target": "filter.cutoff", "amount": 1.6 }, { "source": "velocity", "target": "filter.cutoff", "amount": 1.4 }, { "source": "velocity", "target": "osc1.position", "amount": 0.3 }],
            "voice": { "polyphony": 10 }, "velocity": 0.9, "effects": [{ "type": "tremolo", "rate_hz": 4.6, "depth": 0.25, "stereo_phase": 0.5 }], "level_db": 8.5 }),
        ),
        (
            "bass",
            "a round mono bass with a sub under it",
            json!({ "range": [24, 60], "tables": { "a": { "frames": ["sine", "saw"] } },
            "osc": [{ "table": "a", "position": 0.7, "level": 0.8, "random_phase": 0.0 }], "sub": { "wave": "sine", "level": 0.5, "octave": -1 },
            "filter": { "model": "lp24", "cutoff": 420, "resonance": 0.2, "drive_db": 4, "keytrack": 0.3 }, "env": { "amp": env(0.004, 0.25, 0.85, 0.1), "env2": env(0.001, 0.2, 0.0, 0.1) },
            "mod": [{ "source": "env2", "target": "filter.cutoff", "amount": 2.0 }, { "source": "velocity", "target": "filter.cutoff", "amount": 0.8 }],
            "voice": { "mono": true, "legato": true, "glide": 0.04 }, "level_db": 3.7 }),
        ),
        (
            "lead",
            "a singing mono lead with vibrato that comes in late",
            json!({ "range": [48, 96], "tables": { "a": basic },
            "osc": [{ "table": "a", "position": 0.667, "level": 0.8, "unison": { "voices": 3, "detune": 0.1, "blend": 0.7, "spread": 0.5 } }, { "table": "a", "position": 1.0, "level": 0.2, "fine": 5 }],
            "filter": { "model": "lp12", "cutoff": 3200, "resonance": 0.15, "keytrack": 0.5 }, "env": { "amp": env(0.008, 0.3, 0.9, 0.15) },
            "lfo": [{ "shape": "sine", "rate": 5.6, "delay": 0.3, "rise": 0.4 }], "mod": [{ "source": "lfo1", "target": "pitch", "amount": 0.18 }, { "source": "velocity", "target": "filter.cutoff", "amount": 0.8 }],
            "voice": { "mono": true, "legato": true, "glide": 0.05 }, "effects": [{ "type": "delay", "time_beats": 0.75, "feedback": 0.3, "mix": 0.18, "tone_hz": 3500 }], "level_db": 6.4 }),
        ),
        (
            "bell",
            "an FM bell: a bright strike that rings away",
            json!({ "range": [48, 108], "tables": { "a": basic },
            "osc": [{ "table": "a", "position": 0.0, "level": 0.9, "fm": 0.2, "random_phase": 0.0 }, { "table": "a", "position": 0.0, "level": 0.0, "semi": 19, "fine": 6, "random_phase": 0.0 }],
            "env": { "amp": { "attack": 0.002, "decay": 2.2, "sustain": 0.0, "release": 0.9, "curve": 3 }, "env2": { "attack": 0.001, "decay": 0.9, "sustain": 0.1, "release": 0.5, "curve": 4 } },
            "mod": [{ "source": "env2", "target": "osc1.fm", "amount": 0.9 }, { "source": "velocity", "target": "osc1.fm", "amount": 0.5 }], "voice": { "polyphony": 12 }, "level_db": 0.0 }),
        ),
    ]
}

pub fn kinds_text() -> String {
    recipes().iter().map(|(n, d, _)| format!("{n} ({d})")).collect::<Vec<_>>().join("; ")
}

pub(crate) fn spec_of(name: &str) -> String {
    let families = ["synth", "rack", "drum"];
    if name.starts_with("yinse:") {
        name.to_string()
    } else if families.iter().any(|f| name.starts_with(&format!("{f}/"))) {
        format!("yinse:{name}")
    } else if name.contains('/') {
        format!("yinse:synth/{name}")
    } else {
        // 只写了名字：自己的一件——合成器、机架、鼓机里有哪个算哪个
        families
            .iter()
            .map(|f| format!("{f}/local/{name}"))
            .find(|rel| muser_engine::modal::resolve(rel).is_file())
            .map_or_else(|| format!("yinse:synth/local/{name}"), |rel| format!("yinse:{rel}"))
    }
}

/// `muser yinse new`
#[allow(clippy::too_many_arguments)]
pub fn new(
    name: &str,
    kind: Option<&str>,
    from: Option<&str>,
    corners: &[String],
    project: Option<&str>,
    zh: Option<&str>,
    description: Option<&str>,
    force: bool,
    sets: &[String],
    no_check: bool,
) -> Result<()> {
    let state = ed::state_for(project);
    let mut body = json!({ "name": name, "force": force });
    if project.is_some() {
        body["where"] = json!("project");
    }
    match (kind, from) {
        (Some(_), Some(_)) => bail!("--kind starts from a recipe, --from from another instrument: give one of them"),
        (_, Some(f)) => body["from"] = json!(spec_of(f)),
        (k, None) if !corners.is_empty() => {
            let docs = corners.iter().map(|c| crate::synth_explore::whole(c)).collect::<Result<Vec<_>>>()?;
            let k = k.or(docs[0]["kind"].as_str()).unwrap_or("pad");
            let mut doc = muser_engine::synth_explore::corners(&docs, k).map_err(|e| anyhow!(e))?;
            if let Some(d) = description {
                doc["description"] = json!(d);
            }
            body["doc"] = doc;
        }
        (k, None) => {
            let k = k.unwrap_or("pad");
            let (_, what, mut doc) = recipes().into_iter().find(|r| r.0 == k).ok_or_else(|| anyhow!("--kind is one of: {}", kinds_text()))?;
            doc["description"] = json!(description.unwrap_or(what));
            doc["kind"] = json!(k);
            body["doc"] = doc;
        }
    }
    let made = ed::create(&state, &body).map_err(|e| anyhow!(e))?;
    let spec = made["spec"].as_str().unwrap_or("").to_string();
    if zh.is_some() || (description.is_some() && from.is_some()) {
        let mut cur = ed::open(&state, &spec).map_err(|e| anyhow!(e))?;
        if let Some(z) = zh {
            cur["zh"] = json!(z);
        }
        if let Some(d) = description {
            cur["description"] = json!(d);
        }
        ed::save(&state, &body_of(&cur)).map_err(|e| anyhow!(e))?;
    }
    println!("made {spec}");
    if sets.is_empty() {
        print!("{}", show_text(&ed::open(&state, &spec).map_err(|e| anyhow!(e))?));
        if !no_check {
            print!("{}", measured(&spec, None, None)?);
        }
        println!("use it: \"instrument\": \"{spec}\"; turn the six knobs in \"instrument_params\" (e.g. {{ \"bright\": 0.3, \"space\": 0.4 }}) or for good with `muser yinse set {spec} bright=0.3`");
        Ok(())
    } else {
        set(&spec, sets, project, no_check, None, None)
    }
}

/// 存的时候给 save 的那一份（和页面一个规矩：只有一层、又没有公共和辅助效果器的存成单层的写法）。
pub(crate) fn body_of(cur: &Value) -> Value {
    let stack = cur["stack"].as_array().cloned().unwrap_or_default();
    let stacked = stack.len() > 1 || cur["common"].as_array().is_some_and(|c| !c.is_empty()) || cur["aux"].as_array().is_some_and(|c| !c.is_empty());
    let mut body = json!({ "spec": cur["spec"], "zh": cur["zh"].as_str().unwrap_or(""), "description": cur["description"].as_str().unwrap_or("") });
    let clean = |patch: &Value| -> Value {
        // 没有振荡器用的表不留
        let mut p = patch.clone();
        let used: Vec<String> = p["osc"].as_array().into_iter().flatten().filter_map(|o| o["table"].as_str().map(str::to_string)).collect();
        if let Some(t) = p["tables"].as_object_mut() {
            t.retain(|k, _| used.contains(k));
        }
        p
    };
    if stacked {
        body["stack"] = stack
            .iter()
            .map(|l| json!({ "patch": clean(&l["patch"]), "base": l["base"], "gain_db": l["gain_db"], "transpose": l["transpose"], "keys": l["keys"], "velocities": l["velocities"], "send": l["send"], "send_pre": l["send_pre"] }))
            .collect();
        body["effects"] = cur["common"].clone();
        body["aux"] = cur["aux"].clone();
        body["splice"] = cur["splice"].clone();
        body["vector"] = cur["vector"].clone();
        body["range"] = cur["range"].clone();
        body["level_db"] = cur["level_db"].clone();
        body["kind"] = cur["kind"].clone();
        body["arp"] = cur["arp"].clone();
    } else {
        body["patch"] = clean(&stack[0]["patch"]);
        body["base"] = stack[0]["base"].clone();
    }
    body
}

fn num(v: &Value) -> String {
    match v.as_f64() {
        Some(x) if x.fract() == 0.0 && x.abs() < 1e9 => format!("{x:.0}"),
        Some(x) => format!("{}", (x * 1000.0).round() / 1000.0),
        None => v.to_string(),
    }
}

fn effects_text(list: &Value) -> String {
    let one = |e: &Value| {
        let args: Vec<String> = e
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| *k != "type")
            .map(|(k, v)| format!("{k} {}", if v.is_number() { num(v) } else { v.to_string() }))
            .collect();
        format!(
            "{}{}{}",
            e["type"].as_str().unwrap_or("?"),
            if e["bypass"] == true { " [bypassed]" } else { "" },
            if args.is_empty() { String::new() } else { format!("({})", args.join(", ")) }
        )
    };
    match list.as_array() {
        Some(l) if !l.is_empty() => l.iter().map(one).collect::<Vec<_>>().join(" → "),
        _ => "none".into(),
    }
}

/// `arp.<什么>=…`：改琶音器的一样；`arp.pattern=alberti` 载一个有名字的伴奏型（它的步子、顺序、一步多长换掉，开关、八度、摇摆、保持留着）。
fn arp_set(home: &mut Value, field: &str, rhs: &str) -> Result<()> {
    use muser_engine::arp;
    if field == "pattern" {
        let p = arp::pattern(rhs).ok_or_else(|| {
            anyhow!("no pattern '{rhs}'. There are:\n{}", arp::PATTERNS.iter().map(|p| format!("  {:<14} {}", p.0, p.2)).collect::<Vec<_>>().join("\n"))
        })?;
        let new = serde_json::to_value(p)?;
        for k in ["mode", "rate", "gate", "steps", "transpose"] {
            home[k] = new[k].clone();
        }
        for k in ["pick", "hold"] {
            match new.get(k) {
                Some(v) => home[k] = v.clone(),
                None => {
                    home.as_object_mut().map(|o| o.remove(k));
                }
            }
        }
        return Ok(());
    }
    if home.get(field).is_none() && !matches!(field, "pick" | "hold" | "bar") {
        bail!(
            "arp has: on, mode, rate, gate, octaves, swing, latch, steps, transpose, pick, hold, bar; or arp.pattern=<name> ({})",
            arp::PATTERNS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")
        );
    }
    home[field] = value_of(rhs);
    Ok(())
}

fn arp_text(a: &Value) -> String {
    format!(
        "{}mode {}, a step every {} beat(s), gate {}, {} octave(s){}{}{}{}{}{}",
        if a["on"] == false { "(off) " } else { "" },
        a["mode"].as_str().unwrap_or("up"),
        num(&a["rate"]),
        num(&a["gate"]),
        num(&a["octaves"]),
        if a["swing"].as_f64().is_some_and(|s| s > 0.0) { format!(", swing {}", num(&a["swing"])) } else { String::new() },
        if a["steps"].as_array().is_some_and(|s| !s.is_empty()) { format!(", steps {}", a["steps"]) } else { String::new() },
        if a["transpose"].as_array().is_some_and(|s| !s.is_empty()) { format!(", transpose {}", a["transpose"]) } else { String::new() },
        if a["pick"].as_array().is_some_and(|s| !s.is_empty()) { format!(", pick {}", a["pick"]) } else { String::new() },
        if a["hold"].as_array().is_some_and(|s| !s.is_empty()) { format!(", hold {}", a["hold"]) } else { String::new() },
        if a["bar"].as_f64().is_some_and(|b| b > 0.0) { format!(", starts again every {} beats", num(&a["bar"])) } else { String::new() }
    )
}

/// 几行字说一件音色。
pub fn show_text(cur: &Value) -> String {
    use std::fmt::Write;
    if cur["rack"].is_object() || cur["drum"].is_object() {
        return show_other(cur);
    }
    let mut out = String::new();
    let stack = cur["stack"].as_array().cloned().unwrap_or_default();
    let _ = writeln!(
        out,
        "{}{}",
        cur["spec"].as_str().unwrap_or(""),
        if cur["editable"] == true { "  (yours: `muser yinse set` changes it)" } else { "  (in a library: `muser yinse new <name> --from` it to change it)" }
    );
    if let Some(d) = cur["description"].as_str().filter(|d| !d.is_empty()) {
        let _ = writeln!(out, "  {d}");
    }
    let _ = writeln!(
        out,
        "  {}{}",
        cur["kind"].as_str().filter(|k| !k.is_empty()).map(|k| format!("kind: {k} · ")).unwrap_or_default(),
        cur["summary"].as_str().unwrap_or("")
    );
    for (i, l) in stack.iter().enumerate() {
        let p = &l["patch"];
        if stack.len() > 1 {
            let mut head = format!("layer{}", i + 1);
            if let Some(b) = l["base"].as_str() {
                head += &format!(" (from {b})");
            }
            head += &format!(
                ": gain_db {}, transpose {}, keys {}–{}, velocities {}–{}, send {}{}",
                num(&l["gain_db"]),
                num(&l["transpose"]),
                num(&l["keys"][0]),
                num(&l["keys"][1]),
                num(&l["velocities"][0]),
                num(&l["velocities"][1]),
                num(&l["send"]),
                if l["send_pre"] == true { " (before its effects)" } else { "" }
            );
            let _ = writeln!(out, "{head}");
        } else if let Some(b) = l["base"].as_str() {
            let _ = writeln!(out, "  from {b}");
        }
        for (n, o) in p["osc"].as_array().into_iter().flatten().enumerate() {
            let mut line = format!("  osc{}: ", n + 1);
            if o["blend"].is_object() && o["blend"]["play"] != false {
                let b = &o["blend"];
                let file = |s: &str| b[s]["wav"].as_str().unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
                line += &format!(
                    "blend of a {} and b {}, mix {} (keep {}, pitch {}, level {})",
                    file("a"),
                    file("b"),
                    num(&b["mix"]),
                    b["keep"].as_str().unwrap_or(""),
                    b["pitch"].as_str().unwrap_or(""),
                    b["level"].as_str().unwrap_or("")
                );
            } else if o["sample"].is_object() && o["sample"]["play"] != false {
                let s = &o["sample"];
                line += &format!(
                    "recording {} (root {}, {}–{}, mode {}{})",
                    s["wav"].as_str().unwrap_or("").rsplit('/').next().unwrap_or(""),
                    num(&s["root"]),
                    num(&s["start"]),
                    num(&s["end"]),
                    s["mode"].as_str().unwrap_or("play"),
                    if s["loop"] == true { format!(", loop {}–{}", num(&s["loop_start"]), num(&s["loop_end"])) } else { String::new() }
                );
            } else {
                let t = &p["tables"][o["table"].as_str().unwrap_or("")];
                line += &format!(
                    "table {} at position {}",
                    t.as_str().map_or_else(|| t.to_string().chars().take(60).collect::<String>(), |s| s.replace("yinse:wavetable/", "")),
                    num(&o["position"])
                );
            }
            line += &format!(", level {}", num(&o["level"]));
            for k in ["octave", "semi", "fine", "pan", "stereo", "fm", "am", "ring"] {
                if o[k].as_f64().is_some_and(|v| v != 0.0) {
                    line += &format!(", {k} {}", num(&o[k]));
                }
            }
            if o["unison"]["voices"].as_u64().is_some_and(|v| v > 1) {
                line +=
                    &format!(", unison {} voices detune {} spread {}", num(&o["unison"]["voices"]), num(&o["unison"]["detune"]), num(&o["unison"]["spread"]));
            }
            if o["warp"]["mode"].as_str().is_some_and(|m| !m.is_empty() && m != "none") {
                line += &format!(", warp {} {}", o["warp"]["mode"].as_str().unwrap_or(""), num(&o["warp"]["amount"]));
            }
            if let Some(list) = o["drift"]["tables"].as_array().filter(|t| !t.is_empty()) {
                let d = &o["drift"];
                let names: Vec<String> =
                    list.iter().map(|t| t.as_str().map_or_else(|| "(written in the file)".into(), |s| s.replace("yinse:wavetable/", ""))).collect();
                line += &format!(
                    ", drift {} through {} more table(s) {} (around layer {}, depth {}, {}, spread {})",
                    d["mode"].as_str().unwrap_or(""),
                    list.len(),
                    names.join(" / "),
                    num(&d["layer"]),
                    num(&d["depth"]),
                    if d["beats"].as_f64().is_some_and(|b| b > 0.0) {
                        format!("{} beats a round", num(&d["beats"]))
                    } else {
                        format!("{} a second", num(&d["rate"]))
                    },
                    num(&d["spread"])
                );
            }
            if let Some(notes) = o["snap"]["notes"].as_array() {
                let name = ys::SCALES.iter().find(|s| json!(s.1) == o["snap"]["notes"]).map_or_else(|| json!(notes).to_string(), |s| s.0.to_string());
                line +=
                    &format!(", transposition snaps to {name}{}", o["snap"]["root"].as_u64().map_or(String::new(), |r| format!("@{}", KEYS[r as usize % 12])));
            }
            let join = o["join"]["mode"].as_str().filter(|m| *m != "none");
            if let Some(m) = join {
                line += &format!(", join {m} {}", num(&o["join"]["amount"]));
            }
            // "另一个"是谁：调频、调幅、环形调制、合并、同步用到它的时候说出来
            let count = p["osc"].as_array().map_or(1, Vec::len);
            let by = o["by"].as_u64().filter(|b| *b > 0).map_or_else(|| (n + 1) % count + 1, |b| b as usize);
            if o["sync"] == true {
                line += &format!(", synced to osc{by}");
            }
            if (join.is_some_and(|m| m != "shift") || ["fm", "am", "ring"].iter().any(|k| o[*k].as_f64().is_some_and(|v| v != 0.0)))
                && (count > 1 || o["by"].as_u64().is_some_and(|b| b > 0))
            {
                line += &if by == n + 1 { " (by itself: feedback)".to_string() } else { format!(" (by osc{by})") };
            }
            let _ = writeln!(out, "{line}");
        }
        if p["sub"]["level"].as_f64().is_some_and(|v| v > 0.0) || p["noise"]["level"].as_f64().is_some_and(|v| v > 0.0) {
            let _ = writeln!(
                out,
                "  sub: {} level {} octave {}; noise: level {}",
                p["sub"]["wave"].as_str().unwrap_or(""),
                num(&p["sub"]["level"]),
                num(&p["sub"]["octave"]),
                num(&p["noise"]["level"])
            );
        }
        let f = &p["filter"];
        let _ = writeln!(
            out,
            "  filter: {} cutoff {} Hz, resonance {}, keytrack {}, drive_db {}",
            f["model"].as_str().unwrap_or(""),
            num(&f["cutoff"]),
            num(&f["resonance"]),
            num(&f["keytrack"]),
            num(&f["drive_db"])
        );
        for k in ["amp", "env2", "env3", "env4", "env5", "env6"] {
            let e = &p["env"][k];
            let used = k == "amp" || (e.is_object() && k > "env3") || p["mod"].as_array().into_iter().flatten().any(|m| m["source"] == k);
            if used {
                let _ = writeln!(
                    out,
                    "  env.{k}: attack {} s, decay {} s, sustain {}, release {} s",
                    num(&e["attack"]),
                    num(&e["decay"]),
                    num(&e["sustain"]),
                    num(&e["release"])
                );
            }
        }
        for (n, l) in p["lfo"].as_array().into_iter().flatten().enumerate() {
            let rate = if l["beats"].is_number() { format!("every {} beats", num(&l["beats"])) } else { format!("{} Hz", num(&l["rate"])) };
            let _ = writeln!(
                out,
                "  lfo{}: {} {rate}{}",
                n + 1,
                l["shape"].as_str().map_or("drawn".to_string(), str::to_string),
                if l["retrigger"] == false { ", free-running" } else { "" }
            );
        }
        let mods: Vec<String> = p["mod"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(n, m)| {
                let via = m["via"].as_str().map_or(String::new(), |v| format!(" via {v}"));
                let curve = m["curve"].as_f64().filter(|c| *c != 0.0).map_or(String::new(), |c| format!(" curve {c}"));
                format!("{}. {} → {} × {}{via}{curve}", n + 1, m["source"].as_str().unwrap_or(""), m["target"].as_str().unwrap_or(""), num(&m["amount"]))
            })
            .collect();
        if !mods.is_empty() {
            let _ = writeln!(out, "  mod: {}", mods.join("; "));
        }
        let macros: Vec<String> = p["macros"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["name"].as_str().is_some_and(|n| !n.is_empty()))
            .map(|m| format!("{} = {}", m["name"].as_str().unwrap_or(""), num(&m["value"])))
            .collect();
        if !macros.is_empty() {
            let _ = writeln!(out, "  macros: {}", macros.join(", "));
        }
        let v = &p["voice"];
        let _ = writeln!(
            out,
            "  voice: {}, level_db {}, velocity {}",
            if v["mono"] == true {
                format!("mono{}, glide {} s", if v["legato"] == true { " legato" } else { "" }, num(&v["glide"]))
            } else {
                format!("polyphony {}", num(&v["polyphony"]))
            },
            num(&p["level_db"]),
            num(&p["velocity"])
        );
        let _ = writeln!(out, "  effects: {}", effects_text(&p["effects"]));
        if p["arp"].is_object() {
            let _ = writeln!(out, "  arp: {}", arp_text(&p["arp"]));
        }
        let knobs: Vec<String> = ys::PLAY.iter().map(|(k, ..)| format!("{k} {}", num(&p["play"].get(*k).cloned().unwrap_or(json!(0))))).collect();
        let _ = writeln!(out, "  knobs: {}", knobs.join(", "));
    }
    if stack.len() > 1 || cur["common"].as_array().is_some_and(|c| !c.is_empty()) || cur["aux"].as_array().is_some_and(|c| !c.is_empty()) {
        let _ = writeln!(out, "common (all layers together): {}", effects_text(&cur["common"]));
        let _ = writeln!(out, "aux (fed by each layer's send): {}", effects_text(&cur["aux"]));
        if cur["splice"].is_object() {
            let _ = writeln!(out, "splice (layers one after another): {}", cur["splice"]);
        }
        if cur["vector"].is_object() {
            let _ = writeln!(out, "vector (each layer in a corner, a point travels between them): {}", cur["vector"]);
        }
        let _ = writeln!(out, "level_db (the whole instrument): {}", num(&cur["level_db"]));
        if cur["arp"].is_object() {
            let _ = writeln!(out, "arp: {}", arp_text(&cur["arp"]));
        }
    }
    out
}

/// 一条 `名字=值` 拆成（左边, 怎么改, 右边）。
fn split_set(item: &str) -> Result<(&str, &str, &str)> {
    let (l, op, r) = if let Some((l, r)) = item.split_once("+=") {
        (l, "+=", r)
    } else if let Some((l, r)) = item.split_once("-=") {
        (l, "-=", r)
    } else if let Some((l, r)) = item.split_once('=') {
        (l, "=", r)
    } else {
        bail!("'{item}': write name=value (also list+=item, list-=number)");
    };
    Ok((l.trim(), op, r.trim()))
}

/// 机架和鼓机的 `set`：改的是它的文件本身（没有 base 那一套）。
/// 机架：`<设备>.<参数>`（效果器的参数、乐器的参数、`gain_db`、`transpose`）、宏的名字、`devices+=名字:东西`、`devices-=名字`、
/// `cables+=从>到[*多少]`、`cables-=第几条`、`macros+=名字`。鼓机：`<鼓件>.<东西>`（`kick.tones1.hz`、`kick.level_db`、`hat.metal.highpass`）。
fn set_other(state: &ed::State, spec: &str, mut cur: Value, sets: &[String], no_check: bool, pitch: Option<u8>) -> Result<()> {
    let rack = cur["rack"].is_object();
    let before = if no_check || !rack { None } else { measure(spec, pitch).ok() };
    let key = if rack { "rack" } else { "drum" };
    let mut said = Vec::new();
    for item in sets {
        let (lhs, op, rhs) = split_set(item)?;
        let doc = &mut cur[key];
        let first = lhs.split('.').next().unwrap_or("");
        let rest = lhs.split_once('.').map(|x| x.1);
        if matches!(lhs, "zh" | "description") {
            cur[lhs] = json!(rhs);
        } else if rack && (lhs == "arp" || lhs.starts_with("arp.")) {
            // 机架的琶音器：按着的键先过它
            let home = &mut doc["arp"];
            if lhs == "arp" {
                *home = if matches!(rhs, "off" | "none" | "null") {
                    Value::Null
                } else {
                    serde_json::from_str(rhs).map_err(|e| anyhow!("arp as JSON, or arp=off ({e})"))?
                };
            } else {
                if !home.is_object() {
                    *home = serde_json::to_value(muser_engine::arp::ArpSetup::default())?;
                }
                arp_set(home, &lhs[4..], rhs)?;
            }
        } else if rack && lhs == "devices" && op == "+=" {
            let (id, what) = rhs.split_once(':').ok_or_else(|| anyhow!("devices+=<name>:<what> - an instrument (devices+=lead:yinse:synth/cloudbeer/supersaw), an effect (devices+=hall:reverb(mix=0.3)), or mix, math, lfo, follower"))?;
            let (id, what) = (id.trim(), what.trim());
            if doc["devices"].as_array().is_some_and(|d| d.iter().any(|d| d["id"] == id)) {
                bail!("there is a device called '{id}' already");
            }
            let device = match what {
                "mix" => json!({ "id": id, "type": "mix", "gain_db": 0.0 }),
                "math" => json!({ "id": id, "type": "math", "op": "multiply" }),
                "lfo" => json!({ "id": id, "type": "lfo", "shape": "sine", "rate": 2.0 }),
                "follower" => json!({ "id": id, "type": "follower", "attack": 0.005, "release": 0.15 }),
                w if muser_core::effect_spec(w.split('(').next().unwrap_or("")).is_some() || w.starts_with('{') => {
                    json!({ "id": id, "type": "effect", "effect": effect_of(w)? })
                }
                w => json!({ "id": id, "type": "instrument", "instrument": w }),
            };
            doc["devices"].as_array_mut().ok_or_else(|| anyhow!("no devices"))?.push(device);
        } else if rack && lhs == "devices" && op == "-=" {
            let list = doc["devices"].as_array_mut().ok_or_else(|| anyhow!("no devices"))?;
            let at = list.iter().position(|d| d["id"] == rhs).ok_or_else(|| anyhow!("there is no device '{rhs}'"))?;
            list.remove(at);
            // 连着它的线一起拿掉
            let touches = |end: &Value| end.as_str().is_some_and(|e| e == rhs || e.starts_with(&format!("{rhs}.")));
            if let Some(c) = doc["cables"].as_array_mut() {
                c.retain(|c| !touches(&c["from"]) && !touches(&c["to"]));
            }
        } else if rack && lhs == "cables" && op == "+=" {
            let (from, to) = rhs
                .split_once('>')
                .ok_or_else(|| anyhow!("a cable is written from>to (sound: synth>hall, hall>out) or from>device.parameter*amount (control)"))?;
            let (to, amount) = to.split_once('*').map_or((to, None), |(t, a)| (t, Some(value_of(a))));
            let mut c = json!({ "from": from.trim(), "to": to.trim() });
            if let Some(a) = amount {
                c["amount"] = a;
            }
            doc["cables"].as_array_mut().ok_or_else(|| anyhow!("no cables"))?.push(c);
        } else if matches!(lhs, "cables" | "macros" | "pieces") && op == "-=" {
            let list = doc[lhs].as_array_mut().ok_or_else(|| anyhow!("no {lhs}"))?;
            let at = match rhs.parse::<usize>() {
                Ok(n) if (1..=list.len()).contains(&n) => n - 1,
                _ => list.iter().position(|x| x["name"] == rhs).ok_or_else(|| anyhow!("{lhs}-={rhs}: a number (1 … {}) or a name", list.len()))?,
            };
            list.remove(at);
        } else if rack && lhs == "macros" && op == "+=" {
            doc["macros"].as_array_mut().ok_or_else(|| anyhow!("no macros"))?.push(json!({ "name": rhs, "value": 0.0 }));
        } else if op != "=" {
            bail!("'{item}': here += and -= work on devices, cables and macros (a rack), pieces (a drum machine)");
        } else if let Some(i) = doc["macros"].as_array().and_then(|m| m.iter().position(|m| m["name"] == lhs)) {
            doc["macros"][i]["value"] = value_of(rhs);
        } else if let (true, Some(i), Some(rest)) = (rack, doc["devices"].as_array().and_then(|d| d.iter().position(|d| d["id"] == first)), rest) {
            // 设备里的东西：效果器的参数在它的 effect 里，乐器的参数在它的 params 里，别的（gain_db、transpose、rate …）在设备上
            let d = &mut doc["devices"][i];
            let own = ["instrument", "gain_db", "transpose", "keys", "velocities", "op", "shape", "rate", "beats", "bipolar", "attack", "release", "type"];
            if d["type"] == "effect" && !rest.contains('.') && rest != "gain_db" {
                let kind = d["effect"]["type"].as_str().unwrap_or("").to_string();
                if rest != "bypass" && muser_core::effect_spec(&kind).is_some_and(|s| !s.params.iter().any(|p| p.name == rest)) {
                    let names: Vec<&str> = muser_core::effect_spec(&kind).map(|s| s.params.iter().map(|p| p.name).collect()).unwrap_or_default();
                    bail!("'{lhs}': {kind} has no '{rest}' (it has: {})", names.join(", "));
                }
                d["effect"][rest] = value_of(rhs);
            } else if d["type"] == "instrument" && !rest.contains('.') && !own.contains(&rest) {
                if !d["params"].is_object() {
                    d["params"] = json!({});
                }
                d["params"][rest] = value_of(rhs);
            } else {
                *walk(d, rest)? = value_of(rhs);
            }
        } else if let (false, Some(i), Some(rest)) = (rack, doc["pieces"].as_array().and_then(|p| p.iter().position(|p| p["name"] == first)), rest) {
            *walk(&mut doc["pieces"][i], rest)? = value_of(rhs);
        } else {
            *walk(doc, lhs)? = value_of(rhs);
        }
        said.push(format!("{lhs} {op} {rhs}"));
    }
    let body = json!({ "spec": spec, key: cur[key], "zh": cur["zh"].as_str().unwrap_or(""), "description": cur["description"].as_str().unwrap_or("") });
    ed::save(state, &body).map_err(|e| anyhow!("not saved: {e}"))?;
    println!("{spec}: {}", said.join("; "));
    print!("{}", show_text(&ed::open(state, spec).map_err(|e| anyhow!(e))?));
    if !no_check && rack {
        print!("{}", measured(spec, before.as_ref(), pitch)?);
    }
    Ok(())
}

/// 一台机架或者鼓机的几行字。
fn show_other(cur: &Value) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}{}",
        cur["spec"].as_str().unwrap_or(""),
        if cur["editable"] == true { "  (yours: `muser yinse set` changes it)" } else { "  (in a library: `muser yinse new <name> --from` it to change it)" }
    );
    if let Some(d) = cur["description"].as_str().filter(|d| !d.is_empty()) {
        let _ = writeln!(out, "  {d}");
    }
    let _ = writeln!(out, "  {}", cur["summary"].as_str().unwrap_or(""));
    let fields = |v: &Value, skip: &[&str]| -> String {
        v.as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| !skip.contains(&k.as_str()))
            .map(|(k, v)| format!("{k} {}", if v.is_number() { num(v) } else { v.to_string() }))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if cur["rack"].is_object() {
        let r = &cur["rack"];
        for d in r["devices"].as_array().into_iter().flatten() {
            let id = d["id"].as_str().unwrap_or("");
            let what = match d["type"].as_str().unwrap_or("") {
                "instrument" => format!(
                    "instrument {}{}{}",
                    d["instrument"].as_str().unwrap_or(""),
                    if d["params"].as_object().is_some_and(|p| !p.is_empty()) { format!(" ({})", fields(&d["params"], &[])) } else { String::new() },
                    {
                        let x = fields(d, &["id", "type", "instrument", "params"]);
                        if x.is_empty() {
                            x
                        } else {
                            format!("; {x}")
                        }
                    }
                ),
                "effect" => format!("effect {}", effects_text(&json!([d["effect"]]))),
                other => format!("{other} {}", fields(d, &["id", "type"])),
            };
            let _ = writeln!(out, "  {id}: {what}");
        }
        let cables: Vec<String> = r["cables"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(n, c)| {
                format!(
                    "{}. {} → {}{}",
                    n + 1,
                    c["from"].as_str().unwrap_or(""),
                    c["to"].as_str().unwrap_or(""),
                    if c["amount"].is_number() {
                        format!(" × {}", num(&c["amount"]))
                    } else if c["gain_db"].as_f64().is_some_and(|g| g != 0.0) {
                        format!(" ({} dB)", num(&c["gain_db"]))
                    } else {
                        String::new()
                    }
                )
            })
            .collect();
        let _ = writeln!(out, "  cables: {}", cables.join("; "));
        let macros: Vec<String> =
            r["macros"].as_array().into_iter().flatten().map(|m| format!("{} = {}", m["name"].as_str().unwrap_or(""), num(&m["value"]))).collect();
        let _ = writeln!(out, "  macros: {}", if macros.is_empty() { "none".to_string() } else { macros.join(", ") });
        if r["arp"].is_object() {
            let _ = writeln!(out, "  arp: {}", arp_text(&r["arp"]));
        }
    } else {
        for p in cur["drum"]["pieces"].as_array().into_iter().flatten() {
            let count = |k: &str| p[k].as_array().map_or(0, Vec::len);
            let mut parts = Vec::new();
            for (n, t) in p["tones"].as_array().into_iter().flatten().enumerate() {
                parts.push(format!("tones{} {} Hz decay {} s", n + 1, num(&t["hz"]), num(&t["decay"])));
            }
            if p["metal"].is_object() {
                parts.push(format!("metal ({} oscillators, decay {} s)", p["metal"]["hz"].as_array().map_or(0, Vec::len), num(&p["metal"]["decay"])));
            }
            if count("noise") > 0 {
                parts.push(format!("noise ×{}", count("noise")));
            }
            if p["borrow"].is_object() {
                parts.push(format!("borrows key {} of {}", num(&p["borrow"]["key"]), p["borrow"]["instrument"].as_str().unwrap_or("")));
            }
            let _ = writeln!(
                out,
                "  {} (key {}): {}{}",
                p["name"].as_str().unwrap_or(""),
                num(&p["keys"][0]),
                parts.join(", "),
                if p["level_db"].is_number() { format!(", level_db {}", num(&p["level_db"])) } else { String::new() }
            );
        }
        let _ = writeln!(out, "  (in a project every piece has <piece>.tune, .decay, .level_db as instrument_params)");
    }
    out
}

/// `muser yinse show`
pub fn show(instrument: &str, project: Option<&str>, as_json: bool) -> Result<()> {
    let state = ed::state_for(project);
    let spec = spec_of(instrument);
    let mut cur = ed::open(&state, &spec).map_err(|e| anyhow!(e))?;
    if as_json {
        for l in cur["stack"].as_array_mut().into_iter().flatten() {
            l.as_object_mut().map(|o| o.remove("shapes"));
        }
        println!("{}", serde_json::to_string_pretty(&cur)?);
    } else {
        print!("{}", show_text(&cur));
    }
    Ok(())
}

/// 量一遍：一行数。给了 `before` 就写"原来 → 现在"。
struct Measured {
    lufs: f64,
    bright_hz: f64,
    attack_ms: f64,
    stereo_pct: f64,
    dies: Option<f64>,
    says: Vec<String>,
}

fn measure(spec: &str, pitch: Option<u8>) -> Result<Measured> {
    let r = synth_check::check(spec, &Default::default(), pitch, 120.0, 8.0).map_err(|e| anyhow!(e))?;
    Ok(Measured { lufs: r.basic.lufs, bright_hz: r.brightness.hz, attack_ms: r.basic.attack_ms, stereo_pct: r.stereo_pct, dies: r.dies_seconds, says: r.says })
}

/// 按住的这个音里，人听得出差别吗：响度 1 dB、亮度 5%、起音慢了（快了）四分之一又不止 5 毫秒、宽度 5 个百分点，一样都没到就是听不出。
/// 同一件量两遍一个数都不差（渲染是确定的），所以数变了就是真变了——只是可能小得听不见。
fn heard(a: &Measured, b: &Measured) -> bool {
    (a.lufs - b.lufs).abs() >= 1.0
        || (b.bright_hz / a.bright_hz.max(1.0)).ln().abs() >= 0.05
        || ((a.attack_ms - b.attack_ms).abs() > 5.0 && (b.attack_ms / a.attack_ms.max(0.1)).ln().abs() >= 0.22)
        || (a.stereo_pct - b.stereo_pct).abs() >= 5.0
        || a.dies.is_some() != b.dies.is_some()
        || matches!((a.dies, b.dies), (Some(a), Some(b)) if (b / a.max(0.01)).ln().abs() >= 0.2)
}

fn measured(spec: &str, before: Option<&Measured>, pitch: Option<u8>) -> Result<String> {
    let now = measure(spec, pitch)?;
    let pair = |a: Option<f64>, b: f64, unit: &str, digits: usize| match a {
        Some(a) if (a - b).abs() > 0.5 * 10f64.powi(-(digits as i32)) => format!("{a:.digits$} → {b:.digits$}{unit}"),
        _ => format!("{b:.digits$}{unit}"),
    };
    let dies = |d: Option<f64>| d.map_or("holds".to_string(), |s| format!("dies away in {s:.1} s"));
    let mut out = format!(
        "measured (a note held 8 beats): loudness {} · brightness {} · attack {} · width {} · {}\n",
        pair(before.map(|b| b.lufs), now.lufs, " LUFS", 1),
        pair(before.map(|b| b.bright_hz), now.bright_hz, " Hz", 0),
        pair(before.map(|b| b.attack_ms), now.attack_ms, " ms", 0),
        pair(before.map(|b| b.stereo_pct), now.stereo_pct, "%", 0),
        match before {
            Some(b) if dies(b.dies) != dies(now.dies) => format!("{} → {}", dies(b.dies), dies(now.dies)),
            _ => dies(now.dies),
        }
    );
    if before.is_some_and(|b| !heard(b, &now)) {
        out += "  ! nothing here moved enough to be heard in this held note: it may show in the attack, over time, at another velocity or key, or wait for the wheel, the pressure or a macro - or the change reaches nothing\n";
    }
    for s in now.says.iter().filter(|s| s.starts_with('!')) {
        out += &format!("  {s}\n");
    }
    Ok(out)
}

/// 一个效果器：`reverb`、`reverb(mix=0.3, decay_seconds=4)`，或者 JSON。
fn effect_of(text: &str) -> Result<Value> {
    let text = text.trim();
    if text.starts_with('{') {
        return serde_json::from_str(text).map_err(|e| anyhow!("an effect as JSON: {e}"));
    }
    let (kind, args) = match text.split_once('(') {
        Some((k, rest)) => (k.trim(), rest.trim_end_matches(')')),
        None => (text, ""),
    };
    if muser_core::effect_spec(kind).is_none() {
        bail!("'{kind}' is not an effect (see `muser effects`)");
    }
    let mut e = json!({ "type": kind });
    for a in args.split(',').map(str::trim).filter(|a| !a.is_empty()) {
        let (k, v) = a.split_once('=').ok_or_else(|| anyhow!("effect arguments are written name=value: '{a}'"))?;
        e[k.trim()] = value_of(v);
    }
    Ok(e)
}

fn value_of(text: &str) -> Value {
    serde_json::from_str(text.trim()).unwrap_or_else(|_| json!(text.trim()))
}

const KEYS: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

/// 移调落在哪个音阶上：`minor`（从弹的那个键数起）、`minor@A`（A 小调）、`[0,3,7]@C`、整个写出来的 JSON。
fn snap_of(text: &str) -> Result<Value> {
    if matches!(text, "off" | "none") {
        return Ok(Value::Null);
    }
    if text.starts_with('{') {
        return Ok(value_of(text));
    }
    let (scale, root) = text.split_once('@').map_or((text, None), |(s, r)| (s, Some(r)));
    let notes = match ys::SCALES.iter().find(|s| s.0 == scale) {
        Some(s) => json!(s.1),
        None => Some(value_of(scale)).filter(Value::is_array).ok_or_else(|| {
            anyhow!(
                "snap={text}: a scale ({}), a list of semitones like [0,3,7], or off; @A behind it counts from A instead of the key played",
                ys::SCALES.iter().map(|s| s.0).collect::<Vec<_>>().join(", ")
            )
        })?,
    };
    let mut snap = json!({ "notes": notes });
    if let Some(r) = root {
        let sharp = match r.trim() {
            "Db" => "C#",
            "Eb" => "D#",
            "Gb" => "F#",
            "Ab" => "G#",
            "Bb" => "A#",
            r => r,
        };
        snap["root"] =
            json!(KEYS.iter().position(|k| k.eq_ignore_ascii_case(sharp)).ok_or_else(|| anyhow!("snap={text}: '{r}' is not a note (C, C#, Db … B)"))?);
    }
    Ok(snap)
}

/// 路径的一节：`osc1` → ("osc", 第 0 个)；`filter` → ("filter", 没有)。
fn step(seg: &str) -> (&str, Option<usize>) {
    let cut = seg.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    match seg[cut..].parse::<usize>() {
        Ok(n) if cut > 0 && n >= 1 => (&seg[..cut], Some(n - 1)),
        _ => (seg, None),
    }
}

/// 顺着路径走到要改的那一格（最后一节可以是还没有的字段：有没有这个字段，存的时候引擎说）。
fn walk<'a>(root: &'a mut Value, path: &str) -> Result<&'a mut Value> {
    let mut at = root;
    let segs: Vec<&str> = path.split('.').collect();
    for (n, seg) in segs.iter().enumerate() {
        let (name, index) = step(seg);
        let last = n + 1 == segs.len();
        // `osc1` 这样的：名字是一个列表才当成第几个
        let (key, index) = if index.is_some() && at.get(name).is_some_and(Value::is_array) { (name, index) } else { (*seg, None) };
        if at.get(key).is_none() && !(last && at.is_object()) {
            let have = at.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>().join(", ")).unwrap_or_default();
            bail!("'{path}': there is no '{key}' here (there are: {have})");
        }
        at = &mut at[key];
        if let Some(i) = index {
            let len = at.as_array().map_or(0, Vec::len);
            at = at.get_mut(i).ok_or_else(|| anyhow!("'{path}': there are {len} of '{name}'"))?;
        }
    }
    Ok(at)
}

/// `--try`：不存，只把原来的和改过的弹同一小段、调到一样响，写成两个 wav 给人挑。
fn try_out(state: &ed::State, spec: &str, cur: &Value, said: &str, dir: &Path, before: Option<&Measured>, pitch: Option<u8>) -> Result<()> {
    let tried = ed::instrument_of(state, &body_of(cur)).map_err(|e| anyhow!("{e}"))?;
    let files = [cur["path"].as_str().unwrap_or(""), tried.trim_start_matches("yinse:")].map(Path::new);
    let (takes, loud) = muser_engine::synth_explore::side_by_side(files, cur["kind"].as_str().unwrap_or("")).map_err(|e| anyhow!("{e}"))?;
    std::fs::create_dir_all(dir)?;
    println!("{spec}: {said} - tried, not saved. The same phrase, equally loud (as they are: {:.1} and {:.1} LUFS):", loud[0], loud[1]);
    for (y, name) in takes.iter().zip(["A-now.wav", "B-tried.wav"]) {
        let file = dir.join(name);
        std::fs::write(&file, crate::voice::wav_bytes(&crate::poly::pcm16(y), 48_000, 2))?;
        println!("  {}", file.display());
    }
    if let Some(b) = before {
        print!("{}", measured(&tried, Some(b), pitch)?);
    }
    println!("Let the person listen and choose; the same command without --try keeps it.");
    Ok(())
}

/// `muser yinse set`
pub fn set(instrument: &str, sets: &[String], project: Option<&str>, no_check: bool, pitch: Option<u8>, attempt: Option<&Path>) -> Result<()> {
    let state = ed::state_for(project);
    let spec = spec_of(instrument);
    let mut cur = ed::open(&state, &spec).map_err(|e| anyhow!(e))?;
    if cur["editable"] != true && attempt.is_none() {
        bail!("{spec} is in a library. Make your own from it first: muser yinse new <name> --from {spec}");
    }
    if cur["rack"].is_object() || cur["drum"].is_object() {
        if attempt.is_some() {
            bail!("--try is for wavetable synths; {spec} is a rack or a drum machine");
        }
        return set_other(&state, &spec, cur, sets, no_check, pitch);
    }
    if !cur["stack"].is_array() {
        bail!("{spec} is not a wavetable synth, a rack or a drum machine");
    }
    let before = if no_check { None } else { measure(&spec, pitch).ok() };
    let mut said = Vec::new();
    for item in sets {
        let (lhs, op, rhs) = if let Some((l, r)) = item.split_once("+=") {
            (l, "+=", r)
        } else if let Some((l, r)) = item.split_once("-=") {
            (l, "-=", r)
        } else if let Some((l, r)) = item.split_once('=') {
            (l, "=", r)
        } else {
            bail!("'{item}': write name=value (also list+=item, list-=number)");
        };
        let (lhs, rhs) = (lhs.trim(), rhs.trim());
        let count = cur["stack"].as_array().map_or(1, Vec::len);
        // `layer2.` 开头的：只管那一层
        let (layer, path) = match lhs.split_once('.') {
            Some((head, rest)) if head.starts_with("layer") && head != "layers" => {
                let n = head[5..]
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=count).contains(n))
                    .ok_or_else(|| anyhow!("'{lhs}': this instrument has {count} layer(s)"))?;
                (Some(n - 1), rest)
            }
            _ => (None, lhs),
        };
        let first = path.split('.').next().unwrap_or("");
        let layers = || layer.map_or(0..count, |l| l..l + 1);
        // 整件的东西
        if layer.is_none() && (path == "arp" || path.starts_with("arp.")) {
            // 琶音器 / 音序：一层的写在那一层里，几层的写在最外面。`arp=off` 拿掉，`arp.mode=up`、`arp.steps=[1,0,0.6,1]` 改它（没有就先开一个）
            let home = if count > 1 { &mut cur["arp"] } else { &mut cur["stack"][0]["patch"]["arp"] };
            if path == "arp" {
                *home = if matches!(rhs, "off" | "none" | "null") {
                    Value::Null
                } else {
                    serde_json::from_str(rhs).map_err(|e| anyhow!("arp as JSON, or arp=off ({e})"))?
                };
            } else {
                if !home.is_object() {
                    *home = serde_json::to_value(muser_engine::arp::ArpSetup::default())?;
                }
                arp_set(home, &path[4..], rhs)?;
            }
        } else if layer.is_none() && path == "splice" {
            // 几层按时间接起来；写得对不对由存盘前那一遍读来查
            if count < 2 {
                bail!("splice plays layers one after another: add a second layer first (layers+=<instrument>)");
            }
            cur["splice"] = if matches!(rhs, "off" | "none" | "null") {
                Value::Null
            } else {
                serde_json::from_str(rhs)
                    .map_err(|e| anyhow!("splice as JSON, {{\"steps\":[{{\"layer\":1,\"seconds\":0.1,\"fade\":0.1}},{{\"layer\":2}}]}}, or splice=off ({e})"))?
            };
        } else if layer.is_none() && first == "vector" {
            // 几层各占一个角，一个点在中间走
            if count < 2 {
                bail!("vector moves between layers: add a second layer first (layers+=<instrument>)");
            }
            if let Some(k) = path.strip_prefix("vector.") {
                if !cur["vector"].is_object() {
                    cur["vector"] = serde_json::to_value(muser_engine::vector::Vector::default())?;
                }
                cur["vector"][k] = value_of(rhs);
            } else {
                cur["vector"] = match rhs {
                    "off" | "none" | "null" => Value::Null,
                    r if r.starts_with('{') => serde_json::from_str(r).map_err(|e| anyhow!("vector as JSON, {{\"path\":\"circle\",\"beats\":4}} ({e})"))?,
                    r => json!({ "path": r }),
                };
            }
        } else if path == "moves" {
            // 现成的动法：没说哪层就是每一层都接上
            if op != "+=" {
                bail!("moves+=<name> wires one in; what it added is then an LFO and modulations: lfo-=1, mod-=1");
            }
            for l in layers() {
                let did = muser_engine::moves::add(&mut cur["stack"][l]["patch"], rhs).map_err(|e| anyhow!("{e}"))?;
                println!("{rhs}{}: {did}", if count > 1 { format!(" in layer {}", l + 1) } else { String::new() });
            }
        } else if layer.is_none() && path == "kind" {
            // 做什么用的：一层的写在那一层里，几层的写在最外面
            if !ys::KINDS.contains(&rhs) {
                bail!("kind is one of: {}", ys::KINDS.join(", "));
            }
            cur["kind"] = json!(rhs);
            if count == 1 {
                cur["stack"][0]["patch"]["kind"] = json!(rhs);
            }
        } else if layer.is_none() && matches!(path, "zh" | "description") {
            cur[path] = json!(rhs);
        } else if layer.is_none() && path == "range" {
            cur["range"] = value_of(rhs);
        } else if layer.is_none() && path == "level_db" && count > 1 {
            cur["level_db"] = value_of(rhs);
        } else if path == "layers" {
            match op {
                "+=" => {
                    if count >= 4 {
                        bail!("four layers at most");
                    }
                    let from = spec_of(rhs);
                    let other = ed::open(&state, &from).map_err(|e| anyhow!(e))?;
                    let mut l = other["stack"][0].clone();
                    l["base"] = if other["stack"].as_array().map_or(0, Vec::len) == 1 { json!(from) } else { other["stack"][0]["base"].clone() };
                    // 几层的音色，整件的音量写在最外面：带进这一层，不然和它单独响的时候不一样大
                    let gain = other["level_db"].as_f64().unwrap_or(0.0) + l["gain_db"].as_f64().unwrap_or(0.0);
                    for (k, v) in [
                        ("gain_db", json!(gain)),
                        ("transpose", json!(0)),
                        ("keys", json!([0, 127])),
                        ("velocities", json!([0.0, 1.0])),
                        ("send", json!(0.0)),
                        ("send_pre", json!(false)),
                    ] {
                        l[k] = v;
                    }
                    cur["stack"].as_array_mut().expect("a stack").push(l);
                }
                "-=" => {
                    let n = rhs
                        .parse::<usize>()
                        .ok()
                        .filter(|n| (1..=count).contains(n) && count > 1)
                        .ok_or_else(|| anyhow!("layers-={rhs}: which layer (1 … {count}); the last one stays"))?;
                    cur["stack"].as_array_mut().expect("a stack").remove(n - 1);
                    ed::splice_without(&mut cur["splice"], n - 1);
                    if count == 2 {
                        cur["vector"] = Value::Null;
                    }
                }
                _ => bail!("layers+=<instrument> adds a layer, layers-=<number> takes one away"),
            }
        } else if matches!(first, "gain_db" | "transpose" | "keys" | "velocities" | "send" | "send_pre") && (count > 1 || layer.is_some()) {
            // 层的那一条
            let l = layer.ok_or_else(|| anyhow!("'{lhs}': say which layer: layer1.{path}"))?;
            cur["stack"][l][path] = value_of(rhs);
        } else if matches!(step(first).0, "common" | "aux" | "effects") {
            // 三串效果器：这一层的（effects）、公共的（common）、辅助的（aux）
            let (list_name, index) = step(first);
            let targets: Vec<&mut Value> = match list_name {
                "effects" => {
                    let which: Vec<usize> = layer.map_or(vec![0], |l| vec![l]);
                    cur["stack"]
                        .as_array_mut()
                        .expect("a stack")
                        .iter_mut()
                        .enumerate()
                        .filter(|(i, _)| which.contains(i))
                        .map(|(_, l)| &mut l["patch"]["effects"])
                        .collect()
                }
                other => vec![&mut cur[other]],
            };
            for list in targets {
                if !list.is_array() {
                    *list = json!([]);
                }
                let len = list.as_array().map_or(0, Vec::len);
                match (op, index, path.split_once('.')) {
                    ("+=", None, None) => list.as_array_mut().expect("a list").push(effect_of(rhs)?),
                    ("-=", None, None) => {
                        let n = rhs.parse::<usize>().ok().filter(|n| (1..=len).contains(n)).ok_or_else(|| anyhow!("{lhs}-={rhs}: which one (1 … {len})"))?;
                        list.as_array_mut().expect("a list").remove(n - 1);
                    }
                    ("=", None, None) => *list = if rhs == "none" || rhs == "[]" { json!([]) } else { json!([effect_of(rhs)?]) },
                    ("=", Some(i), Some((_, field))) => {
                        let e = list.get_mut(i).ok_or_else(|| anyhow!("'{lhs}': there are {len} effect(s) in '{list_name}'"))?;
                        let kind = e["type"].as_str().unwrap_or("").to_string();
                        if field != "bypass" && muser_core::effect_spec(&kind).is_some_and(|s| !s.params.iter().any(|p| p.name == field)) {
                            let names: Vec<&str> = muser_core::effect_spec(&kind).map(|s| s.params.iter().map(|p| p.name).collect()).unwrap_or_default();
                            bail!("'{lhs}': {kind} has no '{field}' (it has: {})", names.join(", "));
                        }
                        e[field] = value_of(rhs);
                    }
                    ("=", Some(i), None) => *list.get_mut(i).ok_or_else(|| anyhow!("'{lhs}': there are {len} effect(s) in '{list_name}'"))? = effect_of(rhs)?,
                    _ => bail!("'{item}': {list_name}+=reverb(mix=0.3) adds one, {list_name}-=1 takes the first away, {list_name}1.mix=0.4 changes it"),
                }
            }
        } else {
            // 层里的东西：大旋钮、宏、振荡器、滤波器、包络、LFO、调制 …
            // 大旋钮和宏：没说哪层就是每一层；别的（振荡器、滤波器 …）：没说哪层就是第一层
            let knob = ys::PLAY.iter().any(|k| k.0 == path) || path.strip_prefix("play.").is_some_and(|k| ys::PLAY.iter().any(|p| p.0 == k));
            let is_macro = |l: usize| cur["stack"][l]["patch"]["macros"].as_array().is_some_and(|m| m.iter().any(|m| m["name"] == path));
            let targets: Vec<usize> = if knob {
                layers().collect()
            } else if op == "=" && layers().any(is_macro) {
                layers().filter(|l| is_macro(*l)).collect()
            } else {
                vec![layer.unwrap_or(0)]
            };
            for l in targets {
                let p = &mut cur["stack"][l]["patch"];
                // 没合并过、没叠过波表的文件里没有这两格：先放上
                if let Some((osc, what)) = [".join", ".drift"].iter().find_map(|w| path.split_once(&format!("{w}.")).map(|(o, _)| (o, *w))) {
                    let at = walk(p, &format!("{osc}{w}", w = what))?;
                    if !at.is_object() {
                        *at = if what == ".join" {
                            serde_json::to_value(ys::Join::default())?
                        } else {
                            serde_json::to_value(muser_engine::drift::Drift::default())?
                        };
                    }
                }
                // 第四个往后的包络：第一次写它的一样东西，就有了
                if let Some(k) = path.strip_prefix("env.").and_then(|r| r.split_once('.')).map(|r| r.0).filter(|k| ["env4", "env5", "env6"].contains(k)) {
                    if !p["env"][k].is_object() {
                        p["env"][k] = serde_json::to_value(ys::Env::default())?;
                    }
                }
                let macro_at = p["macros"].as_array().and_then(|m| m.iter().position(|m| m["name"] == path));
                if let (Some(i), "=") = (macro_at, op) {
                    p["macros"][i]["value"] = value_of(rhs);
                } else if ys::PLAY.iter().any(|k| k.0 == path) || path.strip_prefix("play.").is_some_and(|k| ys::PLAY.iter().any(|p| p.0 == k)) {
                    let k = path.strip_prefix("play.").unwrap_or(path);
                    if !p["play"].is_object() {
                        p["play"] = json!({});
                    }
                    p["play"][k] = value_of(rhs);
                } else if op == "=" {
                    // 表：`osc1.table=saw`、`osc1.table=yinse:wavetable/akwf/epiano` 给这个振荡器一张自己的表
                    if let Some(osc) = path.strip_suffix(".table") {
                        let n = step(osc).1.ok_or_else(|| anyhow!("'{lhs}': osc1.table … osc4.table"))?;
                        let key = format!("t{}", n + 1);
                        p["tables"][&key] = value_of(rhs);
                        *walk(p, &format!("{osc}.table"))? = json!(key);
                    } else if path.ends_with(".blend") && matches!(rhs, "off" | "none") {
                        *walk(p, path)? = Value::Null;
                    } else if path.ends_with(".snap") {
                        *walk(p, path)? = snap_of(rhs)?;
                    } else {
                        *walk(p, path)? = value_of(rhs);
                    }
                } else {
                    let list = walk(p, path)?;
                    let len = list.as_array().ok_or_else(|| anyhow!("'{lhs}' is not a list (lists: osc, lfo, mod, macros, effects)"))?.len();
                    if op == "-=" {
                        let n = rhs.parse::<usize>().ok().filter(|n| (1..=len).contains(n)).ok_or_else(|| anyhow!("{lhs}-={rhs}: which one (1 … {len})"))?;
                        list.as_array_mut().expect("a list").remove(n - 1);
                    } else {
                        let item = match path {
                            // 一条调制：`mod+=lfo1>filter.cutoff*0.5`
                            "mod" if !rhs.starts_with('{') => {
                                let (source, rest) = rhs
                                    .split_once('>')
                                    .ok_or_else(|| anyhow!("a modulation is written source>target*amount, e.g. mod+=lfo1>filter.cutoff*0.5"))?;
                                // 后面还可以跟 `,via=pressure`、`,curve=0.5`
                                let mut parts = rest.split(',');
                                let rest = parts.next().unwrap_or("");
                                let (target, amount) = rest.split_once('*').unwrap_or((rest, "1"));
                                let mut m = json!({ "source": source.trim(), "target": target.trim(), "amount": value_of(amount) });
                                for p in parts {
                                    match p.split_once('=').map(|(k, v)| (k.trim(), v.trim())) {
                                        Some(("via", v)) => m["via"] = json!(v),
                                        Some(("curve", v)) => m["curve"] = value_of(v),
                                        _ => bail!("'{p}': after the amount a modulation takes via=<source> and curve=<-1 … 1>"),
                                    }
                                }
                                m
                            }
                            "macros" if !rhs.starts_with('{') => json!({ "name": rhs, "value": 0.0 }),
                            // 一个 LFO：`lfo+=sine@0.2`（每秒几圈）
                            "lfo" if !rhs.starts_with('{') => {
                                let (shape, rate) = rhs.split_once('@').unwrap_or((rhs, "1"));
                                json!({ "shape": shape.trim(), "rate": value_of(rate) })
                            }
                            "osc" if rhs == "copy" => list[0].clone(),
                            // 往上叠一张波表：`osc1.drift.tables+=square`
                            _ if path.ends_with(".drift.tables") => value_of(rhs),
                            _ => serde_json::from_str(rhs).map_err(|e| anyhow!("'{item}': the item as JSON ({e})"))?,
                        };
                        list.as_array_mut().expect("a list").push(item);
                    }
                }
            }
        }
        said.push(format!("{lhs} {op} {rhs}"));
    }
    // 混合的一边写成一件乐器的（`{"from":"yinse:…","note":57}`）：先把那个音录下来
    for o in cur["stack"].as_array_mut().into_iter().flatten().filter_map(|l| l["patch"]["osc"].as_array_mut()).flatten() {
        for side in ["/blend/a", "/blend/b"] {
            let Some(s) = o.pointer_mut(side).and_then(Value::as_object_mut) else { continue };
            let Some(from) = s.remove("from") else { continue };
            let note = s.remove("note").and_then(|n| n.as_i64()).unwrap_or(57);
            let from = from.as_str().unwrap_or("");
            // 内置的乐器（`epiano.dx` 这样的）名字照写
            let from = if muser_engine::instrument::describe(from).is_some() { from.to_string() } else { spec_of(from) };
            let made = ed::bounce(&state, &spec, &from, note).map_err(|e| anyhow!("{e}"))?;
            s.insert("wav".into(), made["path"].clone());
            s.entry("root").or_insert(json!(note));
        }
    }
    if let Some(dir) = attempt {
        return try_out(&state, &spec, &cur, &said.join("; "), dir, before.as_ref(), pitch);
    }
    ed::save(&state, &body_of(&cur)).map_err(|e| anyhow!("not saved: {e}"))?;
    println!("{spec}: {}", said.join("; "));
    print!("{}", show_text(&ed::open(&state, &spec).map_err(|e| anyhow!(e))?));
    if !no_check {
        print!("{}", measured(&spec, before.as_ref(), pitch)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scale_is_written_by_name() {
        assert_eq!(snap_of("minor@A").unwrap(), json!({ "notes": [0, 2, 3, 5, 7, 8, 10], "root": 9 }));
        assert_eq!(snap_of("[0,7]@Bb").unwrap(), json!({ "notes": [0, 7], "root": 10 }));
        assert_eq!((snap_of("fifths").unwrap(), snap_of("off").unwrap()), (json!({ "notes": [0, 7] }), Value::Null));
        assert!(snap_of("blues").is_err() && snap_of("minor@H").is_err());
    }
}
