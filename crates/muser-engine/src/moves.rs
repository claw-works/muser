//! 现成的动法：一个名字就是一条 LFO 和几条调制，接进一件音色里。接完就是普通的 LFO 和调制，照样能改、能删。

use serde_json::{json, Value};

use crate::yinse_synth::{Lfo, MAX_OSC};

/// 有哪些：(名字, 说明)。
pub const MOVES: &[(&str, &str)] = &[
    ("breathe", "the brightness rises and falls, slowly"),
    ("open", "each note begins narrow and dark and opens up"),
    ("swirl", "left and right turn around each other"),
    ("hollow", "a second copy slides through the first: hollows travel through the sound"),
    ("sway", "wide, narrow, wide, over eight beats"),
    ("pump", "ducks on every beat and comes back, like a compressor keyed by the kick"),
];

/// 把一个动法接进 `patch`（一层的 JSON，默认值可以不写）。返回做了什么；接不了就说为什么，`patch` 不动。
pub fn add(patch: &mut Value, name: &str) -> Result<String, String> {
    if !patch.get("osc").and_then(Value::as_array).is_some_and(|o| !o.is_empty() && o.iter().all(Value::is_object))
        || !patch.get("filter").is_none_or(|f| f.is_object() || f.is_null())
    {
        return Err("not a wavetable synth's patch (it has no oscillators)".into());
    }
    let mut p = patch.clone();
    let mut said = Vec::new();
    let oscs = p["osc"].as_array().map_or(0, Vec::len);
    let (lfo, mods): (Value, Vec<(String, f64)>) = match name {
        "breathe" => (json!({ "rate": 0.15, "retrigger": false }), vec![("filter.cutoff".into(), 1.5)]),
        "open" => (
            json!({ "shape": [[0, 1], [0.3, 0.45], [1, 0]], "rate": 0.4, "once": true, "bipolar": false }),
            vec![("width".into(), -1.0), ("filter.cutoff".into(), -2.0)],
        ),
        "swirl" => {
            let each = |k: &str, x: f64| (1..=oscs).map(|n| (format!("osc{n}.{k}"), x)).collect::<Vec<_>>();
            (json!({ "rate": 0.25, "retrigger": false }), [each("stereo", 0.2), each("pan", 0.25)].concat())
        }
        "hollow" => {
            let copy = oscs + 1;
            if oscs == MAX_OSC {
                return Err(format!("hollow adds a copy of oscillator 1, and there are {MAX_OSC} already: take one out first"));
            }
            if p["osc"][0]["sample"].is_object() && !p["osc"][0]["blend"].is_object() {
                return Err("hollow slides the phase of a wave, and oscillator 1 plays a recording".into());
            }
            (json!({ "shape": "triangle", "rate": 0.1, "retrigger": false }), vec![(format!("osc{copy}.phase"), 0.5)])
        }
        "sway" => (json!({ "shape": "triangle", "beats": 8, "retrigger": false }), vec![("width".into(), 0.7)]),
        "pump" => (
            json!({ "shape": [[0, 1], [0.12, 0.9], [0.6, 0], [1, 0]], "beats": 1, "retrigger": false, "bipolar": false }),
            vec![("level".into(), -0.85), ("filter.cutoff".into(), -0.7)],
        ),
        _ => return Err(format!("no movement '{name}' (there are: {})", MOVES.iter().map(|m| m.0).collect::<Vec<_>>().join(", "))),
    };
    let lfo = serde_json::from_value::<Lfo>(lfo).and_then(serde_json::to_value).map_err(|e| e.to_string())?;
    let same = |l: &Value| serde_json::from_value::<Lfo>(l.clone()).and_then(serde_json::to_value).is_ok_and(|l| l == lfo);
    let list = |p: &mut Value, k: &str| -> Vec<Value> { p[k].as_array().cloned().unwrap_or_default() };
    let mut lfos = list(&mut p, "lfo");
    let mut wires = list(&mut p, "mod");
    if let Some(i) = lfos.iter().position(same) {
        let from = format!("lfo{}", i + 1);
        // hollow 每次都另加一个振荡器，所以只看管的是哪种东西
        let kind = |t: &str| t.rsplit('.').next().unwrap_or("").to_string();
        if wires.iter().any(|m| m["source"] == from.as_str() && m["target"].as_str().map(kind) == Some(kind(&mods[0].0))) {
            return Err(format!("'{name}' is in already ({from})"));
        }
    }
    if lfos.len() >= crate::yinse_synth::MAX_LFO {
        return Err(format!("'{name}' needs an LFO and all {} are taken: remove one first", crate::yinse_synth::MAX_LFO));
    }

    // 要动的东西得先有：低通、两边、第二个一样的振荡器
    if mods.iter().any(|m| m.0 == "filter.cutoff") {
        let (model, cutoff) = (p["filter"]["model"].as_str().unwrap_or("off").to_string(), p["filter"]["cutoff"].as_f64().unwrap_or(20_000.0));
        if model == "off" {
            p["filter"]["model"] = json!("lp12");
            p["filter"]["cutoff"] = json!(2000.0);
            said.push("a low-pass filter at 2000 Hz".to_string());
        } else if model.starts_with("lp") && cutoff > 9000.0 {
            p["filter"]["cutoff"] = json!(2500.0);
            said.push("the filter down from where it cut nothing to 2500 Hz".to_string());
        }
    }
    if mods.iter().any(|m| m.0 == "width") {
        let n = |v: &Value| v.as_f64().unwrap_or(0.0);
        let wide = |o: &Value| {
            n(&o["stereo"]) != 0.0
                || n(&o["pan"]) != 0.0
                || o["sample"].is_object()
                || (n(&o["unison"]["voices"]) > 1.0 && o["unison"]["spread"].as_f64() != Some(0.0))
        };
        let list = p["osc"].as_array_mut().ok_or("no oscillators")?;
        if !list.iter().any(wide) {
            for o in list {
                o["stereo"] = json!(0.2);
            }
            said.push("left and right 0.2 of a cycle apart (it was mono)".to_string());
        }
    }
    if name == "hollow" {
        let list = p["osc"].as_array_mut().filter(|l| !l.is_empty()).ok_or("no oscillators")?;
        // 没写 `by` 的是"下一个"，多出一个以后指的就变了：原来指着谁，写明白
        for (i, o) in list.iter_mut().enumerate().filter(|_| oscs > 1) {
            if o["by"].as_u64().unwrap_or(0) == 0 {
                o["by"] = json!((i + 1) % oscs + 1);
            }
        }
        if oscs == 1 && list[0]["by"].as_u64().unwrap_or(0) == 0 {
            // 只有一个的时候没有"另一个"，这几样写了也没用；多出一个就会用上，先关掉
            for (k, v) in [("fm", json!(0.0)), ("am", json!(0.0)), ("ring", json!(0.0)), ("sync", json!(false))] {
                list[0][k] = v;
            }
        }
        let level = list[0]["level"].as_f64().unwrap_or(0.0) * 0.7;
        list[0]["level"] = json!(level);
        // 两个各从随机的相位起，每个音镂空的地方就不一样，和弦里互相抹平；齐奏的不动它（一起起音会"噗"一下）
        if list[0]["unison"]["voices"].as_u64().unwrap_or(1) == 1 {
            list[0]["random_phase"] = json!(0.0);
        }
        list.push(list[0].clone());
        said.push(format!("oscillator {}, a copy of the first", oscs + 1));
    }

    lfos.push(lfo);
    let from = format!("lfo{}", lfos.len());
    said.push(format!("{from} > {}", mods.iter().map(|(t, x)| format!("{t} {x}")).collect::<Vec<_>>().join(", ")));
    wires.extend(mods.iter().map(|(t, x)| json!({ "source": from, "target": t, "amount": x })));
    p["lfo"] = json!(lfos);
    p["mod"] = json!(wires);
    *patch = p;
    Ok(said.join("; "))
}
