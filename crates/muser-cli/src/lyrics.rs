//! `muser lyrics edit <工程>`：唱词（旋律）编辑器，本地网页。
//!
//! 卷帘上每个音符显示它唱的字；拖位置、时值、音高，改字，加减音符，力度条；别的唱歌的轨半透明叠在后面。
//! 试听用内置歌声（快，按一下就响）或这条轨自己的音源。存的时候写回工程（这条轨变成一个片段、逐个音符）
//! 和工程旁边的歌词文件 `<工程名>.lyrics.txt`。规划见 TODO.md"歌词文件与唱词（旋律）编辑器"。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use clap::Subcommand;
use muser_engine::RenderSettings;
use serde_json::{json, Value};

use crate::web::{header, host_allowed, read_body, respond_json};

const PAGE: &str = include_str!("lyrics.html");
/// 汉字 → 拼音（不带声调）：GB2312 的 6763 个字，每行"字 读音 读音…"，头一个是最常见的读法。
/// 从 pypinyin（MIT）生成：多音字只留词里真的用到的读法（按用得多少排），ü 写成 v（lv、nv、lve、nve）。
const HANZI: &str = include_str!("hanzi.txt");

/// 一个汉字的读音（头一个最常见）；表里没有的字是空的。
fn readings(ch: char) -> Vec<&'static str> {
    static TABLE: std::sync::OnceLock<std::collections::HashMap<char, Vec<&'static str>>> = std::sync::OnceLock::new();
    TABLE
        .get_or_init(|| {
            HANZI
                .lines()
                .filter_map(|l| {
                    let mut parts = l.split(' ');
                    let ch = parts.next()?.chars().next()?;
                    Some((ch, parts.collect()))
                })
                .collect()
        })
        .get(&ch)
        .cloned()
        .unwrap_or_default()
}

/// 一段歌词里要唱的字和各自的读音（段落标记、括号里的、标点不算）。
fn pinyin_of(text: &str) -> Vec<Value> {
    text.lines().flat_map(sung_chars).map(|c| json!({ "char": c.to_string(), "readings": readings(c) })).collect()
}

#[derive(Subcommand)]
pub enum LyricsCommand {
    /// Open the lyric and melody editor for a project's sung tracks: a piano roll with the syllable on every note (local web page, 127.0.0.1 only).
    Edit {
        project: String,
        /// Port.
        #[arg(long, default_value_t = 8743)]
        port: u16,
        /// Open the page in the system browser after starting.
        #[arg(long)]
        open: bool,
    },
    /// Write the lyric file next to a project (<name>.lyrics.txt): the lines of text with the syllables sung under each.
    Write { project: String },
    /// Print the pinyin of Chinese lyrics, line by line (the syllables to put on the notes). A character with several readings
    /// gets the most common one, the others in brackets: check those.
    Pinyin {
        /// The lyrics (or a file of lyrics).
        text: String,
    },
}

pub fn run(command: LyricsCommand) -> Result<()> {
    match command {
        LyricsCommand::Edit { project, port, open } => serve(PathBuf::from(project), port, open),
        LyricsCommand::Pinyin { text } => {
            // 给的是一个文件就读它；歌词文件里的拼音行、注释不算
            let text = match std::fs::read_to_string(&text) {
                Ok(t) => words_of_file(&t),
                Err(_) => text,
            };
            for line in text.lines() {
                let chars = sung_chars(line);
                if chars.is_empty() {
                    println!("{line}");
                    continue;
                }
                let syl: Vec<String> = chars
                    .iter()
                    .map(|&c| match readings(c).as_slice() {
                        [] => "?".to_string(),
                        [one] => one.to_string(),
                        [first, rest @ ..] => format!("{first}[{}]", rest.join("/")),
                    })
                    .collect();
                println!("{line}\n{}", syl.join(" "));
            }
            Ok(())
        }
        LyricsCommand::Write { project } => {
            let path = PathBuf::from(project);
            let state = load(&path)?;
            let out = lyric_file(&path);
            std::fs::write(&out, lyric_text(&state)).with_context(|| format!("failed to write {}", out.display()))?;
            println!("{}", out.display());
            Ok(())
        }
    }
}

/// 整首渲染出来放在哪儿：工程旁边，`song.muser.json` → `song.wav`。
fn mix_file(project: &Path) -> PathBuf {
    lyric_file(project).with_extension("").with_extension("wav")
}

