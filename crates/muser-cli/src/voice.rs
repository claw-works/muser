//! `muser voice`：录自己的歌声音源。
//!
//! - `record <目录>`：打开一个本机网页，照着清单一个字一个字地唱（数拍、给音高、录音、当场检查、存盘、自动写 oto.ini）。
//!   清单可以是整张普通话音节表，也可以只是某个工程里唱到的字（`--for`），几分钟就能让自己的声音唱那首歌。
//! - `label <目录>`：别处录好的一批 `<字>.wav`，量一遍、写 oto.ini。
//! - `list`：打印录音清单。
//!
//! 录音在浏览器里做（麦克风只有浏览器好拿），原始采样发回来，由引擎量（见 `muser_engine::voice_record`）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use clap::Subcommand;
use muser_engine::{voice_record as vr, RenderSettings};
use serde_json::{json, Value};

use crate::web::{header, host_allowed, query, respond_json};

const PAGE: &str = include_str!("voice.html");

#[derive(Subcommand)]
pub enum VoiceCommand {
    /// Record your own singing voicebank in the browser, one syllable at a time, with a count-in, a guide note and a check of every take; the folder becomes a voicebank for "instrument": "ysvocal:<folder>".
    Record {
        /// The voicebank folder (created if missing; recording continues where it stopped).
        dir: PathBuf,
        /// Record only the syllables these projects sing (their notes' lyrics): a few minutes instead of the whole table.
        #[arg(long = "for", value_name = "PROJECT")]
        projects: Vec<String>,
        /// Record only these syllables (pinyin or kana, separated by spaces or commas).
        #[arg(long)]
        syllables: Option<String>,
        /// Which table to record when no project and no syllables are given: mandarin (about 400 syllables) or japanese (about 120 morae, in kana).
        #[arg(long, default_value = "mandarin")]
        language: String,
        /// The note to sing every syllable on (C3 … C5). Pick one in the middle of your comfortable range.
        #[arg(long, default_value = "C4")]
        pitch: String,
        /// The voicebank's name (character.txt). Defaults to the folder's name.
        #[arg(long)]
        name: Option<String>,
        /// Port.
        #[arg(long, default_value_t = 8741)]
        port: u16,
        /// Open the page in the system browser after starting.
        #[arg(long)]
        open: bool,
    },
    /// Measure recordings made elsewhere (a folder of <syllable>.wav, each sung from silence and held) and write oto.ini.
    Label {
        dir: PathBuf,
        /// The note they were sung on; measured from the recordings if not given.
        #[arg(long)]
        pitch: Option<String>,
    },
    /// Bring every recording of a voicebank to the same loudness (the recorder does this when a session ends).
    Level { dir: PathBuf },
    /// Print the recording list: the whole Mandarin table (or the Japanese one, --language japanese), or the syllables of the given projects.
    List {
        #[arg(long = "for", value_name = "PROJECT")]
        projects: Vec<String>,
        #[arg(long, default_value = "mandarin")]
        language: String,
    },
}

/// 录音清单：给了工程就是工程里唱到的字，给了 `--syllables` 就是那些，都没给是整张音节表。
fn reclist(projects: &[String], syllables: Option<&str>, language: &str) -> Result<Vec<String>> {
    let japanese = match language.trim().to_ascii_lowercase().as_str() {
        "mandarin" | "pinyin" | "zh" | "chinese" => false,
        "japanese" | "ja" | "jp" | "kana" => true,
        other => return Err(anyhow!("--language {other}: mandarin or japanese")),
    };
    let mut list: Vec<String> = Vec::new();
    for p in projects {
        let text = std::fs::read_to_string(p).with_context(|| format!("failed to read the project file: {p}"))?;
        let project = muser_core::Project::from_json(&text).with_context(|| format!("failed to parse the project JSON: {p}"))?;
        for s in vr::syllables_of(&project) {
            if !list.contains(&s) {
                list.push(s);
            }
        }
    }
    if let Some(text) = syllables {
        for s in text.split(|c: char| c == ',' || c.is_whitespace()).filter_map(vr::syllable) {
            if !list.contains(&s) {
                list.push(s);
            }
        }
    }
    if projects.is_empty() && syllables.is_none() {
        list = if japanese { muser_engine::japanese::table().into_iter().map(str::to_string).collect() } else { vr::mandarin() };
    }
    if list.is_empty() {
        return Err(anyhow!("nothing to record: the projects have no lyrics (notes with \"lyric\")"));
    }
    Ok(list)
}

