//! `muser singer`：给训练歌手（muser-singer）准备材料——排句子、录音、对齐，再叫 muser-singer 训练。
//!
//! 录音和预处理在这边做（页面上每一句对得怎么样都看得见）；训练在 muser-singer（Python），练好的 ddsp 模型导出成
//! 一个文件，工程里写 `"instrument": "yssinger:<歌手>"` 就由引擎唱。mel 的模型在 muser-singer 里唱，音频贴回工程。
//!
//! - `prep <歌手> <工程>`：把一首歌的歌词排成一句一句的，加进歌手的录音清单。
//! - `record [歌手] [--for 工程]`：本机网页，一句一句照着念（数拍、给音高、录音、当场量信噪比、当场对齐）。
//! - `align <歌手>`：对齐所有的录音。
//! - `train <歌手>`：对齐，然后叫 muser-singer 训练、导出。
//! - `list`：有哪些歌手。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use clap::Subcommand;
use muser_engine::yssinger_align as ya;
use muser_engine::{voice_record as vr, RenderSettings};
use serde_json::{json, Value};

use crate::web::{header, host_allowed, query, read_body, respond_json};

const PAGE: &str = include_str!("singer.html");
const REPO: &str = "https://github.com/claw-works/muser-singer";

#[derive(Subcommand)]
pub enum SingerCommand {
    /// Put a song's lyrics on the singer's recording list, a line at a time (lines already on the list are not added again). Lines follow the project's `lyrics` text; the sung track is the one with the most pinyin lyrics.
    Prep {
        /// The singer: a name (looked up in ~/Music/singers or MUSER_YSSINGER_PATH) or a folder.
        singer: String,
        project: String,
        /// The notes to chant on, e.g. C#3,E3,A3. Default: what the singer already has; for a new singer a low, a middle and a high note of this song's range.
        #[arg(long)]
        pitches: Option<String>,
        /// Beats per minute while chanting (a syllable a beat). Default 76.
        #[arg(long)]
        bpm: Option<f64>,
        /// The sung track's name (default: the track with the most sung syllables).
        #[arg(long)]
        track: Option<String>,
        /// The longest line in syllables (longer lines are split in the middle).
        #[arg(long, default_value_t = 14)]
        longest: usize,
        #[arg(long)]
        json: bool,
    },
    /// Open the singer page in the browser: chant the lines (count-in, guide note, every take's noise level measured and aligned on the spot), look at how each take was aligned, and start the training.
    Record {
        /// The singer (optional: it can be chosen on the page).
        singer: Option<String>,
        /// The song being recorded: its lines can be added on the page and are shown first.
        #[arg(long = "for", value_name = "PROJECT")]
        project: Option<String>,
        #[arg(long, default_value_t = 8745)]
        port: u16,
        /// Open the page in the system browser after starting.
        #[arg(long)]
        open: bool,
    },
    /// Find every syllable in the singer's recordings (where its consonant starts, where its vowel starts, where it ends) and measure the pitch: the preparation for training. Writes align.json, feats/ and stats.json into the singer's folder; takes that did not change keep their result.
    Align {
        singer: String,
        /// Align every take again, also those that did not change.
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// Train the singer with muser-singer (a separate download, Python): aligns first, trains, and for the ddsp method exports the model so that "instrument": "yssinger:<name>" sings with it.
    Train {
        singer: String,
        /// ddsp: sings inside muser. mel: the best sound, sung by muser-singer and pasted back as audio. ddsp-gan: continues a ddsp model with a refiner (muser-singer only).
        #[arg(long, default_value = "ddsp")]
        method: String,
        /// Training steps. Default: 16000 for a first ddsp model, 12000 for mel, 3000 when continuing (--resume).
        #[arg(long)]
        steps: Option<u32>,
        /// Continue the existing model instead of starting over (for a new song: some ten minutes).
        #[arg(long)]
        resume: bool,
        /// With --resume: spend part of the time on the takes whose name contains this, e.g. mysong:0.6.
        #[arg(long)]
        focus: Option<String>,
        /// Also use the takes sung on the melody (default: the chanted takes only).
        #[arg(long)]
        with_sung: bool,
    },
    /// The singers in ~/Music/singers (or MUSER_YSSINGER_PATH): what is recorded, whether a model is there.
    List {
        #[arg(long)]
        json: bool,
    },
}

// —— muser-singer 在哪 ——

fn settings_file() -> PathBuf {
    muser_engine::profile::config_dir().join("singer.json")
}

fn settings() -> Value {
    ya::read_json(&settings_file()).unwrap_or_else(|| json!({}))
}

fn remember(key: &str, value: &str) {
    let mut s = settings();
    s[key] = json!(value);
    let _ = ya::write_json(&settings_file(), &s);
}

fn is_home(dir: &Path) -> bool {
    dir.join("trainer.py").is_file() && dir.join("export.py").is_file()
}

/// muser-singer 装在哪：`$MUSER_SINGER_HOME`、页面上设过的、几个常见的地方。
fn singer_home() -> Option<PathBuf> {
    let home = muser_engine::plugin::home_dir();
    let mut tries: Vec<PathBuf> = Vec::new();
    tries.extend(std::env::var_os("MUSER_SINGER_HOME").map(PathBuf::from));
    tries.extend(settings()["home"].as_str().map(PathBuf::from));
    if let Some(h) = &home {
        tries.extend([h.join("muser-singer"), h.join(".local/share/muser/muser-singer"), h.join("src/muser-singer"), h.join("projects/muser-singer")]);
    }
    tries.into_iter().find(|d| is_home(d))
}

fn python(home: &Path) -> String {
    if let Some(p) = std::env::var_os("MUSER_SINGER_PYTHON") {
        return p.to_string_lossy().into_owned();
    }
    [".venv/bin/python", "venv/bin/python"].iter().map(|p| home.join(p)).find(|p| p.is_file()).map_or_else(|| "python3".into(), |p| p.display().to_string())
}

fn need_home() -> Result<PathBuf, String> {
    singer_home().ok_or_else(|| {
        format!(
            "muser-singer is not installed (training runs there, in Python). Get it: git clone {REPO} ~/muser-singer && pip3 install -r ~/muser-singer/requirements.txt ; if it is somewhere else, set MUSER_SINGER_HOME to its folder"
        )
    })
}

// —— 命令 ——

fn parse_pitches(text: &str) -> Result<Vec<i64>> {
    text.split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(|s| vr::parse_note(s).map(|k| k as i64).ok_or_else(|| anyhow!("'{s}' is not a note name (C#3, E3, A3 …)")))
        .collect()
}

fn project_id(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().split('.').next().unwrap_or("song").to_string()).unwrap_or_else(|| "song".into())
}