/// 没保存的改动存在哪儿：本机的缓存目录里，每个工程一个文件（按工程的完整路径起名）。
/// 页面隔几秒存一次；浏览器关了、编辑器被重启了，下次打开这个工程时可以接着改。保存以后就删掉。
fn draft_file(project: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let full = std::path::absolute(project).unwrap_or_else(|_| project.to_path_buf());
    let mut h = std::collections::hash_map::DefaultHasher::new();
    full.hash(&mut h);
    let stem = full.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    muser_engine::plugin::cache_dir().join("lyrics-drafts").join(format!("{stem}.{:016x}.json", h.finish()))
}

/// 歌词文件放在哪儿：工程旁边，`song.muser.json` → `song.lyrics.txt`。
fn lyric_file(project: &Path) -> PathBuf {
    let name = project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = name.strip_suffix(".muser.json").or_else(|| name.strip_suffix(".json")).unwrap_or(&name);
    project.with_file_name(format!("{stem}.lyrics.txt"))
}

/// 读工程，把唱歌的轨铺开成音符（拍是从工程开头算的；音高是实际唱的音高——工程的整体移调已经算进去了）。返回给页面的状态。
fn load(path: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(path).with_context(|| format!("failed to read the project file: {}", path.display()))?;
    let project = muser_core::Project::from_json(&text).with_context(|| format!("failed to parse the project JSON: {}", path.display()))?.at_file(path);
    let arranged = muser_engine::arrange::arranged(&project).map_err(|e| anyhow!(e))?;
    let mut tracks = Vec::new();
    let mut end = 0f64;
    for (ti, t) in arranged.tracks.iter().enumerate() {
        let mut notes: Vec<Value> = Vec::new();
        for (ci, c) in t.clips.iter().enumerate() {
            end = end.max(c.start.0 + c.length.0);
            for n in muser_engine::clip_notes(&arranged, ti, ci).unwrap_or_default() {
                let mut v = serde_json::to_value(&n)?;
                v["start"] = json!(c.start.0 + n.start.0);
                notes.push(v);
            }
        }
        if notes.iter().any(|n| n["lyric"].is_string()) {
            notes.sort_by(|a, b| a["start"].as_f64().unwrap_or(0.0).total_cmp(&b["start"].as_f64().unwrap_or(0.0)));
            tracks.push(json!({ "index": ti, "name": t.name, "instrument": t.instrument, "params": t.instrument_params, "notes": notes }));
        }
    }
    if tracks.is_empty() {
        return Err(anyhow!("{}: no track sings (no note has a \"lyric\")", path.display()));
    }
    // 歌词有两处：工程里的 `lyrics` 和旁边的歌词文件。谁后改的听谁的——
    // 人在编辑器外面改了歌词文件（它比工程文件新）：用歌词文件；工程后改过（agent 改了工程里的歌词、没动歌词文件）：用工程里的。
    // 编辑器自己存的时候先写工程、紧跟着写歌词文件，两个差不到一秒：这时两边一样，用哪个都行。
    // （原来一律歌词文件优先：agent 在工程里补了一行歌词，编辑器一打开又读回旧的歌词文件，一保存就把补的那行盖掉了。）
    let stamp = |p: &Path| std::fs::metadata(p).ok().and_then(|m| m.modified().ok());
    let file_newer = match (stamp(&lyric_file(path)), stamp(path)) {
        (Some(f), Some(p)) => f.duration_since(p).is_ok_and(|d| d.as_secs_f64() > 2.0),
        (Some(_), None) => true,
        _ => false,
    };
    let from_file = std::fs::read_to_string(lyric_file(path)).ok().map(|t| words_of_file(&t));
    let words = match (from_file, project.lyrics.clone()) {
        (Some(f), Some(p)) => {
            if file_newer {
                f
            } else {
                p
            }
        }
        (f, p) => f.or(p).unwrap_or_default(),
    };
    let meter = project.time_signature;
    Ok(json!({
        "name": project.name,
        "file": path.display().to_string(),
        "lyric_file": lyric_file(path).display().to_string(),
        "mix_file": mix_file(path).display().to_string(),
        "mix_exists": mix_file(path).exists(),
        "tempo": project.tempo,
        "transpose": project.transpose,
        "beats_per_bar": f64::from(meter.numerator) * 4.0 / f64::from(meter.denominator),
        "length": end,
        // 工程文件上一次是什么时候改的：没保存的改动（草稿）是照着哪一版改的，靠它认
        "modified": modified_of(path),
        "words": words,
        "tracks": tracks,
    }))
}