/// 细的那一遍（可选）：歌里紧接着唱的两拍（日语的连续音，`a か`）。先把一拍一拍的录完就能唱；
/// 再录这些，字和字之间用的是录下来的过渡，更连。
fn links(projects: &[String]) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for p in projects {
        let Some(project) = std::fs::read_to_string(p).ok().and_then(|t| muser_core::Project::from_json(&t).ok()) else { continue };
        for s in vr::links_of(&project) {
            if !list.contains(&s) {
                list.push(s);
            }
        }
    }
    list
}

/// 工程里每个唱到的音节第一次出现在哪一句歌词里（工程的 `lyrics` 和音符对得上的时候才有汉字）。
fn words_of(projects: &[String]) -> HashMap<String, (Vec<(String, String)>, usize)> {
    let mut out = HashMap::new();
    for p in projects {
        let Some(project) = std::fs::read_to_string(p).ok().and_then(|t| muser_core::Project::from_json(&t).ok()) else { continue };
        for line in muser_engine::lyric::karaoke(&project) {
            // 和音符对不上时显示的就是音节本身：没有汉字可看，不要
            if line.tokens.iter().all(|t| t.text == t.syllable) {
                continue;
            }
            let pairs: Vec<(String, String)> = line.tokens.iter().map(|t| (t.text.clone(), t.syllable.clone())).collect();
            for (k, t) in line.tokens.iter().enumerate() {
                for s in t.syllable.split('>').filter_map(vr::syllable) {
                    out.entry(s).or_insert_with(|| (pairs.clone(), k));
                }
            }
        }
    }
    out
}

pub fn run(command: VoiceCommand) -> Result<()> {
    match command {
        VoiceCommand::Record { dir, projects, syllables, language, pitch, name, port, open } => {
            let key = vr::parse_note(&pitch)
                .filter(|k| (36.0..=84.0).contains(k))
                .ok_or_else(|| anyhow!("--pitch {pitch}: write a note name between C2 and C6, like C4 or A3"))?;
            let mut list = reclist(&projects, syllables.as_deref(), &language)?;
            list.extend(links(&projects));
            let name = name.unwrap_or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "my voice".into()));
            // 页面上显示在录哪首歌：工程的名字（没写名字用文件名）
            let titles: Vec<String> = projects
                .iter()
                .map(|p| {
                    let named = std::fs::read_to_string(p)
                        .ok()
                        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                        .and_then(|v| v["name"].as_str().map(str::to_string));
                    named
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| std::path::Path::new(p).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
                })
                .collect();
            let words = words_of(&projects);
            serve(State { dir, name, pitch: key, list, projects, titles, words, tried: None }, port, open)
        }
        VoiceCommand::Label { dir, pitch } => {
            let key = match pitch {
                Some(p) => Some(vr::parse_note(&p).ok_or_else(|| anyhow!("--pitch {p}: write a note name like C4"))?),
                None => None,
            };
            let (key, takes) = vr::label(&dir, key).map_err(|e| anyhow!(e))?;
            let good = takes.iter().filter(|t| t.problems.is_empty()).count();
            for t in &takes {
                let mark = if !t.problems.is_empty() {
                    "✗"
                } else if !t.warnings.is_empty() {
                    "!"
                } else {
                    "✓"
                };
                let notes: Vec<&str> = t.problems.iter().chain(&t.warnings).map(String::as_str).collect();
                println!(
                    "{mark} {:<8} consonant {:>4.0} ms, sung {:>5.0} ms, {}  {}",
                    t.syllable,
                    t.vowel_ms - t.start_ms,
                    t.end_ms - t.vowel_ms,
                    t.note.clone().unwrap_or_else(|| "-".into()),
                    notes.join("; ")
                );
            }
            println!("\n{good} of {} recordings labelled on {} -> {}", takes.len(), vr::note_name(key), dir.join("oto.ini").display());
            println!("sing with it: \"instrument\": \"ysvocal:{}\"", dir.display());
            Ok(())
        }
        VoiceCommand::Level { dir } => {
            let l = vr::level(&dir).map_err(|e| anyhow!(e))?;
            println!(
                "{} recordings, {} rewritten: vowels now at {:.1} dBFS (they were {:+.1} … {:+.1} dB from that)",
                l.takes, l.changed, l.target_db, l.lowest_db, l.highest_db
            );
            Ok(())
        }
        VoiceCommand::List { projects, language } => {
            let list = reclist(&projects, None, &language)?;
            println!("{}", list.join(" "));
            let fine = links(&projects);
            if !fine.is_empty() {
                println!("\noptional, for smoother joins ({} pairs sung one into the other):\n{}", fine.len(), fine.join(", "));
            }
            eprintln!("{} syllables", list.len());
            Ok(())
        }
    }
}