fn read_project(path: &Path) -> Result<muser_core::Project, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(muser_core::Project::from_json(&text).map_err(|e| format!("{}: not a muser project ({e})", path.display()))?.at_file(path))
}

fn names(keys: &[i64]) -> String {
    keys.iter().map(|k| vr::note_name(*k as f64)).collect::<Vec<_>>().join(" ")
}

pub fn run(command: SingerCommand) -> Result<()> {
    match command {
        SingerCommand::Prep { singer, project, pitches, bpm, track, longest, json } => {
            let dir = ya::singer_dir(&singer);
            let path = PathBuf::from(&project);
            let p = read_project(&path).map_err(|e| anyhow!(e))?;
            let pitches = pitches.as_deref().map(parse_pitches).transpose()?;
            let r = ya::prepare(&dir, &p, &project_id(&path), track.as_deref(), pitches.as_deref(), bpm, longest).map_err(|e| anyhow!(e))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
                return Ok(());
            }
            println!(
                "{}: {} lines, {} syllables ({} lines added now); chant on {}; {} beats a minute, a syllable a beat",
                dir.display(),
                r.lines,
                r.syllables,
                r.added,
                names(&r.pitches),
                r.bpm
            );
            println!(
                "one pass on one pitch takes about {:.1} minutes; this song's melody spans {}–{} (a low, a middle and a high note of it: {})",
                r.minutes,
                vr::note_name(r.range.0 as f64),
                vr::note_name(r.range.1 as f64),
                names(&r.suggested)
            );
            println!("next: muser singer record {singer} --for {project} --open   (or the Singer page of muser studio)");
            Ok(())
        }
        SingerCommand::Record { singer, project, port, open } => {
            let project = project.map(|p| std::path::absolute(&p).unwrap_or_else(|_| PathBuf::from(p)));
            if let Some(p) = &project {
                read_project(p).map_err(|e| anyhow!(e))?;
            }
            let dir = singer.map(|s| ya::singer_dir(&s)).or_else(|| settings()["singer"].as_str().map(PathBuf::from).filter(|d| d.is_dir()));
            serve(State { dir, project }, port, open)
        }
        SingerCommand::Align { singer, force, json } => {
            let dir = ya::singer_dir(&singer);
            let report = align(&dir, force, !json)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_report(&dir, &report);
            }
            Ok(())
        }
        SingerCommand::Train { singer, method, steps, resume, focus, with_sung } => {
            train(&ya::singer_dir(&singer), &method, steps, resume, focus.as_deref(), with_sung)
        }
        SingerCommand::List { json } => {
            let all: Vec<Value> = singers().iter().map(|d| summary(d)).collect();
            if json {
                println!("{}", serde_json::to_string_pretty(&all)?);
                return Ok(());
            }
            if all.is_empty() {
                println!("no singers yet in {}", muser_engine::yssinger::roots().first().map(|p| p.display().to_string()).unwrap_or_default());
            }
            for s in all {
                let model = match (&s["models"]["ddsp"], &s["models"]["mel"]) {
                    (Value::Null, Value::Null) => "no model yet".to_string(),
                    (d, m) => [(d, "ddsp (yssinger:)"), (m, "mel")].iter().filter(|x| !x.0.is_null()).map(|x| x.1).collect::<Vec<_>>().join(", "),
                };
                println!(
                    "{}  {} lines, {} takes, {:.1} minutes aligned; {model}  ({})",
                    s["name"].as_str().unwrap_or(""),
                    s["lines"],
                    s["takes"],
                    s["seconds"].as_f64().unwrap_or(0.0) / 60.0,
                    s["dir"].as_str().unwrap_or("")
                );
            }
            Ok(())
        }
    }
}

fn align(dir: &Path, force: bool, show: bool) -> Result<ya::Report> {
    let report = ya::align_singer(dir, force, &|done, all| {
        if show {
            eprint!("\raligning {done}/{all}");
            if done == all {
                eprintln!();
            }
        }
    })
    .map_err(|e| anyhow!(e))?;
    Ok(report)
}