/// 歌词文件里给人看的那些行（去掉拼音行和注释）：段落标记、汉字行。
fn words_of_file(text: &str) -> String {
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        // 拼音行：只有 ASCII（字母、空格、@ > - + 这些）
        .filter(|l| l.trim().is_empty() || l.trim_start().starts_with('[') || !l.is_ascii())
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// 一行歌词里要唱的字：去掉段落标记 `[..]`、括号里的说明、标点、空格、ASCII。
fn sung_chars(line: &str) -> Vec<char> {
    let mut out = Vec::new();
    let (mut square, mut round) = (0, 0);
    for c in line.chars() {
        match c {
            '[' => square += 1,
            ']' => square -= 1,
            '（' | '(' => round += 1,
            '）' | ')' => round -= 1,
            _ if square > 0 || round > 0 => {}
            _ if c.is_ascii() || c.is_whitespace() => {}
            _ if "，。、；：？！…—·「」『』《》“”‘’～".contains(c) => {}
            _ => out.push(c),
        }
    }
    out
}

/// 一行歌词要几个音符：汉字一字一个；假名一拍一个（きゅ、ゔぁ 是一拍，っ 跟着前一拍）。
fn sung_count(line: &str) -> usize {
    let chars = sung_chars(line);
    let joins = |i: usize| i > 0 && "ゃゅょぁぃぅぇぉゎっャュョァィゥェォヮッ".contains(chars[i]) && ('\u{3041}'..='\u{30ff}').contains(&chars[i - 1]);
    (0..chars.len()).filter(|&i| !joins(i)).count()
}

/// 歌词文件的内容：每行汉字下面一行它唱的音节（按第一条唱歌的轨的顺序对上；字数对不上时把音节整个列在最后）。
fn lyric_text(state: &Value) -> String {
    let words = state["words"].as_str().unwrap_or_default();
    let sung: Vec<&str> =
        state["tracks"][0]["notes"].as_array().into_iter().flatten().filter_map(|n| n["lyric"].as_str()).filter(|l| *l != "_" && *l != "+").collect();
    let total: usize = words.lines().map(sung_count).sum();
    let mut out =
        format!("# {}\n# 每行歌词下面是它唱的音节（拼音）。改了字以后用 `muser lyrics edit` 把音符对上。\n\n", state["name"].as_str().unwrap_or_default());
    if total == sung.len() && total > 0 {
        let mut at = 0;
        for line in words.lines() {
            let n = sung_count(line);
            out.push_str(line);
            out.push('\n');
            if n > 0 {
                out.push_str(&sung[at..at + n].join(" "));
                out.push('\n');
                at += n;
            }
        }
    } else {
        out.push_str(words);
        if !words.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&format!("# 唱的音节（{} 个，和上面的字数 {} 对不上，没法逐行对）：\n{}\n", sung.len(), total, sung.join(" ")));
    }
    out
}

#[derive(serde::Deserialize)]
struct TrackBody {
    index: usize,
    notes: Vec<Value>,
}

#[derive(serde::Deserialize)]
struct PreviewBody {
    tracks: Vec<TrackBody>,
    from: f64,
    to: f64,
    /// "builtin"：内置歌声；"own"：这条轨自己的乐器。
    #[serde(default)]
    voice: String,
    /// 把伴奏的这一段叠进来。
    #[serde(default)]
    backing: bool,
}

/// 伴奏：工程里不唱歌的那些轨，经它们自己的效果、总线和母带整首渲染一遍，放在内存里；
/// 试听时切出那一段和歌声叠在一起。编辑器不改这些轨，所以开头渲染一次就够（工程在外面改过可以重新渲染）。
enum Backing {
    Rendering,
    Ready(Arc<[Vec<f32>; 2]>, f64),
    /// 工程里没有别的轨
    None,
    Failed(String),
}

const SR: u32 = 48_000;