struct State {
    dir: PathBuf,
    name: String,
    pitch: f64,
    list: Vec<String>,
    projects: Vec<String>,
    titles: Vec<String>,
    /// 每个字在歌里第一次出现的那一句：（这一句的字和各自的音节，这个字是第几个）。页面上把汉字和整句一起亮出来。
    words: HashMap<String, (Vec<(String, String)>, usize)>,
    /// 上一次试唱出来的 wav（"另存为"存的就是它）。
    tried: Option<Vec<u8>>,
}

impl State {
    fn view(&self) -> Value {
        // 以前录过的（不管录在哪个音高上）都算录了：音源是一首歌一首歌攒起来的
        let done = vr::recorded_anywhere(&self.dir, self.pitch);
        json!({
            "name": self.name,
            "dir": self.dir.display().to_string(),
            "pitch": self.pitch,
            "note": vr::note_name(self.pitch),
            "list": self.list.iter().map(|s| {
                let (line, at) = self.words.get(s.split('@').next().unwrap_or(s)).map_or((Value::Null, Value::Null), |(l, k)| (json!(l), json!(k)));
                // 日语的一拍：旁边带上罗马字
                let romaji = muser_engine::japanese::is_kana_text(s).then(|| muser_engine::japanese::morae(s).map(|m| m.join(""))).flatten();
                // 连着唱的两拍（`a か`）：页面上显示要唱的「あか」，旁边是罗马字；它是可选的
                if let Some((v, mora)) = vr::link(s) {
                    let show = format!("{}{mora}", vr::vowel_kana(v));
                    let romaji = muser_engine::japanese::morae(&mora).map(|m| format!("{}·{}", if v == 'n' { "n".to_string() } else { v.to_string() }, m.join("")));
                    return json!({ "s": s, "done": done.contains_key(s), "on": done.get(s).map(|k| vr::note_name(*k)), "line": Value::Null, "at": Value::Null,
                        "romaji": romaji, "link": true, "show": show });
                }
                json!({ "s": s, "done": done.contains_key(s), "on": done.get(s).map(|k| vr::note_name(*k)), "line": line, "at": at, "romaji": romaji })
            }).collect::<Vec<_>>(),
            "bank": done.len(),
            "projects": self.projects,
            "titles": self.titles,
        })
    }
}

/// 试唱：给了工程就把工程里有歌词的音轨换成这个音源渲染；没给就把录好的头十几个字顺着五声音阶唱一遍。返回 wav 文件的字节。
/// 试唱的音频默认存到哪儿：工程旁边 `<工程名>.sung.wav`；没带工程就在音源文件夹旁边 `<音源名>.sung.wav`
/// （不放进音源文件夹里：那里面的 wav 都是录的字）。
fn try_file(st: &State) -> PathBuf {
    match st.projects.first() {
        Some(p) => {
            // 页面上要给人看、给人改：写成完整的路径
            let p = std::path::absolute(p).unwrap_or_else(|_| PathBuf::from(p));
            let p = p.as_path();
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let stem = name.strip_suffix(".muser.json").or_else(|| name.strip_suffix(".json")).unwrap_or(&name);
            p.with_file_name(format!("{stem}.sung.wav"))
        }
        None => {
            let name = st.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "voice".into());
            st.dir.with_file_name(format!("{name}.sung.wav"))
        }
    }
}

#[derive(serde::Deserialize)]
struct SaveBody {
    #[serde(default)]
    path: String,
}

