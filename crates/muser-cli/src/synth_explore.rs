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

/// 爹妈：一件合成器音色（几层的取第一层）。
fn parent(spec: &str) -> Result<Value> {
    // 一个文件的路径也行
    let path = Path::new(spec);
    let spec = if path.is_file() { format!("yinse:{}", std::path::absolute(path)?.display()) } else { crate::synth_cmd::spec_of(spec) };
    let rel = ed::rel_of(&spec).map_err(|e| anyhow!(e))?;
    if !ys::is_synth(rel) {
        bail!("{spec}: only wavetable synth instruments can be varied");
    }
    let mut v = ys::layer_values(ys::load(rel).map_err(|e| anyhow!(e))?).swap_remove(0);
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
    let parents: Vec<Value> = from.iter().map(|f| parent(f)).collect::<Result<_>>()?;
    let out = std::path::absolute(output.unwrap_or_else(|| PathBuf::from(format!("explore-{kind}-{seed}"))))?;
    if out.exists() {
        bail!("{} already exists (another --seed, or another folder with -o)", out.display());
    }
    let mut dice = ex::Dice::new(seed);
    let docs: Vec<Value> = if parents.is_empty() {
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
    let looks = spread(docs.len(), |i| put(&at(i), &docs[i], "tried").ok().and_then(|()| ex::look(&at(i), kind)));
    let known: Vec<ex::Look> = parents
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let f = tmp.join(format!("p{i}.yinse.json"));
            put(&f, p, "parent").ok().and_then(|()| ex::look(&f, kind))
        })
        .collect();
    let picks = ex::choose(&looks, &known, count, kind);
    let list: Vec<Result<Value>> = spread(picks.len(), |n| {
        let (id, look) = (format!("{:02}", n + 1), looks[picks[n]].as_ref().ok_or_else(|| anyhow!("not measured"))?);
        let mut doc = docs[picks[n]].clone();
        let (recipe, tags) = (ex::recipe(&doc), look.tags());
        doc["level_db"] = json!(doc["level_db"].as_f64().unwrap_or(0.0) + look.level_db());
        doc["kind"] = json!(if kind == "strange" { "fx" } else { kind });
        doc["description"] = json!(format!("{recipe} ({}; found by muser yinse explore)", tags.join(", ")));
        let file = out.join(&id).join(format!("explore-{id}.yinse.json"));
        std::fs::create_dir_all(out.join(&id))?;
        put(&file, &doc, &format!("explore-{id}"))?;
        let y = ex::phrase(&file, kind).map_err(|e| anyhow!(e))?;
        let wav = out.join(format!("{id}.wav"));
        std::fs::write(&wav, crate::voice::wav_bytes(&crate::poly::pcm16(&y), 48_000, 2))?;
        Ok(json!({ "id": id, "recipe": recipe, "tags": tags, "file": file.display().to_string(), "wav": wav.display().to_string() }))
    });
    std::fs::remove_dir_all(&tmp)?;
    let list = list.into_iter().collect::<Result<Vec<_>>>()?;
    let silent = looks.iter().filter(|l| l.is_none()).count();
    let all = json!({ "kind": kind, "seed": seed, "tried": docs.len(), "silent": silent, "folder": out.display().to_string(), "picks": list });
    std::fs::write(out.join("list.json"), serde_json::to_string_pretty(&all)?)?;
    if as_json {
        println!("{all}");
        return Ok(());
    }
    println!("tried {} ({silent} silent or broken, thrown away), kept the {} least alike: {}", docs.len(), list.len(), out.display());
    for p in &list {
        let tags: Vec<&str> = p["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        println!("  {}.wav  {:<34} {}", p["id"].as_str().unwrap_or(""), tags.join(", "), p["recipe"].as_str().unwrap_or(""));
    }
    let f = |id: &str| format!("{}/{id}/explore-{id}.yinse.json", out.display());
    println!("keep one:        muser yinse new <name> --from yinse:{}", f("01"));
    println!("vary the liked:  muser yinse explore --kind {kind} --from {} --from {}", f("01"), f("02"));
    Ok(())
}