fn render_backing(path: &Path) -> Result<Option<[Vec<f32>; 2]>, String> {
    let state = load(path).map_err(|e| format!("{e:#}"))?;
    let sung: Vec<usize> = state["tracks"].as_array().into_iter().flatten().filter_map(|t| t["index"].as_u64()).map(|i| i as usize).collect();
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut file: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let tracks = file["tracks"].as_array_mut().ok_or("the project has no tracks")?;
    if tracks.len() <= sung.len() {
        return Ok(None);
    }
    // 唱歌的轨静音（不删：别的地方按序号指着轨）
    for &i in &sung {
        tracks[i]["muted"] = json!(true);
    }
    let project = muser_core::Project::from_json(&file.to_string()).map_err(|e| format!("{e}"))?.at_file(path);
    let audio = muser_engine::render(&project, RenderSettings { sample_rate: SR, ..RenderSettings::default() }).map_err(|e| format!("{e}"))?;
    Ok(Some([audio.channel(0).to_vec(), audio.channel(1).to_vec()]))
}

/// 在后台渲染伴奏，渲染完换上。
fn start_backing(path: Arc<PathBuf>, backing: Arc<Mutex<Backing>>) {
    *backing.lock().unwrap() = Backing::Rendering;
    std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        let done = match render_backing(&path) {
            Ok(Some(a)) => Backing::Ready(Arc::new(a), t0.elapsed().as_secs_f64()),
            Ok(None) => Backing::None,
            Err(e) => Backing::Failed(e),
        };
        match &done {
            Backing::Ready(a, s) => println!("backing rendered: {:.1} s of audio in {s:.1} s", a[0].len() as f64 / f64::from(SR)),
            Backing::Failed(e) => println!("backing failed: {e}"),
            _ => {}
        }
        *backing.lock().unwrap() = done;
    });
}

fn backing_state(backing: &Mutex<Backing>) -> Value {
    match &*backing.lock().unwrap() {
        Backing::Rendering => json!({ "state": "rendering" }),
        Backing::Ready(a, s) => json!({ "state": "ready", "seconds": s, "length": a[0].len() as f64 / f64::from(SR) }),
        Backing::None => json!({ "state": "none" }),
        Backing::Failed(e) => json!({ "state": "failed", "error": e }),
    }
}

/// 问一条轨的音源里哪些字还没录：`notes` 是（歌词，音高）。
#[derive(serde::Deserialize)]
struct UnrecordedBody {
    instrument: String,
    notes: Vec<(String, u8)>,
}

/// 不是录的音源（内置歌声、别的乐器）：`voicebank` 为 false；音源读不出来：带上原因。
fn unrecorded(b: &UnrecordedBody) -> Value {
    use muser_engine::ysvocal;
    let Some(name) = b.instrument.trim().strip_prefix("ysvocal:") else { return json!({ "voicebank": false, "missing": [] }) };
    let dir = ysvocal::resolve(name);
    match ysvocal::load(&dir) {
        Ok(bank) => {
            // 假名：一拍一拍地查（ー 是接着唱、っ 是空一拍，都不用录）
            let each: Vec<(String, f64)> = b
                .notes
                .iter()
                .flat_map(|(l, k)| match muser_engine::japanese::kana_morae(l) {
                    Some(list) => list.into_iter().filter(|m| !matches!(*m, "ー" | "っ")).map(|m| (m.to_string(), f64::from(*k))).collect(),
                    None => vec![(l.clone(), f64::from(*k))],
                })
                .collect();
            let mut missing: Vec<&str> = each.iter().filter(|(l, k)| !bank.has(l, *k)).map(|(l, _)| l.as_str()).collect();
            missing.sort_unstable();
            missing.dedup();
            json!({ "voicebank": true, "folder": dir.display().to_string(), "missing": missing })
        }
        Err(e) => json!({ "voicebank": true, "folder": dir.display().to_string(), "missing": [], "error": e }),
    }
}

#[derive(serde::Deserialize)]
struct PinyinBody {
    text: String,
}

#[derive(serde::Deserialize)]
struct SaveBody {
    tracks: Vec<TrackBody>,
    words: String,
    /// 页面上这些音符是照着工程文件的哪一版改的（读进来时文件的改动时间）。和现在的对不上——工程在别处改过
    ///（agent 改了、混音页存了）——就不存，免得把那边的改动盖掉；`force` 是页面上问过人以后照样存。
    #[serde(default)]
    modified: Option<String>,
    #[serde(default)]
    force: bool,
}

/// 工程文件上一次是什么时候改的（毫秒，写成字符串）。
fn modified_of(path: &Path) -> Option<String> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis().to_string())
}