fn try_sing(st: &State) -> Result<Vec<u8>, String> {
    let spec = format!("ysvocal:{}", st.dir.display());
    let done: Vec<String> = vr::recorded_anywhere(&st.dir, st.pitch).into_keys().collect();
    if done.is_empty() {
        return Err("nothing recorded yet".into());
    }
    let project: muser_core::Project = match st.projects.first() {
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
            let mut v: Value = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
            for t in v["tracks"].as_array_mut().into_iter().flatten() {
                // 唱歌的音轨：音符带歌词，或者 ABC 里有 `w:` 行（clips 里的、分段落写的 parts 里的）
                let sung = |c: &Value| {
                    c["notes"].as_array().into_iter().flatten().any(|n| n["lyric"].is_string()) || c["abc"].as_str().is_some_and(|a| a.contains("\nw:"))
                };
                let sings = t["clips"].as_array().into_iter().flatten().any(sung) || t["parts"].as_object().into_iter().flat_map(|p| p.values()).any(sung);
                if sings && !t["instrument"].as_str().is_some_and(|i| i.starts_with("ysvocal:")) {
                    t["instrument"] = json!(spec);
                    if let Some(o) = t.as_object_mut() {
                        o.remove("instrument_params");
                        o.remove("muted");
                    }
                }
            }
            serde_json::from_value::<muser_core::Project>(v).map_err(|e| e.to_string())?.at_file(path)
        }
        None => {
            let scale = [0, 2, 4, 7, 9, 12, 9, 7, 4, 2, 0];
            let order: Vec<&String> = st.list.iter().filter(|s| done.contains(s)).take(scale.len()).collect();
            let notes: Vec<Value> = order
                .iter()
                .enumerate()
                .map(|(i, s)| json!({ "pitch": st.pitch as i64 - 2 + scale[i], "start": i as f64, "length": if i + 1 == order.len() { 2.0 } else { 0.95 }, "velocity": 0.8, "lyric": s }))
                .collect();
            let v = json!({ "name": "voice-try", "tempo": 100, "tracks": [{ "name": "voice", "instrument": spec, "effects": [{ "type": "reverb", "mix": 0.18 }],
                "clips": [{ "start": 0, "length": order.len() as f64 + 3.0, "notes": notes }] }] });
            serde_json::from_value(v).map_err(|e| e.to_string())?
        }
    };
    let sr = 48_000u32;
    let audio =
        muser_engine::render(&project, RenderSettings { sample_rate: sr, tail_seconds: 1.5, ..RenderSettings::default() }).map_err(|e| format!("{e}"))?;
    Ok(wav_bytes(&crate::poly::pcm16(&audio), sr, 2))
}

/// 示范：内置歌声在要录的音高上把这个字唱一遍（机器声，听个发音和音高的大概）。假名按日语唱，拼音按拼音唱。
fn say(st: &State, syllable: &str) -> Result<Vec<u8>, String> {
    let voice = match st.pitch as i64 {
        ..=52 => "yinse.voice.bass",
        53..=62 => "yinse.voice.tenor",
        63..=69 => "yinse.voice.alto",
        _ => "yinse.voice.soprano",
    };
    let lyric = syllable.split('@').next().unwrap_or(syllable);
    // 连着唱的两拍：前一拍半秒，后一拍拖住
    let notes = match vr::link(syllable) {
        Some((v, mora)) => json!([{ "pitch": st.pitch as i64, "start": 0.15, "length": 0.5, "velocity": 0.8, "lyric": vr::vowel_kana(v) },
            { "pitch": st.pitch as i64, "start": 0.65, "length": 1.1, "velocity": 0.8, "lyric": mora }]),
        None => json!([{ "pitch": st.pitch as i64, "start": 0.15, "length": 1.1, "velocity": 0.8, "lyric": lyric }]),
    };
    let v = json!({ "name": "say", "tempo": 60, "tracks": [{ "name": "voice", "instrument": voice, "instrument_params": { "vibrato_depth": 0 },
        "clips": [{ "start": 0, "length": 2.5, "notes": notes }] }] });
    let project: muser_core::Project = serde_json::from_value(v).map_err(|e| e.to_string())?;
    let sr = 48_000u32;
    let audio =
        muser_engine::render(&project, RenderSettings { sample_rate: sr, tail_seconds: 0.3, ..RenderSettings::default() }).map_err(|e| format!("{e}"))?;
    Ok(wav_bytes(&crate::poly::pcm16(&audio), sr, 2))
}