fn print_report(dir: &Path, r: &ya::Report) {
    println!(
        "{}: {} takes ({} aligned now), {:.1} minutes of voice; lines are {:.0} ms behind the beat on average",
        dir.display(),
        r.takes,
        r.redone,
        r.seconds / 60.0,
        1000.0 * r.late
    );
    let lead: Vec<String> = r.lead.iter().map(|(k, v)| format!("{}:{:.0}", if k.is_empty() { "-" } else { k }, 1000.0 * v)).collect();
    println!("consonant before the vowel (ms): {}", lead.join(" "));
    println!("training filters out everything below {:.0} Hz", r.highpass);
    println!("syllables placed by their burst: {}; placed on the beat (no change found): {}", r.snapped, r.on_grid);
    let list = |title: &str, items: &[String]| {
        if !items.is_empty() {
            println!("{title}:");
            items.iter().for_each(|i| println!("  {i}"));
        }
    };
    list("not on the octave that was asked (taken as chanted; fine)", &r.shifted);
    list("could not be matched to the score, left out of training (record again, or follow the guide's rhythm)", &r.doubts);
    list("placed entirely on the beat (a syllable was skipped, or too quiet): listen to these", &r.fallback);
    list("syllables placed by hand (on the page)", &r.edited);
    list("marked as not to be used", &r.excluded);
    list("could not be read", &r.failed);
}

/// 训练：对齐 → muser-singer 的 trainer.py → （ddsp）export.py。输出照原样打出来（页面读日志）。
fn train(dir: &Path, method: &str, steps: Option<u32>, resume: bool, focus: Option<&str>, with_sung: bool) -> Result<()> {
    if !["ddsp", "mel", "ddsp-gan"].contains(&method) {
        return Err(anyhow!("method: ddsp, mel or ddsp-gan"));
    }
    let home = need_home().map_err(|e| anyhow!(e))?;
    let py = python(&home);
    println!("muser-singer: {}  (python: {py})", home.display());
    let report = align(dir, false, true)?;
    print_report(dir, &report);
    let usable = report.takes - report.failed.len();
    if usable == 0 {
        return Err(anyhow!("nothing to train on: record some lines first"));
    }
    let steps = steps.unwrap_or(if resume {
        3000
    } else if method == "mel" {
        12000
    } else if method == "ddsp-gan" {
        5000
    } else {
        16000
    });
    let mut args: Vec<String> = vec!["trainer.py".into(), dir.display().to_string(), "--method".into(), method.into(), "--steps".into(), steps.to_string()];
    if resume && method != "ddsp-gan" {
        args.push("--resume".into());
    }
    if let Some(f) = focus.filter(|f| !f.is_empty()) {
        args.extend(["--focus".into(), f.into()]);
    }
    if with_sung {
        args.push("--with-sung".into());
    }
    let run = |args: &[String]| -> Result<()> {
        println!("$ {py} {}", args.join(" "));
        let status = Command::new(&py)
            .args(args)
            .current_dir(&home)
            .env("PYTHONUNBUFFERED", "1")
            .status()
            .map_err(|e| anyhow!("cannot run {py}: {e} (set MUSER_SINGER_PYTHON to the Python that has torch)"))?;
        if status.success() {
            Ok(())
        } else {
            Err(anyhow!("{} failed ({status})", args[0]))
        }
    };
    run(&args)?;
    if method == "ddsp" {
        run(&["export.py".into(), dir.display().to_string()])?;
        println!(
            "muser singer train: done. Sing with it: \"instrument\": \"yssinger:{}\"",
            dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        );
    } else {
        println!(
            "muser singer train: done. Sing with it in muser-singer: python3 mix.py {} song.muser.json --method {method} -o song.wav",
            dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        );
    }
    Ok(())
}

// —— 歌手 ——

fn singers() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for root in muser_engine::yssinger::roots() {
        for e in std::fs::read_dir(&root).into_iter().flatten().flatten() {
            let d = e.path();
            if d.is_dir() && ["session.json", "takes.json", muser_engine::yssinger::FILE].iter().any(|f| d.join(f).is_file()) {
                out.push(d);
            }
        }
    }
    out.sort();
    out
}

fn modified(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
}

fn models(dir: &Path) -> Value {
    let ddsp = dir.join(muser_engine::yssinger::FILE);
    let info = muser_engine::yssinger::describe(&ddsp);
    let file = |name: &str| modified(&dir.join(name)).map(|m| json!({ "file": dir.join(name).display().to_string(), "modified": m }));
    json!({
        "ddsp": info.map(|h| json!({ "file": ddsp.display().to_string(), "modified": modified(&ddsp), "steps": h["steps"], "minutes": h["minutes"], "sung": h["sung"] })),
        "ddsp_pt": file("model.pt"),
        "mel": file("mel.pt"),
    })
}

fn summary(dir: &Path) -> Value {
    let session = ya::read_json(&dir.join("session.json")).unwrap_or(Value::Null);
    let takes = ya::read_json(&dir.join("takes.json")).unwrap_or(Value::Null);
    let stats = ya::read_json(&dir.join("stats.json")).unwrap_or(Value::Null);
    json!({
        "name": dir.file_name().map(|n| n.to_string_lossy().into_owned()),
        "dir": dir.display().to_string(),
        "lines": session["lines"].as_array().map_or(0, Vec::len),
        "takes": takes.as_object().map_or(0, serde_json::Map::len),
        "seconds": stats["seconds"],
        "models": models(dir),
    })
}

// —— 页面 ——

struct State {
    dir: Option<PathBuf>,
    project: Option<PathBuf>,
}

/// 读、改、写 takes.json 的时候不让别的请求插进来。
static TAKES: Mutex<()> = Mutex::new(());

fn pid_alive(pid: u64) -> bool {
    if cfg!(windows) {
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
    } else {
        Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }
}

