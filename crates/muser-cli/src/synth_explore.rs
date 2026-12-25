//! `muser yinse explore`：随机拼几百件合成器音色，挑出彼此最不一样的十几件，每件一个音色文件和一段试听。做法在 `muser_engine::synth_explore`。
//! 编辑页的"探索"也是跑这个命令：几百件试过的音色占的内存，跑完就还回去了。

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};
use muser_engine::{synth_explore as ex, yinse_synth as ys};
use serde_json::{json, Value};

use crate::synth_edit as ed;

/// 几个线程一起做（顺序不变）。
fn spread<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from).saturating_sub(1).clamp(1, 8);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut out: Vec<(usize, T)> = std::thread::scope(|s| {
        let jobs: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= n {
                            return mine;
                        }
                        mine.push((i, f(i)));
                    }
                })
            })
            .collect();
        jobs.into_iter().flat_map(|j| j.join().expect("explore thread")).collect()
    });
    out.sort_by_key(|x| x.0);
    out.into_iter().map(|x| x.1).collect()
}

/// 另一个爹妈：一半的时候有。
fn dice_pick<'a>(d: &mut ex::Dice, list: &'a [Value]) -> Option<&'a Value> {
    d.chance(0.5).then(|| d.pick(list))
}

/// 一件音色的全部（放到四角里用）：只有一层的才行。
pub fn whole(spec: &str) -> Result<Value> {
    let rel = rel(spec)?;
    let inst = ys::load(&rel).map_err(|e| anyhow!(e))?;
    if inst.layers.len() != 1 {
        bail!("{spec} has {} layers itself: only single-layer sounds go into a corner", inst.layers.len());
    }
    let mut v = ys::layer_values(inst).swap_remove(0);
    v["kind"] = json!(kind_of(&rel));
    Ok(v)
}

/// 做什么用的（`kind`）：自己的文件里没写，就看它基于的那一件。
fn kind_of(rel: &str) -> Option<String> {
    let mut rel = rel.to_string();
    for _ in 0..8 {
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(muser_engine::modal::resolve(&rel)).ok()?).ok()?;
        if let Some(k) = doc["kind"].as_str() {
            return Some(k.to_string());
        }
        rel = doc["base"].as_str()?.strip_prefix("yinse:")?.to_string();
    }
    None
}

fn rel(spec: &str) -> Result<String> {
    // 一个文件的路径也行
    let path = Path::new(spec);
    let spec = if path.is_file() { format!("yinse:{}", std::path::absolute(path)?.display()) } else { crate::synth_cmd::spec_of(spec) };
    let rel = ed::rel_of(&spec).map_err(|e| anyhow!(e))?;
    if !ys::is_synth(rel) {
        bail!("{spec}: only wavetable synth instruments can be used here");
    }
    Ok(rel.to_string())
}