/// 音符的 start 是从工程开头算的：检查一遍，按时间排好。
fn clean(notes: &[Value]) -> Result<Vec<Value>, String> {
    let mut out = notes.to_vec();
    for n in &out {
        let ok =
            n["pitch"].as_u64().is_some_and(|p| p <= 127) && n["start"].as_f64().is_some_and(|s| s >= 0.0) && n["length"].as_f64().is_some_and(|l| l > 0.0);
        if !ok {
            return Err(format!("a note needs pitch 0-127, start >= 0 and length > 0: {n}"));
        }
    }
    out.sort_by(|a, b| a["start"].as_f64().unwrap_or(0.0).total_cmp(&b["start"].as_f64().unwrap_or(0.0)));
    Ok(out)
}

/// 内置歌声里哪个声部合适：看这一段的音高（移调以后）落在哪儿。
fn builtin_voice(notes: &[Value], transpose: i64) -> &'static str {
    let mut keys: Vec<i64> = notes.iter().filter_map(|n| n["pitch"].as_i64()).map(|p| p + transpose).collect();
    keys.sort_unstable();
    match keys.get(keys.len() / 2).copied().unwrap_or(60) {
        ..=52 => "yinse.voice.bass",
        53..=62 => "yinse.voice.tenor",
        63..=69 => "yinse.voice.alto",
        _ => "yinse.voice.soprano",
    }
}