/// 训练的情况：`train.json`（谁在练、练什么）和 `train.log`（练到哪了）。页面关了再开也接得上。
fn train_status(dir: &Path) -> Value {
    let Some(mut job) = ya::read_json(&dir.join("train.json")) else { return Value::Null };
    let log = std::fs::read_to_string(dir.join("train.log")).unwrap_or_default();
    let running = job["pid"].as_u64().is_some_and(pid_alive);
    // "第 N 步 … 已用 S 秒"（muser-singer 的训练脚本每隔一阵报一行）
    let number_after = |line: &str, mark: &str| -> Option<f64> {
        let rest = &line[line.find(mark)? + mark.len()..];
        rest.trim_start().split(|c: char| !(c.is_ascii_digit() || c == '.')).next()?.parse().ok()
    };
    let last = log.lines().rev().find(|l| l.contains("第") && l.contains("步"));
    job["running"] = json!(running);
    job["step"] = json!(last.and_then(|l| number_after(l, "第")));
    job["elapsed"] = json!(last.and_then(|l| number_after(l, "已用")));
    job["loss"] = json!(last.map(|l| l.trim()));
    job["done"] = json!(!running && log.contains("muser singer train: done"));
    job["failed"] = json!(!running && !log.contains("muser singer train: done") && job["stopped"].as_bool() != Some(true));
    let tail: Vec<&str> = log.lines().rev().take(14).collect();
    job["tail"] = json!(tail.into_iter().rev().collect::<Vec<_>>().join("\n"));
    job
}

fn start_training(dir: &Path, body: &Value) -> Result<Value, String> {
    if train_status(dir)["running"].as_bool() == Some(true) {
        return Err("a training is already running for this singer".into());
    }
    need_home()?;
    let method = body["method"].as_str().unwrap_or("ddsp").to_string();
    let mut args: Vec<String> = vec!["singer".into(), "train".into(), dir.display().to_string(), "--method".into(), method.clone()];
    if let Some(s) = body["steps"].as_u64().filter(|s| (1..=200_000).contains(s)) {
        args.extend(["--steps".into(), s.to_string()]);
    }
    if body["resume"].as_bool() == Some(true) {
        args.push("--resume".into());
    }
    if let Some(f) = body["focus"].as_str().filter(|f| !f.is_empty()) {
        args.extend(["--focus".into(), f.into()]);
    }
    if body["with_sung"].as_bool() == Some(true) {
        args.push("--with-sung".into());
    }
    let log = std::fs::File::create(dir.join("train.log")).map_err(|e| e.to_string())?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    // 自己一个进程组：这个页面关了它接着练；要停的时候整组一起停（它下面还有 Python）。不带 MUSER_STUDIO_CHILD。
    cmd.args(&args).env_remove("MUSER_STUDIO_CHILD").stdin(Stdio::null()).stdout(log).stderr(err);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let child = cmd.spawn().map_err(|e| format!("cannot start the training: {e}"))?;
    let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    ya::write_json(
        &dir.join("train.json"),
        &json!({ "pid": child.id(), "method": method, "steps": body["steps"], "resume": body["resume"], "focus": body["focus"], "started": started }),
    )?;
    // 不等它；它结束时由系统收（这里留一个线程等，免得成僵尸）
    std::thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });
    Ok(train_status(dir))
}

fn stop_training(dir: &Path) -> Result<Value, String> {
    let mut job = ya::read_json(&dir.join("train.json")).ok_or("no training")?;
    if let Some(pid) = job["pid"].as_u64().filter(|p| pid_alive(*p)) {
        if cfg!(windows) {
            let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).status();
        } else {
            let _ = Command::new("kill").args(["-TERM", "--", &format!("-{pid}")]).status();
        }
    }
    job["stopped"] = json!(true);
    ya::write_json(&dir.join("train.json"), &job)?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    Ok(train_status(dir))
}