/// 爹妈：一件合成器音色（几层的取第一层）。
fn parent(spec: &str) -> Result<Value> {
    let mut v = ys::layer_values(ys::load(&rel(spec)?).map_err(|e| anyhow!(e))?).swap_remove(0);
    for k in ["arp", "zh", "description", "source", "license", "range"] {
        v.as_object_mut().map(|o| o.remove(k));
    }
    Ok(v)
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    kind: &str,
    count: usize,
    tries: usize,
    seed: Option<u64>,
    from: &[String],
    want: &[String],
    like: Option<&Path>,
    output: Option<PathBuf>,
    project: Option<&str>,
    as_json: bool,
) -> Result<()> {
    if !ex::KINDS.iter().any(|k| k.0 == kind) {
        bail!("--kind is one of: {}", ex::KINDS.iter().map(|k| k.0).collect::<Vec<_>>().join(", "));
    }
    let (count, tries) = (count.clamp(1, 48), tries.clamp(count.clamp(1, 48), 2000));
    let seed = seed.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64 % 1_000_000));
    let state = ed::state_for(project);
    let want: Vec<String> = want.iter().map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).collect();
    if let Some(w) = want.iter().find(|w| !ex::WANTS.contains(&w.as_str())) {
        bail!("--want '{w}': the words are {}", ex::WANTS.join(", "));
    }
    if like.is_some() && !(want.is_empty() && from.is_empty()) {
        bail!("--like looks for one sound by itself: without --want and --from");
    }
    let goal = like.map(ex::target).transpose().map_err(|e| anyhow!(e))?;
    let all = ed::list(&state);
    let of_kind = |list: &str| -> Vec<String> {
        let same =
            |k: &str| k == kind || (kind == "strange" && k == "fx") || (kind == "pluck" && matches!(k, "bell" | "keys")) || (kind == "tune" && k == "pluck");
        let is =
            |s: &&str| s.strip_prefix("yinse:").filter(|r| r.starts_with("synth/")).is_some_and(|r| like.is_some() || kind_of(r).is_some_and(|k| same(&k)));
        all[list].as_array().into_iter().flatten().filter_map(|i| i["spec"].as_str()).filter(is).map(str::to_string).collect()
    };
    let mut parents: Vec<Value> = Vec::new();
    for f in from {
        if f == "mine" {
            // 读不进来的（少了波表的）跳过
            let mine: Vec<Value> = of_kind("mine").iter().filter_map(|s| parent(s).ok()).collect();
            if mine.is_empty() {
                bail!("--from mine: there is no {kind} of your own yet (muser yinse list)");
            }
            parents.extend(mine);
        } else {
            parents.push(parent(f)?);
        }
    }
    let out = std::path::absolute(output.unwrap_or_else(|| PathBuf::from(format!("explore-{kind}-{seed}"))))?;
    if out.exists() {
        bail!("{} already exists (another --seed, or another folder with -o)", out.display());
    }
    let mut dice = ex::Dice::new(seed);
    let mut docs: Vec<Value> = if parents.is_empty() {
        let tables: Vec<String> = ed::wavetables(&state);
        (0..tries).map(|_| ex::random(kind, &mut dice, &tables)).collect()
    } else {
        // 几个爹妈轮着来，另一个从剩下的里挑
        (0..tries)
            .map(|n| {
                let other = (parents.len() > 1).then(|| &parents[(n + 1 + n / parents.len() % (parents.len() - 1)) % parents.len()]);
                ex::child(&parents[n % parents.len()], other, &mut dice)
            })
            .collect()
    };
    let tmp = out.join("tried");
    std::fs::create_dir_all(&tmp)?;
    let put = |file: &Path, doc: &Value, name: &str| -> Result<()> {
        let mut d = doc.clone();
        d["name"] = json!(name);
        d["format"] = json!(ys::FORMAT);
        Ok(std::fs::write(file, ed::file_text(&d))?)
    };
    let at = |i: usize| tmp.join(format!("{i}.yinse.json"));
    let try_all = |docs: &[Value], from: usize| {
        spread(docs.len() - from, |i| {
            let i = i + from;
            put(&at(i), &docs[i], "tried").ok()?;
            goal.as_ref().map_or_else(|| ex::look(&at(i), kind), |(_, key, hold)| ex::look_at(&at(i), *key, *hold))
        })
    };
    // 照着录音找：库里现成的也算进来，再在最近的几件附近变五代
    let mut names: Vec<String> = Vec::new();
    if goal.is_some() {
        for s in of_kind("library").into_iter().chain(of_kind("mine")) {
            if let Ok(p) = parent(&s) {
                docs.insert(names.len(), p);
                names.push(s);
            }
        }
    }
    let mut looks = try_all(&docs, 0);
    // 离录音多远（每个频带平均几分贝）；没录音就是离要的那几个词多远
    let off = |l: &ex::Look| goal.as_ref().map_or_else(|| l.misses(&want), |(t, ..)| l.far(t));
    let nearest = |looks: &[Option<ex::Look>]| -> Vec<usize> {
        let mut by: Vec<(usize, f64)> = looks.iter().enumerate().filter_map(|(i, l)| Some((i, off(l.as_ref()?)))).collect();
        by.sort_by(|a, b| a.1.total_cmp(&b.1));
        by.into_iter().map(|x| x.0).collect()
    };
    let steered = goal.is_some() || !want.is_empty();
    let already = names.iter().zip(&looks).filter_map(|(s, l)| Some((s.clone(), off(l.as_ref()?)))).min_by(|a, b| a.1.total_cmp(&b.1));
    // 要的那几个词：够数了就不用再变
    let enough = |looks: &[Option<ex::Look>]| goal.is_none() && looks.iter().flatten().filter(|l| off(l) < 0.05).count() >= count * 2;
    for _ in 0..if steered { 5 } else { 0 } {
        if enough(&looks) {
            break;
        }
        let best: Vec<Value> = nearest(&looks).into_iter().take(8).map(|i| docs[i].clone()).collect();
        if best.is_empty() {
            break;
        }
        let from = docs.len();
        for n in 0..tries / 2 {
            let other = dice_pick(&mut dice, &best);
            docs.push(ex::child(&best[n % best.len()], other, &mut dice));
        }
        looks.extend(try_all(&docs, from));
    }
    let known: Vec<ex::Look> = parents
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let f = tmp.join(format!("p{i}.yinse.json"));
            put(&f, p, "parent").ok().and_then(|()| ex::look(&f, kind))
        })
        .collect();
    let order = nearest(&looks);
    let picks = if goal.is_some() {
        // 一件一件由近到远，几乎一样的只留一件
        let mut out: Vec<usize> = Vec::new();
        for i in order {
            let new = out.iter().all(|o| looks[*o].as_ref().zip(looks[i].as_ref()).is_none_or(|(a, b)| a.far(b) > 0.7));
            if new && out.len() < count {
                out.push(i);
            }
        }
        out
    } else if want.is_empty() {
        ex::choose(&looks, &known, count, kind)
    } else {
        // 最接近要求的里面（比要的多一倍；做到了的全算），再挑最不像的
        let good = order.iter().filter(|i| looks[**i].as_ref().is_some_and(|l| off(l) < 0.05)).count().max(count * 2);
        let keep: std::collections::BTreeSet<usize> = order.into_iter().take(good).collect();
        let some: Vec<Option<ex::Look>> = looks.iter().enumerate().map(|(i, l)| l.as_ref().filter(|_| keep.contains(&i)).cloned()).collect();
        // 点名要没有音高的，就不限它们的数
        ex::choose(&some, &known, count, if want.iter().any(|w| w == "unpitched" || w == "bell-like") { "strange" } else { kind })
    };
    let list: Vec<Result<Value>> = spread(picks.len(), |n| {
        let (id, look) = (format!("{:02}", n + 1), looks[picks[n]].as_ref().ok_or_else(|| anyhow!("not measured"))?);
        let mut doc = docs[picks[n]].clone();
        let (recipe, tags) = (ex::recipe(&doc), look.tags());
        doc["level_db"] = json!(doc["level_db"].as_f64().unwrap_or(0.0) + look.level_db());
        doc["kind"] = json!(match kind {
            "strange" => "fx",
            "tune" => "pluck",
            k => k,
        });
        doc["description"] = json!(format!("{recipe} ({}; found by muser yinse explore)", tags.join(", ")));
        let file = out.join(&id).join(format!("explore-{id}.yinse.json"));
        std::fs::create_dir_all(out.join(&id))?;
        put(&file, &doc, &format!("explore-{id}"))?;
        let y = ex::phrase(&file, kind).map_err(|e| anyhow!(e))?;
        let wav = out.join(format!("{id}.wav"));
        std::fs::write(&wav, crate::voice::wav_bytes(&crate::poly::pcm16(&y), 48_000, 2))?;
        let mut p = json!({ "id": id, "recipe": recipe, "tags": tags, "file": file.display().to_string(), "wav": wav.display().to_string(),
            "brightness_hz": look.brightness_hz.round(), "attack_ms": (look.attack * 1000.0).round(), "side": (look.side * 100.0).round() / 100.0 });
        if steered {
            p["off"] = json!((off(look) * 100.0).round() / 100.0);
        }
        Ok(p)
    });
    std::fs::remove_dir_all(&tmp)?;
    let list = list.into_iter().collect::<Result<Vec<_>>>()?;
    let silent = looks.iter().filter(|l| l.is_none()).count();
    let all = json!({ "kind": kind, "seed": seed, "tried": docs.len(), "silent": silent, "folder": out.display().to_string(), "picks": list,
        "want": want, "like": like.map(|p| p.display().to_string()), "nearest_in_library": already.as_ref().map(|(s, d)| json!({ "spec": s, "off": (d * 100.0).round() / 100.0 })) });
    std::fs::write(out.join("list.json"), serde_json::to_string_pretty(&all)?)?;
    if as_json {
        println!("{all}");
        return Ok(());
    }
    println!(
        "tried {} ({silent} silent or broken, thrown away), kept {} {}: {}",
        docs.len(),
        list.len(),
        if goal.is_some() { "nearest to the recording" } else { "least alike" },
        out.display()
    );
    if let (Some((s, d)), Some((_, key, _))) = (&already, &goal) {
        println!("the recording is note {key}; nearest thing already in the library: {s}, off by {d:.1} dB a band (its first layer, without effects)");
    }
    for p in &list {
        let tags: Vec<&str> = p["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let off = p["off"].as_f64().map_or(String::new(), |o| {
            if goal.is_some() {
                format!("{o:.1} dB off  ")
            } else if o < 0.05 {
                String::new()
            } else {
                format!("misses by {o:.1}  ")
            }
        });
        println!("  {}.wav  {off}{:<34} {}", p["id"].as_str().unwrap_or(""), tags.join(", "), p["recipe"].as_str().unwrap_or(""));
    }
    let f = |id: &str| format!("{}/{id}/explore-{id}.yinse.json", out.display());
    println!("keep one:        muser yinse new <name> --from yinse:{}", f("01"));
    println!("vary the liked:  muser yinse explore --kind {kind} --from {} --from {}", f("01"), f("02"));
    println!("in four corners: muser yinse new <name> --corners {} --corners {}", f("01"), f("02"));
    let taste = muser_engine::modal::user_library().join("taste.md");
    if taste.is_file() {
        println!("what this person liked and refused before: {}", taste.display());
    }
    Ok(())
}