/// 试听第 `from` … `to` 拍：页面上现在的音符（没存的也算）。唱歌的轨照工程里的样子走——自己的音量、声像、效果、
/// 发送，工程的总线和母带——所以和伴奏叠在一起时，比例就是整首渲染出来的比例。返回 wav。
fn preview(path: &Path, b: &PreviewBody, backing: &Mutex<Backing>) -> Result<Vec<u8>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let file: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let tempo = file["tempo"].as_f64().unwrap_or(120.0);
    let mut tracks = Vec::new();
    for t in &b.tracks {
        // 这一段从一个字的中间开始（开头是 `+`，接着唱前面那个字）：那个字在这一段之外，把字补给它
        let (mut word, mut inside) = (None::<Value>, false);
        let mut notes: Vec<Value> = Vec::new();
        for mut n in clean(&t.notes)? {
            let s = n["start"].as_f64().unwrap_or(0.0);
            let held = n["lyric"].as_str().is_some_and(|l| l.trim() == "+");
            if s < b.from - 1e-9 {
                if !held {
                    word = Some(n["lyric"].clone());
                }
                continue;
            }
            if s >= b.to {
                break;
            }
            if held && !inside {
                if let Some(w) = word.take().filter(Value::is_string) {
                    n["lyric"] = w;
                }
            }
            inside = true;
            n["start"] = json!(s - b.from);
            notes.push(n);
        }
        if notes.is_empty() {
            continue;
        }
        let mut track = file["tracks"].get(t.index).cloned().filter(Value::is_object).ok_or_else(|| format!("no tracks[{}]", t.index))?;
        // 按拍写的东西（分段、自动化、人性化）对不上这一小段：去掉
        for key in ["parts", "automation", "humanize", "muted"] {
            track.as_object_mut().unwrap().remove(key);
        }
        let builtin = track["instrument"].as_str().is_some_and(|i| i.trim().to_lowercase().starts_with("yinse.voice."));
        if b.voice != "own" && !builtin {
            track["instrument"] = json!(builtin_voice(&notes, 0));
            track.as_object_mut().unwrap().remove("instrument_params");
        }
        track["clips"] = json!([{ "start": 0, "length": b.to - b.from, "notes": notes }]);
        tracks.push(track);
    }
    let tail = 0.8;
    let frames = (((b.to - b.from) * 60.0 / tempo + tail) * f64::from(SR)) as usize;
    let mut out = [vec![0f32; frames], vec![0f32; frames]];
    if !tracks.is_empty() {
        // 页面上的音高已经是实际唱的音高：这里不再移调。整首的分段、自动化也不带，速度的伸缩也不带（这一页的时间线是匀速的）。
        let mut v = file.clone();
        for key in ["transpose", "lyrics", "sections", "form", "automation", "rubato"] {
            v.as_object_mut().unwrap().remove(key);
        }
        v["tracks"] = json!(tracks);
        let project: muser_core::Project = serde_json::from_value(v).map_err(|e| e.to_string())?;
        let project = project.at_file(path);
        let audio =
            muser_engine::render(&project, RenderSettings { sample_rate: SR, tail_seconds: tail, ..RenderSettings::default() }).map_err(|e| format!("{e}"))?;
        for (c, o) in out.iter_mut().enumerate() {
            for (o, x) in o.iter_mut().zip(audio.channel(c)) {
                *o += x;
            }
        }
    }
    let mut any = !tracks.is_empty();
    if b.backing {
        let ready = match &*backing.lock().unwrap() {
            Backing::Ready(a, _) => Some(a.clone()),
            _ => None,
        };
        if let Some(a) = ready {
            // 切出这一段：开头 5 ms 淡入，末尾跟着余响那一段淡出
            let at = (b.from * 60.0 / tempo * f64::from(SR)) as usize;
            let (fade_in, fade_out) = ((0.005 * f64::from(SR)) as usize, (tail * f64::from(SR)) as usize);
            for (c, o) in out.iter_mut().enumerate() {
                for (f, o) in o.iter_mut().enumerate() {
                    let Some(x) = a[c].get(at + f) else { break };
                    let g = (f as f32 / fade_in as f32).min(1.0) * ((frames - f) as f32 / fade_out as f32).min(1.0);
                    *o += x * g;
                }
            }
            any = true;
        }
    }
    if !any {
        return Err("nothing to play in this range".into());
    }
    let mut pcm = Vec::with_capacity(frames * 4);
    for f in 0..frames {
        for c in &out {
            pcm.extend_from_slice(&((c[f].clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
        }
    }
    Ok(crate::voice::wav_bytes(&pcm, SR, 2))
}

/// 存：每条改过的轨变成一个从头开始的片段、逐个音符（分段落写的 parts 去掉）；歌词写进工程和歌词文件。头一次存留一份 `.bak`。
fn save(path: &Path, b: &SaveBody, length: f64) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut file: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    // 页面上是实际唱的音高；工程写了整体移调的，存回去时减掉
    let transpose = file["transpose"].as_i64().unwrap_or(0);
    for t in &b.tracks {
        let mut notes = clean(&t.notes)?;
        for n in &mut notes {
            let written = n["pitch"].as_i64().unwrap_or(60) - transpose;
            if !(0..=127).contains(&written) {
                return Err(format!("a note at pitch {} cannot be written with the project's transpose of {transpose}", n["pitch"]));
            }
            n["pitch"] = json!(written);
        }
        let end = notes.iter().map(|n| n["start"].as_f64().unwrap_or(0.0) + n["length"].as_f64().unwrap_or(0.0)).fold(length, f64::max);
        let track = file["tracks"].get_mut(t.index).and_then(Value::as_object_mut).ok_or_else(|| format!("no tracks[{}]", t.index))?;
        track.remove("parts");
        track.insert("clips".into(), json!([{ "start": 0, "length": end, "notes": notes }]));
    }
    file["lyrics"] = json!(b.words);
    // 先当成工程读一遍：写坏了就不存
    let project = muser_core::Project::from_json(&file.to_string()).map_err(|e| format!("{e}"))?;
    project.validate().map_err(|e| format!("{e}"))?;
    let bak = PathBuf::from(format!("{}.bak", path.display()));
    if !bak.exists() {
        std::fs::write(&bak, &text).map_err(|e| format!("{}: {e}", bak.display()))?;
    }
    // 先写到旁边再改名：别的页面（混音页盯着这个文件、这个编辑器别的窗口）不会读到写了一半的工程
    let tmp = PathBuf::from(format!("{}.saving", path.display()));
    std::fs::write(&tmp, serde_json::to_string_pretty(&file).map_err(|e| e.to_string())? + "\n").map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    let _ = std::fs::remove_file(draft_file(path));
    let state = load(path).map_err(|e| format!("{e:#}"))?;
    let out = lyric_file(path);
    std::fs::write(&out, lyric_text(&state)).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(state)
}

fn handle(mut req: tiny_http::Request, port: u16, path: &Arc<PathBuf>, lock: &Mutex<()>, backing: &Arc<Mutex<Backing>>) {
    use tiny_http::Method;
    if !host_allowed(&req, port) {
        respond_json(req, 403, &json!({ "error": "only requests from the local page are accepted" }));
        return;
    }
    let url = req.url().to_string();
    let route = url.split('?').next().unwrap_or("").to_string();
    let err = |req: tiny_http::Request, e: String| respond_json(req, 400, &json!({ "error": e }));
    match (req.method(), route.as_str()) {
        (Method::Get, "/") => {
            let r = tiny_http::Response::from_string(crate::web::themed(PAGE))
                .with_header(header("Content-Type", "text/html; charset=utf-8"))
                .with_header(header("Cache-Control", "no-store"));
            let _ = req.respond(r);
        }
        (Method::Get, "/favicon.ico") => {
            let _ = req.respond(tiny_http::Response::empty(204));
        }
        (Method::Get, "/api/state") => match load(path) {
            Ok(s) => respond_json(req, 200, &s),
            Err(e) => err(req, format!("{e:#}")),
        },
        (Method::Post, "/api/preview") => match read_body::<PreviewBody>(&mut req) {
            Ok(b) => match preview(path, &b, backing) {
                Ok(bytes) => {
                    let r =
                        tiny_http::Response::from_data(bytes).with_header(header("Content-Type", "audio/wav")).with_header(header("Cache-Control", "no-store"));
                    let _ = req.respond(r);
                }
                Err(e) => err(req, e),
            },
            Err(e) => err(req, e),
        },
        // 歌词里每个要唱的字的读音（多音字给出几个）
        (Method::Post, "/api/pinyin") => match read_body::<PinyinBody>(&mut req) {
            Ok(b) => respond_json(req, 200, &json!({ "chars": pinyin_of(&b.text) })),
            Err(e) => err(req, e),
        },
        // 没保存的改动：页面隔几秒送来一份（存在本机缓存目录里），下次打开时问有没有
        (Method::Post, "/api/unrecorded") => match read_body::<UnrecordedBody>(&mut req) {
            Ok(b) => respond_json(req, 200, &unrecorded(&b)),
            Err(e) => respond_json(req, 400, &json!({ "error": e })),
        },
        (Method::Get, "/api/draft") => {
            let draft = std::fs::read_to_string(draft_file(path)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
            respond_json(req, 200, &json!({ "draft": draft }));
        }
        (Method::Post, "/api/draft") => match read_body::<Value>(&mut req) {
            Ok(v) => {
                let file = draft_file(path);
                let done = if v.is_null() || v.as_object().is_some_and(serde_json::Map::is_empty) {
                    let _ = std::fs::remove_file(&file);
                    Ok(())
                } else {
                    file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, v.to_string()))
                };
                match done {
                    Ok(()) => respond_json(req, 200, &json!({ "ok": true })),
                    Err(e) => err(req, format!("{}: {e}", file.display())),
                }
            }
            Err(e) => err(req, e),
        },
        // 工程文件现在是哪一版（页面隔几秒问一次：在别处改过就重新读）
        (Method::Get, "/api/modified") => respond_json(req, 200, &json!({ "modified": modified_of(path) })),
        (Method::Get, "/api/backing") => respond_json(req, 200, &backing_state(backing)),
        // 工程在外面改过（别的轨动了）：伴奏重新渲染一遍
        (Method::Post, "/api/backing") => {
            if !matches!(&*backing.lock().unwrap(), Backing::Rendering) {
                start_backing(path.clone(), backing.clone());
            }
            respond_json(req, 200, &backing_state(backing));
        }
        // 把存好的工程整首渲染成 wav（放在工程旁边），页面上接着就能听整首
        (Method::Post, "/api/render") => {
            let _guard = lock.lock().unwrap();
            let out = mix_file(path);
            let t0 = std::time::Instant::now();
            match crate::cmd_render(&path.to_string_lossy(), &out.to_string_lossy(), 48_000, 2.0, None, None) {
                Ok(()) => respond_json(req, 200, &json!({ "file": out.display().to_string(), "seconds": t0.elapsed().as_secs_f64() })),
                Err(e) => err(req, format!("{e:#}")),
            }
        }
        (Method::Get, "/api/mix.wav") => match std::fs::read(mix_file(path)) {
            Ok(bytes) => {
                let r = tiny_http::Response::from_data(bytes).with_header(header("Content-Type", "audio/wav")).with_header(header("Cache-Control", "no-store"));
                let _ = req.respond(r);
            }
            Err(_) => respond_json(req, 404, &json!({ "error": "not rendered yet" })),
        },
        (Method::Post, "/api/save") => match read_body::<SaveBody>(&mut req) {
            Ok(b) => {
                let _guard = lock.lock().unwrap();
                let now = modified_of(path);
                if !b.force && b.modified.is_some() && b.modified != now {
                    return respond_json(
                        req,
                        409,
                        &json!({ "error": "the project file was changed elsewhere since this page read it", "changed": true, "modified": now }),
                    );
                }
                let length = load(path).ok().and_then(|s| s["length"].as_f64()).unwrap_or(0.0);
                match save(path, &b, length) {
                    Ok(s) => respond_json(req, 200, &s),
                    Err(e) => err(req, e),
                }
            }
            Err(e) => err(req, e),
        },
        _ => respond_json(req, 404, &json!({ "error": "not found" })),
    }
}