impl State {
    fn view(&self) -> Value {
        let home = singer_home();
        let mut v = json!({
            "singers": singers().iter().map(|d| json!({ "name": d.file_name().map(|n| n.to_string_lossy().into_owned()), "dir": d.display().to_string() })).collect::<Vec<_>>(),
            "root": muser_engine::yssinger::roots().first().map(|p| p.display().to_string()),
            "home": { "path": home.as_ref().map(|h| h.display().to_string()), "python": home.as_ref().map(|h| python(h)), "repo": REPO },
            "singer": Value::Null,
            "project": Value::Null,
        });
        let project = self.project.as_ref().and_then(|p| read_project(p).ok().map(|proj| (p, proj)));
        if let Some((path, proj)) = &project {
            v["project"] = json!({ "name": proj.name, "path": path.display().to_string(), "id": project_id(path) });
        }
        let Some(dir) = &self.dir else { return v };
        let session = ya::read_json(&dir.join("session.json")).unwrap_or_else(|| json!({ "lines": [] }));
        let takes = ya::read_json(&dir.join("takes.json")).unwrap_or_else(|| json!({}));
        let aligned = ya::read_json(&dir.join("align.json")).unwrap_or(Value::Null);
        // 每条录音对齐的要点（细节另要）：每个字是怎么定的、有没有对不上、实际念在哪个音上
        let mut brief = serde_json::Map::new();
        for (key, e) in aligned["takes"].as_object().into_iter().flatten() {
            let how: String = e["segs"].as_array().into_iter().flatten().filter_map(|s| s["how"].as_str()).collect();
            brief.insert(key.clone(), json!({ "how": how, "edited": e["edited"], "doubt": e["doubt"], "far": e["far"], "pitch": e["pitch"], "off": e["off"], "stale": !takes.get(key).is_some_and(|t| t["first"] == e["first"]) }));
        }
        if let Some((path, proj)) = &project {
            // 这首歌还有几句没排进来：在一份拷贝上排一遍看
            let tmp = std::env::temp_dir().join(format!("muser-singer-dry-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&tmp);
            let _ = ya::write_json(&tmp.join("session.json"), &session);
            let dry = ya::prepare(&tmp, proj, &project_id(path), None, None, None, 14);
            let _ = std::fs::remove_dir_all(&tmp);
            match dry {
                Ok(d) => {
                    v["project"]["missing"] = json!(d.added);
                    // 已经在清单上的那些（新排出来、还没加进去的不算）
                    let have: Vec<&str> = session["lines"].as_array().into_iter().flatten().filter_map(|l| l["id"].as_str()).collect();
                    v["project"]["ids"] = json!(d.ids.iter().filter(|i| have.contains(&i.as_str())).collect::<Vec<_>>());
                    v["project"]["suggested"] = json!(d.suggested);
                    v["project"]["range"] = json!([d.range.0, d.range.1]);
                }
                Err(e) => v["project"]["error"] = json!(e),
            }
        }
        v["singer"] = json!({
            "name": dir.file_name().map(|n| n.to_string_lossy().into_owned()),
            "dir": dir.display().to_string(),
            "session": session,
            "takes": takes,
            "align": brief,
            "stats": ya::read_json(&dir.join("stats.json")),
            "models": models(dir),
            "train": train_status(dir),
        });
        v
    }
}

fn respond_wav(req: tiny_http::Request, bytes: Vec<u8>) {
    let r = tiny_http::Response::from_data(bytes).with_header(header("Content-Type", "audio/wav")).with_header(header("Cache-Control", "no-store"));
    let _ = req.respond(r);
}

/// 一句歌词照旋律唱出来（前面空两拍）：`instrument` 是内置的人声（导唱）或者 `yssinger:<歌手>`（听模型唱）。
fn sing_line(line: &Value, shift: i64, instrument: Option<String>) -> Result<Vec<u8>, String> {
    let melody = line["melody"].as_array().ok_or("this line has no melody (add the song's lines again)")?;
    let tempo = line["tempo"].as_f64().unwrap_or(90.0);
    let (spb, pre) = (60.0 / tempo, 2.0);
    let (mut notes, mut all) = (Vec::new(), Vec::new());
    for (syl, m) in line["syllables"].as_array().into_iter().flatten().zip(melody) {
        let ps = m["pitches"].as_array().cloned().unwrap_or_default();
        for (j, p) in ps.iter().enumerate() {
            let (t, key) = (p[0].as_f64().unwrap_or(0.0), p[1].as_i64().unwrap_or(60) + shift);
            let end = ps.get(j + 1).map_or(m["len"].as_f64().unwrap_or(0.3), |n| n[0].as_f64().unwrap_or(0.0));
            notes.push(json!({ "start": pre + (m["t"].as_f64().unwrap_or(0.0) + t) / spb, "length": ((end - t) / spb).max(0.05), "pitch": key, "velocity": 0.8, "lyric": if j == 0 { syl.clone() } else { json!("+") } }));
            all.push(key);
        }
    }
    all.sort_unstable();
    let voice = instrument.unwrap_or_else(|| {
        match all.get(all.len() / 2).copied().unwrap_or(60) {
            67.. => "yinse.voice.soprano",
            60..=66 => "yinse.voice.alto",
            50..=59 => "yinse.voice.tenor",
            _ => "yinse.voice.bass",
        }
        .into()
    });
    let last = melody.last().map_or(0.0, |m| m["t"].as_f64().unwrap_or(0.0) + m["len"].as_f64().unwrap_or(0.0));
    let v = json!({ "name": "line", "tempo": tempo, "tracks": [{ "name": "voice", "instrument": voice, "clips": [{ "start": 0, "length": pre + last / spb + 2.0, "notes": notes }] }] });
    let project: muser_core::Project = serde_json::from_value(v).map_err(|e| e.to_string())?;
    let sr = 48_000u32;
    let audio =
        muser_engine::render(&project, RenderSettings { sample_rate: sr, tail_seconds: 0.5, ..RenderSettings::default() }).map_err(|e| format!("{e}"))?;
    Ok(crate::voice::wav_bytes(&crate::poly::pcm16(&audio), sr, 2))
}

/// 给页面画一条录音：每 10 毫秒的峰值、每帧的音高（MIDI 音，0 = 没有）、每个字的位置。
fn take_detail(dir: &Path, key: &str) -> Result<Value, String> {
    let takes = ya::read_json(&dir.join("takes.json")).unwrap_or(Value::Null);
    let take = takes.get(key).ok_or("no such take")?;
    let aligned = ya::read_json(&dir.join("align.json")).unwrap_or(Value::Null);
    let entry = match &aligned["takes"][key] {
        Value::Null => ya::align_new(dir, key)?,
        e => e.clone(),
    };
    let y = ya::load(&dir.join("takes").join(take["file"].as_str().unwrap_or("")))?;
    let step = (ya::SR / 100.0) as usize;
    let top = y.iter().fold(1e-9f64, |m, v| m.max(v.abs()));
    let peaks: Vec<f64> = y.chunks(step).map(|c| (c.iter().fold(0.0f64, |m, v| m.max(v.abs())) / top * 1000.0).round() / 1000.0).collect();
    let pitch: Vec<f64> = ya::read_f0(dir, key)
        .map(|(f0, _)| f0.iter().map(|f| if *f > 0.0 { ((69.0 + 12.0 * (f / 440.0).log2()) * 100.0).round() / 100.0 } else { 0.0 }).collect())
        .unwrap_or_default();
    Ok(
        json!({ "key": key, "take": take, "align": entry, "seconds": y.len() as f64 / ya::SR, "peaks": peaks, "pitch": pitch, "frame": ya::HOP as f64 / ya::SR }),
    )
}

fn handle(mut req: tiny_http::Request, port: u16, state: &Mutex<State>) {
    use tiny_http::Method;
    if !host_allowed(&req, port) {
        respond_json(req, 403, &json!({ "error": "only requests from the local page are accepted" }));
        return;
    }
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("").to_string();
    let q: std::collections::BTreeMap<String, String> = query(&url).into_iter().map(|(k, v)| (k, crate::poly::percent_decode(&v))).collect();
    let err = |req: tiny_http::Request, e: String| respond_json(req, 400, &json!({ "error": e }));
    let dir = state.lock().unwrap().dir.clone();
    let view = || state.lock().unwrap().view();
    // 这条录音在不在清单上（名字由清单来，不让网页随便指文件）
    let known = |dir: &Path, key: &str| ya::read_json(&dir.join("takes.json")).is_some_and(|t| t.get(key).is_some());
    let line_of = |dir: &Path, id: &str| ya::read_json(&dir.join("session.json")).and_then(|s| s["lines"].as_array()?.iter().find(|l| l["id"] == id).cloned());
    macro_rules! need_dir {
        () => {
            match &dir {
                Some(d) => d.clone(),
                None => return err(req, "choose a singer first".into()),
            }
        };
    }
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
        (Method::Get, "/api/state") => respond_json(req, 200, &view()),
        // 选一个歌手（没有就新建）
        (Method::Post, "/api/singer") => match read_body::<Value>(&mut req) {
            Ok(b) => {
                let name = b["name"].as_str().unwrap_or("").trim().to_string();
                if name.is_empty() || name.starts_with('.') {
                    return err(req, "a name for the singer".into());
                }
                let d = ya::singer_dir(&name);
                if let Err(e) = std::fs::create_dir_all(d.join("takes")) {
                    return err(req, format!("{}: {e}", d.display()));
                }
                remember("singer", &d.display().to_string());
                state.lock().unwrap().dir = Some(d);
                respond_json(req, 200, &view());
            }
            Err(e) => err(req, e),
        },
        // muser-singer 装在哪
        (Method::Post, "/api/home") => match read_body::<Value>(&mut req) {
            Ok(b) => {
                let d = PathBuf::from(muser_engine::plugin::expand_home(b["path"].as_str().unwrap_or("").trim()).into_owned());
                if !is_home(&d) {
                    return err(req, format!("{}: this is not muser-singer (no trainer.py and export.py in it)", d.display()));
                }
                remember("home", &d.display().to_string());
                respond_json(req, 200, &view());
            }
            Err(e) => err(req, e),
        },
        // 把这首歌的歌词排进清单；或者改音高、速度
        (Method::Post, "/api/prep") => match read_body::<Value>(&mut req) {
            Ok(b) => {
                let d = need_dir!();
                let pitches: Option<Vec<i64>> = b["pitches"].as_array().map(|a| a.iter().filter_map(Value::as_i64).filter(|k| (28..=84).contains(k)).collect());
                let bpm = b["bpm"].as_f64().filter(|v| (40.0..=160.0).contains(v));
                let project = state.lock().unwrap().project.clone();
                let r = match (project, b["add"].as_bool()) {
                    (Some(p), Some(true)) => {
                        read_project(&p).and_then(|proj| ya::prepare(&d, &proj, &project_id(&p), None, pitches.as_deref(), bpm, 14)).map(|_| ())
                    }
                    _ => {
                        let mut s = ya::read_json(&d.join("session.json")).unwrap_or_else(|| json!({ "lines": [] }));
                        if let Some(mut p) = pitches.filter(|p| !p.is_empty()) {
                            p.sort_unstable();
                            p.dedup();
                            s["pitches"] = json!(p);
                        }
                        if let Some(v) = bpm {
                            s["bpm"] = json!(v);
                        }
                        ya::write_json(&d.join("session.json"), &s)
                    }
                };
                match r {
                    Ok(()) => respond_json(req, 200, &view()),
                    Err(e) => err(req, e),
                }
            }
            Err(e) => err(req, e),
        },
        // 存一条录音：原始采样（单声道 32 位浮点，小端），采样率在 ?sr=；当场量信噪比、当场对齐
        (Method::Post, "/api/take") => {
            let d = need_dir!();
            let mut body = Vec::new();
            if std::io::Read::read_to_end(&mut req.as_reader(), &mut body).is_err() {
                return err(req, "failed to read the recording".into());
            }
            let sr = q.get("sr").and_then(|v| v.parse::<u32>().ok()).filter(|v| (8_000..=192_000).contains(v));
            let num = |k: &str| q.get(k).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
            let line = q.get("line").and_then(|id| line_of(&d, id));
            let sung = q.get("sung").is_some_and(|v| v == "1");
            let pitch = num("pitch").map(|p| p as i64).filter(|p| (28..=84).contains(p));
            let (Some(sr), Some(line), Some(first), Some(beat)) = (sr, line, num("first"), num("beat")) else {
                return err(req, "sr, line (a line of the list), first and beat are required".into());
            };
            if !sung && pitch.is_none() {
                return err(req, "pitch is required".into());
            }
            if body.len() < 4 * 8_000 || body.len() > 4 * 192_000 * 60 {
                return err(req, "the recording is empty or too long".into());
            }
            let id = line["id"].as_str().unwrap_or("").to_string();
            let folder = if sung { "sung".to_string() } else { pitch.unwrap_or(0).to_string() };
            let (key, rel) = (format!("{folder}/{id}"), format!("{folder}/{id}.wav"));
            let x: Vec<f32> =
                body.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).map(|v| if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }).collect();
            let pcm: Vec<u8> = x.iter().flat_map(|v| ((v * 32767.0).round() as i16).to_le_bytes()).collect();
            let file = d.join("takes").join(&rel);
            let saved = std::fs::create_dir_all(file.parent().unwrap_or(&d)).and_then(|()| std::fs::write(&file, crate::voice::wav_bytes(&pcm, sr, 1)));
            if let Err(e) = saved {
                return respond_json(req, 500, &json!({ "error": format!("{}: {e}", file.display()) }));
            }
            let quality = match ya::load(&file) {
                Ok(y) => ya::take_quality(&y),
                Err(e) => return respond_json(req, 500, &json!({ "error": e })),
            };
            let r1 = |v: f64, d: f64| (v * d).round() / d;
            // 峰值看录下来的原样（换采样率之后会多出一点点）
            let peak = f64::from(x.iter().fold(0.0f32, |m, v| m.max(v.abs())));
            let mut take = json!({ "file": rel, "line": id, "first": first, "beat": beat, "latency": num("latency").unwrap_or(0.0), "peak": r1(peak, 1000.0), "snr": r1(quality.snr, 10.0), "noise": r1(quality.noise, 10.0) });
            if sung {
                take["sung"] = json!(true);
                take["shift"] = json!(num("shift").unwrap_or(0.0) as i64);
            } else {
                take["pitch"] = json!(pitch);
            }
            {
                let _guard = TAKES.lock().unwrap();
                let mut all = ya::read_json(&d.join("takes.json")).filter(Value::is_object).unwrap_or_else(|| json!({}));
                all[&key] = take.clone();
                if let Err(e) = ya::write_json(&d.join("takes.json"), &all) {
                    return respond_json(req, 500, &json!({ "error": e }));
                }
            }
            let aligned = ya::align_new(&d, &key);
            respond_json(req, 200, &json!({ "key": key, "take": take, "align": aligned.as_ref().ok(), "align_error": aligned.as_ref().err() }));
        }
        (Method::Get, "/api/wav") => {
            let d = need_dir!();
            let key = q.get("key").cloned().unwrap_or_default();
            match known(&d, &key).then(|| std::fs::read(d.join("takes").join(format!("{key}.wav"))).ok()).flatten() {
                Some(bytes) => respond_wav(req, bytes),
                None => respond_json(req, 404, &json!({ "error": "not recorded" })),
            }
        }
        // 一条录音的波形、音高、每个字的位置
        (Method::Get, "/api/detail") => {
            let d = need_dir!();
            match take_detail(&d, q.get("key").map_or("", String::as_str)) {
                Ok(v) => respond_json(req, 200, &v),
                Err(e) => err(req, e),
            }
        }
        // 标"不用这一句"（训练时跳过），或者取消
        (Method::Post, "/api/exclude") => match read_body::<Value>(&mut req) {
            Ok(b) => {
                let d = need_dir!();
                let key = b["key"].as_str().unwrap_or("");
                let on = b["exclude"].as_bool().unwrap_or(true);
                let _guard = TAKES.lock().unwrap();
                let mut all = ya::read_json(&d.join("takes.json")).unwrap_or_else(|| json!({}));
                if all.get(key).is_none() {
                    return err(req, "no such take".into());
                }
                all[key]["exclude"] = json!(on);
                let mut aligned = ya::read_json(&d.join("align.json")).unwrap_or(Value::Null);
                if aligned["takes"].get(key).is_some() {
                    aligned["takes"][key]["exclude"] = json!(on);
                    let _ = ya::write_json(&d.join("align.json"), &aligned);
                }
                match ya::write_json(&d.join("takes.json"), &all) {
                    Ok(()) => respond_json(req, 200, &view()),
                    Err(e) => err(req, e),
                }
            }
            Err(e) => err(req, e),
        },
        (Method::Post, "/api/delete") => match read_body::<Value>(&mut req) {
            Ok(b) => {
                let d = need_dir!();
                let key = b["key"].as_str().unwrap_or("").to_string();
                let _guard = TAKES.lock().unwrap();
                let mut all = ya::read_json(&d.join("takes.json")).unwrap_or_else(|| json!({}));
                let Some(take) = all.as_object_mut().and_then(|m| m.remove(&key)) else { return err(req, "no such take".into()) };
                let _ = std::fs::remove_file(d.join("takes").join(take["file"].as_str().unwrap_or("?")));
                for ext in ["f0", "npz"] {
                    let _ = std::fs::remove_file(d.join("feats").join(format!("{}.{ext}", ya::flat(&key))));
                }
                let mut aligned = ya::read_json(&d.join("align.json")).unwrap_or(Value::Null);
                if aligned["takes"].as_object_mut().and_then(|m| m.remove(&key)).is_some() {
                    let _ = ya::write_json(&d.join("align.json"), &aligned);
                }
                match ya::write_json(&d.join("takes.json"), &all) {
                    Ok(()) => respond_json(req, 200, &view()),
                    Err(e) => err(req, e),
                }
            }
            Err(e) => err(req, e),
        },
        // 人在图上拖过的字的位置（`segs` 没给 = 回到自动对齐的）：记在 takes.json 里，重新对齐、训练都用它
        (Method::Post, "/api/segments") => match read_body::<Value>(&mut req) {
            Ok(b) => {
                let d = need_dir!();
                let key = b["key"].as_str().unwrap_or("").to_string();
                {
                    let _guard = TAKES.lock().unwrap();
                    let mut all = ya::read_json(&d.join("takes.json")).unwrap_or_else(|| json!({}));
                    if all.get(&key).is_none() {
                        return err(req, "no such take".into());
                    }
                    match b["segs"].as_array() {
                        Some(segs) => {
                            // 每个字：辅音开头 ≤ 元音开头 < 字尾，一个接一个不倒着
                            let mut clean: Vec<Value> = Vec::new();
                            let mut floor = 0.0f64;
                            for s in segs {
                                let (Some(a), Some(v), Some(e)) = (s["start"].as_f64(), s["vowel"].as_f64(), s["end"].as_f64()) else {
                                    return err(req, "segs: start, vowel and end for every syllable".into());
                                };
                                let a = a.max(floor);
                                let v = v.max(a);
                                let e = e.max(v + 0.02);
                                floor = e;
                                let r = |x: f64| (x * 1e4).round() / 1e4;
                                clean.push(json!({ "syl": s["syl"], "ini": "", "fin": "", "start": r(a), "vowel": r(v), "end": r(e) }));
                            }
                            all[&key]["segments"] = json!(clean);
                        }
                        None => {
                            if let Some(o) = all[&key].as_object_mut() {
                                o.remove("segments");
                            }
                        }
                    }
                    if let Err(e) = ya::write_json(&d.join("takes.json"), &all) {
                        return err(req, e);
                    }
                }
                match ya::align_new(&d, &key).and_then(|_| take_detail(&d, &key)) {
                    Ok(v) => respond_json(req, 200, &json!({ "detail": v, "state": view() })),
                    Err(e) => err(req, e),
                }
            }
            Err(e) => err(req, e),
        },
        // 全部对齐一遍（没变的用上次的）
        (Method::Post, "/api/align") => {
            let d = need_dir!();
            let force = q.get("force").is_some_and(|v| v == "1");
            match ya::align_singer(&d, force, &|_, _| {}) {
                Ok(r) => respond_json(req, 200, &json!({ "report": r, "state": view() })),
                Err(e) => err(req, e),
            }
        }
        // 导唱（内置人声照旋律唱这一句），或者让练好的模型唱这一句（?model=1）
        (Method::Get, "/api/guide") => {
            let d = need_dir!();
            let Some(line) = q.get("line").and_then(|id| line_of(&d, id)) else { return err(req, "line: a line of the list".into()) };
            let shift = q.get("shift").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0).clamp(-24, 24);
            let model = q.get("model").is_some_and(|v| v == "1");
            if model && !d.join(muser_engine::yssinger::FILE).is_file() {
                return err(req, "no trained model yet (train with the ddsp method first)".into());
            }
            match sing_line(&line, shift, model.then(|| format!("yssinger:{}", d.display()))) {
                Ok(bytes) => respond_wav(req, bytes),
                Err(e) => err(req, e),
            }
        }
        (Method::Post, "/api/train") => match read_body::<Value>(&mut req) {
            Ok(b) => {
                let d = need_dir!();
                match start_training(&d, &b) {
                    Ok(_) => respond_json(req, 200, &view()),
                    Err(e) => err(req, e),
                }
            }
            Err(e) => err(req, e),
        },
        (Method::Post, "/api/train/stop") => {
            let d = need_dir!();
            match stop_training(&d) {
                Ok(_) => respond_json(req, 200, &view()),
                Err(e) => err(req, e),
            }
        }
        _ => respond_json(req, 404, &json!({ "error": "not found" })),
    }
}