/// 16 位 PCM 包成一个 wav 文件。
pub(crate) fn wav_bytes(pcm: &[u8], sr: u32, channels: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(pcm.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sr.to_le_bytes());
    out.extend_from_slice(&(sr * u32::from(channels) * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

fn respond_wav(req: tiny_http::Request, bytes: Vec<u8>) {
    let r = tiny_http::Response::from_data(bytes).with_header(header("Content-Type", "audio/wav")).with_header(header("Cache-Control", "no-store"));
    let _ = req.respond(r);
}

fn handle(mut req: tiny_http::Request, port: u16, state: &Mutex<State>) {
    use tiny_http::Method;
    if !host_allowed(&req, port) {
        respond_json(req, 403, &json!({ "error": "only requests from the local page are accepted" }));
        return;
    }
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("").to_string();
    let q = query(&url);
    let err = |req: tiny_http::Request, e: String| respond_json(req, 400, &json!({ "error": e }));
    // 清单里有的字才收（文件名由它来，不让网页随便写文件）
    let syllable = |st: &State| q.get("s").and_then(|s| vr::entry(&crate::poly::percent_decode(s).replace('+', " "))).filter(|s| st.list.contains(s));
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
        (Method::Get, "/api/state") => respond_json(req, 200, &state.lock().unwrap().view()),
        (Method::Post, "/api/pitch") => {
            let mut st = state.lock().unwrap();
            match q.get("note").and_then(|n| vr::parse_note(&n.replace("%23", "#"))).filter(|k| (36.0..=84.0).contains(k)) {
                Some(k) => {
                    st.pitch = k;
                    respond_json(req, 200, &st.view());
                }
                None => err(req, "note: a note name between C2 and C6".into()),
            }
        }
        (Method::Post, "/api/take") => {
            // 原始采样：单声道 32 位浮点，小端；采样率在 ?sr=
            let mut body = Vec::new();
            if std::io::Read::read_to_end(&mut req.as_reader(), &mut body).is_err() {
                return err(req, "failed to read the recording".into());
            }
            let sr = q.get("sr").and_then(|v| v.parse::<u32>().ok()).filter(|v| (8_000..=192_000).contains(v));
            let st = state.lock().unwrap();
            let (Some(s), Some(sr)) = (syllable(&st), sr) else { return err(req, "s (a syllable of the list) and sr are required".into()) };
            if body.len() < 4 * 2_000 || body.len() > 4 * 192_000 * 20 {
                return err(req, "the recording is empty or too long".into());
            }
            let x: Vec<f32> =
                body.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).map(|v| if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }).collect();
            let take = vr::analyze(&x, f64::from(sr), &s, Some(st.pitch));
            // 没通过的那一条留一份在临时目录里（每个字只留最后一条）：说"明明唱对了却过不了"的时候，有录音可查
            if !take.problems.is_empty() {
                let dir = std::env::temp_dir().join("muser-voice-rejected");
                if std::fs::create_dir_all(&dir).is_ok() {
                    let pcm: Vec<u8> = x.iter().flat_map(|v| ((v * 32767.0) as i16).to_le_bytes()).collect();
                    let _ = std::fs::write(dir.join(format!("{s}.wav")), wav_bytes(&pcm, sr, 1));
                    let _ = std::fs::write(dir.join(format!("{s}.txt")), take.problems.join("\n"));
                }
            }
            let saved = match take.problems.is_empty() {
                true => match vr::save(&st.dir, &st.name, st.pitch, &take, &x, sr) {
                    Ok(_) => true,
                    Err(e) => return respond_json(req, 500, &json!({ "error": e })),
                },
                false => false,
            };
            respond_json(req, 200, &json!({ "take": take, "saved": saved, "seconds": x.len() as f64 / f64::from(sr) }));
        }
        (Method::Get, "/api/say") => {
            let s = req.url().split_once("s=").map(|(_, v)| v.split('&').next().unwrap_or(v).to_string()).unwrap_or_default();
            let s = crate::poly::percent_decode(&s);
            match say(&state.lock().unwrap(), &s) {
                Ok(bytes) => respond_wav(req, bytes),
                Err(e) => respond_json(req, 400, &json!({ "error": e })),
            }
        }
        (Method::Get, "/api/wav") => {
            let st = state.lock().unwrap();
            let on = |s: &String| vr::recorded_anywhere(&st.dir, st.pitch).get(s).copied().unwrap_or(st.pitch);
            match syllable(&st).map(|s| vr::set_dir(&st.dir, on(&s)).join(format!("{s}.wav"))).and_then(|p| std::fs::read(p).ok()) {
                Some(bytes) => respond_wav(req, bytes),
                None => respond_json(req, 404, &json!({ "error": "not recorded" })),
            }
        }
        (Method::Post, "/api/delete") => {
            let st = state.lock().unwrap();
            match syllable(&st) {
                Some(s) => match vr::remove(&st.dir, vr::recorded_anywhere(&st.dir, st.pitch).get(&s).copied().unwrap_or(st.pitch), &s) {
                    Ok(()) => respond_json(req, 200, &st.view()),
                    Err(e) => respond_json(req, 500, &json!({ "error": e })),
                },
                None => err(req, "s: a syllable of the list".into()),
            }
        }
        (Method::Post, "/api/level") => {
            let st = state.lock().unwrap();
            match vr::level(&st.dir) {
                Ok(l) => respond_json(req, 200, &json!(l)),
                Err(e) => err(req, e),
            }
        }
        (Method::Post, "/api/try") => {
            let mut st = state.lock().unwrap();
            match try_sing(&st) {
                Ok(bytes) => {
                    st.tried = Some(bytes.clone());
                    respond_wav(req, bytes)
                }
                Err(e) => err(req, e),
            }
        }
        // "另存为"：默认存到哪儿
        (Method::Get, "/api/try/file") => {
            let st = state.lock().unwrap();
            respond_json(req, 200, &json!({ "path": try_file(&st).display().to_string() }));
        }
        // 把试唱的音频存成文件（点了才存）。还没试唱过就先唱一遍。
        (Method::Post, "/api/try/save") => match crate::web::read_body::<SaveBody>(&mut req) {
            Ok(b) => {
                let mut st = state.lock().unwrap();
                let path = if b.path.trim().is_empty() { try_file(&st) } else { PathBuf::from(muser_engine::plugin::expand_home(b.path.trim()).into_owned()) };
                let path = if path.extension().is_some() { path } else { path.with_extension("wav") };
                let bytes = match st.tried.clone() {
                    Some(b) => Ok(b),
                    None => try_sing(&st),
                };
                match bytes.and_then(|bytes| {
                    std::fs::write(&path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
                    Ok(bytes)
                }) {
                    Ok(bytes) => {
                        let seconds = bytes.len().saturating_sub(44) as f64 / (48_000.0 * 4.0);
                        st.tried = Some(bytes);
                        respond_json(req, 200, &json!({ "path": path.display().to_string(), "seconds": seconds }))
                    }
                    Err(e) => err(req, e),
                }
            }
            Err(e) => err(req, e),
        },
        _ => respond_json(req, 404, &json!({ "error": "not found" })),
    }
}

fn serve(state: State, port: u16, open: bool) -> Result<()> {
    let (server, port) = crate::web::bind(port)?;
    let url = format!("http://127.0.0.1:{port}/");
    let done = vr::recorded_anywhere(&state.dir, state.pitch).keys().filter(|s| state.list.contains(s)).count();
    println!("muser voice recorder started: {url}  (local only, no auth; Ctrl+C to quit)");
    println!(
        "voicebank: {} ({}; new takes on {}; {done} of these {} syllables are already recorded, {} to go)",
        state.dir.display(),
        state.name,
        vr::note_name(state.pitch),
        state.list.len(),
        state.list.len() - done
    );
    println!("when you are done: \"instrument\": \"ysvocal:{}\"", state.dir.display());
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
    fn the_list_comes_from_syllables_or_the_table() {
        assert_eq!(reclist(&[], Some("Ba1, ma zhong"), "mandarin").unwrap(), vec!["ba", "ma", "zhong"]);
        assert!(reclist(&[], None, "mandarin").unwrap().len() > 400);
        // 日语：整张表是假名；片假名也收，存成平假名
        let ja = reclist(&[], None, "japanese").unwrap();
        assert!(ja.len() > 110 && ja.contains(&"きゃ".to_string()) && ja[0] == "あ");
        assert_eq!(reclist(&[], Some("カ き ん"), "japanese").unwrap(), vec!["か", "き", "ん"]);
    }

    #[test]
    fn each_syllable_gets_its_character_and_line() {
        let p = std::env::temp_dir().join(format!("muser-voice-words-{}.muser.json", std::process::id()));
        let notes: Vec<_> = ["ni", "hao", "ma"].iter().enumerate().map(|(i, l)| json!({ "pitch": 60, "start": i, "length": 1, "lyric": l })).collect();
        let v = json!({ "name": "t", "tempo": 120, "lyrics": "你好吗", "tracks": [{ "name": "v", "instrument": "yinse.voice.tenor", "clips": [{ "start": 0, "length": 4, "notes": notes }] }] });
        std::fs::write(&p, v.to_string()).unwrap();
        let w = words_of(&[p.display().to_string()]);
        let _ = std::fs::remove_file(&p);
        let (line, at) = &w["hao"];
        assert_eq!((line[*at].0.as_str(), line.len()), ("好", 3));
    }

    #[test]
    fn wav_header_is_44_bytes() {
        let w = wav_bytes(&[0; 8], 48_000, 2);
        assert_eq!(w.len(), 52);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes([w[40], w[41], w[42], w[43]]), 8);
    }
}