fn serve(path: PathBuf, port: u16, open: bool) -> Result<()> {
    let state = load(&path)?;
    let (server, port) = crate::web::bind(port)?;
    let url = format!("http://127.0.0.1:{port}/");
    println!("muser lyric editor started: {url}  (local only, no auth; Ctrl+C to quit)");
    let names: Vec<String> = state["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| format!("{} ({} notes)", t["name"].as_str().unwrap_or("?"), t["notes"].as_array().map_or(0, Vec::len)))
        .collect();
    println!("project: {} — sung tracks: {}", path.display(), names.join(", "));
    if open {
        crate::web::open_browser(&url);
    }
    let (server, path, lock) = (Arc::new(server), Arc::new(path), Arc::new(Mutex::new(())));
    // 伴奏先单独渲染一遍（在后台，页面不用等）
    let backing = Arc::new(Mutex::new(Backing::Rendering));
    start_backing(path.clone(), backing.clone());
    for req in server.incoming_requests() {
        let (path, lock, backing) = (path.clone(), lock.clone(), backing.clone());
        std::thread::spawn(move || handle(req, port, &path, &lock, &backing));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyric_file_sits_next_to_the_project() {
        assert_eq!(lyric_file(Path::new("/a/song.muser.json")), PathBuf::from("/a/song.lyrics.txt"));
        assert_eq!(lyric_file(Path::new("song.json")), PathBuf::from("song.lyrics.txt"));
        assert_eq!(mix_file(Path::new("/a/song.muser.json")), PathBuf::from("/a/song.wav"));
    }

    #[test]
    fn hanzi_have_readings_the_voice_can_sing() {
        assert_eq!(readings('马'), vec!["ma"]);
        assert!(readings('长').contains(&"chang") && readings('长').contains(&"zhang"));
        assert_eq!(readings('女')[0], "nv");
        assert!(readings('A').is_empty());
        let chars = pinyin_of("[主歌]\n一匹瘦马（轻）一壶酒，");
        assert_eq!(chars.iter().map(|c| c["readings"][0].as_str().unwrap()).collect::<Vec<_>>(), vec!["yi", "pi", "shou", "ma", "yi", "hu", "jiu"]);
        // 表里的读音歌声都认得（认不得的会被当成英文词去读）
        let odd: Vec<&str> =
            HANZI.lines().flat_map(|l| l.split(' ').skip(1)).filter(|r| muser_engine::english::syllables(r, false) != vec![r.to_string()]).collect();
        assert!(odd.is_empty(), "{:?}", &odd[..odd.len().min(20)]);
    }

    #[test]
    fn lines_get_their_syllables() {
        assert_eq!(sung_chars("[主歌] 江湖远，路还长（哼）"), vec!['江', '湖', '远', '路', '还', '长']);
        assert_eq!(sung_count("[A] はいきゅー たかく"), 7);
        assert_eq!(sung_count("みやぶって ぽけっとに"), 8);
        let notes: Vec<Value> = ["jiang", "hu", "yuan", "lu", "hai", "chang"].iter().map(|l| json!({ "lyric": l })).collect();
        let state = json!({ "name": "t", "words": "[副歌]\n江湖远，路还长", "tracks": [{ "notes": notes }] });
        let text = lyric_text(&state);
        assert!(text.contains("江湖远，路还长\njiang hu yuan lu hai chang\n"), "{text}");
        assert_eq!(words_of_file(&text), "[副歌]\n江湖远，路还长");
        // 字数对不上：音节列在最后
        let state = json!({ "name": "t", "words": "江湖", "tracks": [{ "notes": [{ "lyric": "jiang" }] }] });
        assert!(lyric_text(&state).contains("对不上"));
    }

    #[test]
    fn picks_a_builtin_voice_by_range() {
        let at = |p: i64| vec![json!({ "pitch": p })];
        assert_eq!(builtin_voice(&at(60), -5), "yinse.voice.tenor");
        assert_eq!(builtin_voice(&at(72), 0), "yinse.voice.soprano");
        assert_eq!(builtin_voice(&at(45), 0), "yinse.voice.bass");
    }
}