fn serve(state: State, port: u16, open: bool) -> Result<()> {
    let (server, port) = crate::web::bind(port)?;
    let url = format!("http://127.0.0.1:{port}/");
    println!("muser singer page started: {url}  (local only, no auth; Ctrl+C to quit)");
    match &state.dir {
        Some(d) => println!("singer: {}", d.display()),
        None => println!("no singer yet: choose or create one on the page"),
    }
    match singer_home() {
        Some(h) => println!("muser-singer (training): {}", h.display()),
        None => println!("muser-singer is not installed: recording and aligning work, training needs it ({REPO})"),
    }
    if open {
        crate::web::open_browser(&url);
    }
    let (server, state) = (Arc::new(server), Arc::new(Mutex::new(state)));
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
    fn reads_note_lists_and_project_ids() {
        assert_eq!(parse_pitches("C#3,E3 A3").unwrap(), vec![49, 52, 57]);
        assert!(parse_pitches("H3").is_err());
        assert_eq!(project_id(Path::new("/x/tiwochang.short.muser.json")), "tiwochang");
    }

    #[test]
    fn a_line_becomes_a_small_project_and_sings() {
        let line = json!({ "id": "a-001", "syllables": ["ni", "hao"], "tempo": 120, "melody": [{ "t": 0.0, "len": 0.4, "pitches": [[0.0, 57]] }, { "t": 0.5, "len": 0.9, "pitches": [[0.0, 59], [0.5, 60]] }] });
        let wav = sing_line(&line, 0, None).unwrap();
        // 两拍预备（1 秒）+ 1.4 秒 + 两拍 + 尾巴
        let seconds = (wav.len() - 44) as f64 / (48_000.0 * 4.0);
        assert!(&wav[..4] == b"RIFF" && (3.0..4.5).contains(&seconds), "{seconds}");
        assert!(sing_line(&json!({ "syllables": ["a"] }), 0, None).is_err());
    }
}
