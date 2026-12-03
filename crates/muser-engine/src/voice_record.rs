//! 录自己的歌声音源（`muser voice record`）：照着清单一个字一个字地唱，每个字一条录音，录完自动量出
//! 声母从哪儿开始、元音落在哪儿、唱到哪儿结束，写成 UTAU 的 `oto.ini`。录出来的目录就是一个音源，
//! 用 `"instrument": "ysvocal:<目录>"` 唱（见 [`crate::ysvocal`]）。
//!
//! 录法：每个字从静音起唱、拖住两拍、自然收声，一条录音一个字（`<目录>/<音名>/<字>.wav`）。
//! 这样一条录音里有完整的声母、够长的元音和完整的韵尾，唱短音、长音都从它来。
//!
//! 一条录音怎么量（[`analyze`]）：
//! - 每 5 ms 一帧的响度；底噪取最安静的一成，响的部分取最响的一成。
//! - 出声：响度（或 3 kHz 以上的响度：擦音、送气音低处没什么能量）超过底噪 8 dB、连着 15 ms。
//! - 元音落拍的那一刻：清声母（b p f d t g k h j q x zh ch sh z c s）是嗓子开始振动的那一刻；
//!   浊声母（m n l r）是 1 kHz 以上亮起来的那一刻；零声母、y、w 开头的就是出声的那一刻。
//! - 结束：最后一帧超过底噪 8 dB 的地方。
//! - 音高：元音中段基频的中位数；稳不稳看它的起伏。
//!
//! 录得不行的（太轻、破音、底噪大、太短、开口太早被切掉）说出原因，不存。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use manguebyte::prelude::{AudioBuffer, WavFormat};
use serde::Serialize;

/// 普通话的音节表（不带声调，约四百个）：按韵母排，同一个韵母的连着录，嘴型不用来回换。
pub fn mandarin() -> Vec<String> {
    // 每行：韵母，和能拼它的声母（"-" 是零声母，写成 y / w 开头的那种拼法在下面单列）。
    const TABLE: &[(&str, &str)] = &[
        ("a", "- b p m f d t n l g k h zh ch sh z c s"),
        ("ai", "- b p m d t n l g k h zh ch sh z c s"),
        ("an", "- b p m f d t n l g k h zh ch sh r z c s"),
        ("ang", "- b p m f d t n l g k h zh ch sh r z c s"),
        ("ao", "- b p m d t n l g k h zh ch sh r z c s"),
        ("e", "- m d t n l g k h zh ch sh r z c s"),
        ("ei", "- b p m f d n l g h zh sh z"),
        ("en", "- b p m f n g k h zh ch sh r z c s"),
        ("eng", "- b p m f d t n l g k h zh ch sh r z c s"),
        ("er", "-"),
        ("o", "- b p m f"),
        ("ou", "- p m f d t n l g k h zh ch sh r z c s"),
        ("ong", "d t n l g k h zh ch r z c s"),
        ("u", "b p m f d t n l g k h zh ch sh r z c s"),
        ("ua", "g k h zh ch sh"),
        ("uo", "d t n l g k h zh ch sh r z c s"),
        ("uai", "g k h zh ch sh"),
        ("ui", "d t g k h zh ch sh r z c s"),
        ("uan", "d t n l g k h zh ch sh r z c s"),
        ("un", "d t l g k h zh ch sh r z c s"),
        ("uang", "g k h zh ch sh"),
        ("i", "b p m d t n l j q x zh ch sh r z c s"),
        ("ia", "d l j q x"),
        ("ie", "b p m d t n l j q x"),
        ("iao", "b p m d t n l j q x"),
        ("iu", "m d n l j q x"),
        ("ian", "b p m d t n l j q x"),
        ("in", "b p m n l j q x"),
        ("iang", "n l j q x"),
        ("ing", "b p m d t n l j q x"),
        ("iong", "j q x"),
        ("v", "n l"),
        ("ve", "n l"),
        ("u:", "j q x"),
        ("ue", "j q x"),
        ("u:an", "j q x"),
        ("u:n", "j q x"),
    ];
    // 零声母里写成 y / w 开头的
    const GLIDES: &[&str] = &[
        "yi", "ya", "yo", "ye", "yao", "you", "yan", "yin", "yang", "ying", "yong", "yu", "yue", "yuan", "yun", "wu", "wa", "wo", "wai", "wei", "wan", "wen",
        "wang", "weng",
    ];
    let mut out = Vec::new();
    for (fin, initials) in TABLE {
        for ini in initials.split(' ') {
            // j q x 后面的 ü 写成 u（ju、que、quan、xun）；n l 后面写成 v（nv、lve）
            let f = match *fin {
                "u:" => "u",
                "u:an" => "uan",
                "u:n" => "un",
                f => f,
            };
            out.push(if ini == "-" { f.to_string() } else { format!("{ini}{f}") });
        }
    }
    out.extend(GLIDES.iter().map(|s| s.to_string()));
    out
}

/// 一句歌词里的字（拼音）规整成录音清单里的写法：去掉声调数字、句首的 `-`、大小写；`lü` / `lu:` 写成 `lv`。不是一个字的（带空格的过渡段别名）不要。
///
/// 唱法（`ni@breathy` 气声、`ni@falsetto` 假声，`@` 后面随便起名）留着：同一个字换一种唱法是另一条录音。
pub fn syllable(lyric: &str) -> Option<String> {
    // 日语的一拍（平假名 / 片假名）：录音的名字是平假名
    if let Some(m) = crate::japanese::kana_morae(lyric).filter(|m| m.len() == 1 && !["っ", "ー"].contains(&m[0])) {
        return Some(m[0].to_string());
    }
    let s: String = lyric.trim().trim_start_matches('-').trim().to_lowercase().chars().filter(|c| !c.is_ascii_digit()).collect();
    let s = s.replace('ü', "v").replace("u:", "v");
    let (word, style) = s.split_once('@').map_or((s.as_str(), None), |(w, st)| (w, Some(st)));
    let letters = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_lowercase());
    (letters(word) && style.is_none_or(letters)).then(|| s.clone())
}

/// 工程里唱到的字（按第一次出现的先后，不重复）。分段落写的工程（`sections` / `form`）先铺开，ABC 里 `w:` 行的歌词也算。
pub fn syllables_of(project: &muser_core::Project) -> Vec<String> {
    let arranged = crate::arrange::arranged(project);
    let project = arranged.as_deref().unwrap_or(project);
    let mut found: Vec<(f64, String)> = Vec::new();
    for (ti, t) in project.tracks.iter().enumerate() {
        for (ci, c) in t.clips.iter().enumerate() {
            let notes = crate::japanese::spread_kana(&crate::clip_notes(project, ti, ci).unwrap_or_else(|_| c.notes.clone()));
            // 借音的写法（`jie>ye`）：两个字都要录
            for n in &notes {
                for s in n.lyric.as_deref().into_iter().flat_map(|l| l.split('>')).filter_map(syllable) {
                    found.push((c.start.0 + n.start.0, s));
                }
            }
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut seen = Vec::new();
    for (_, s) in found {
        if !seen.contains(&s) {
            seen.push(s);
        }
    }
    seen
}

/// 连着唱的两拍里的后一拍（日语的连续音，别名 `a か`）：前一拍的元音（a i u e o，或 n = ん）、这一拍的平假名。
/// 前后是同一个元音、这一拍又没有辅音的（`a あ`）不算：那就是把元音拖长，没有过渡可录。
pub fn link(lyric: &str) -> Option<(char, String)> {
    let (v, mora) = lyric.trim().split_once(' ')?;
    let v = v.chars().next().filter(|c| v.len() == 1 && "aiueon".contains(*c))?;
    let mora = syllable(mora).filter(|m| crate::japanese::is_kana_text(m))?;
    let same = crate::japanese::morae(&mora).is_some_and(|m| m[0].len() == 1 && m[0].starts_with(v));
    (!same).then_some((v, mora))
}

/// 录音清单里的一项：一个字（[`syllable`]）或连着唱的两拍（[`link`]，写成 `a か`）。
pub fn entry(lyric: &str) -> Option<String> {
    link(lyric).map(|(v, m)| format!("{v} {m}")).or_else(|| syllable(lyric))
}

/// 前一拍的元音唱出来是哪个假名（给人看：`a か` 要唱「あか」）。
pub fn vowel_kana(v: char) -> &'static str {
    match v {
        'a' => "あ",
        'i' => "い",
        'u' => "う",
        'e' => "え",
        'o' => "お",
        _ => "ん",
    }
}

/// 工程里紧接着前一拍唱的假名（隔不到 0.1 秒），写成 `a か`：按第一次出现的先后，不重复。连续音要录的就是这些。
pub fn links_of(project: &muser_core::Project) -> Vec<String> {
    let arranged = crate::arrange::arranged(project);
    let project = arranged.as_deref().unwrap_or(project);
    let tm = project.tempo_map();
    let mut found: Vec<(f64, String)> = Vec::new();
    for (ti, t) in project.tracks.iter().enumerate() {
        for (ci, c) in t.clips.iter().enumerate() {
            let mut notes = crate::japanese::spread_kana(&crate::clip_notes(project, ti, ci).unwrap_or_else(|_| c.notes.clone()));
            notes.sort_by(|a, b| a.start.0.total_cmp(&b.start.0));
            // 前一拍：唱到哪儿（秒）、它的元音
            let mut prev: Option<(f64, char)> = None;
            for n in &notes {
                let Some(l) = n.lyric.as_deref() else { continue };
                let (at, end) = (tm.secs_at(c.start.0 + n.start.0), tm.secs_at(c.start.0 + n.start.0 + n.length.0));
                if l.trim() == "+" {
                    if let Some(p) = prev.as_mut() {
                        p.0 = p.0.max(end);
                    }
                    continue;
                }
                let Some(mora) = syllable(l).filter(|m| crate::japanese::is_kana_text(m)) else {
                    prev = None;
                    continue;
                };
                if let Some((_, v)) = prev.filter(|p| at - p.0 <= 0.1 + 1e-9) {
                    if let Some(e) = entry(&format!("{v} {mora}")) {
                        found.push((at, e));
                    }
                }
                prev = crate::japanese::morae(&mora).and_then(|m| m[0].chars().last()).filter(|c| "aiueon".contains(*c)).map(|c| (end, c));
            }
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut seen = Vec::new();
    for (_, s) in found {
        if !seen.contains(&s) {
            seen.push(s);
        }
    }
    seen
}

/// 声母是哪一类：元音从哪一刻算起不一样。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Initial {
    /// 清声母：嗓子开始振动就是元音
    Unvoiced,
    /// m n l r：嗓子一直在振动，高处亮起来才是元音
    Voiced,
    /// 零声母、y、w：一出声就是
    None,
}

fn initial(syllable: &str) -> Initial {
    if crate::japanese::is_kana_text(syllable) {
        return match crate::japanese::onset_kind(syllable) {
            (true, _) => Initial::Unvoiced,
            (_, true) => Initial::Voiced,
            _ => Initial::None,
        };
    }
    let two = syllable.get(..2).unwrap_or("");
    let one = syllable.get(..1).unwrap_or("");
    if ["zh", "ch", "sh"].contains(&two) || "bpfdtgkhjqxzcs".contains(one) && !one.is_empty() {
        Initial::Unvoiced
    } else if "mnlr".contains(one) && !one.is_empty() {
        Initial::Voiced
    } else {
        Initial::None
    }
}

/// 一条录音量出来的结果。时间都是毫秒（从录音开头算起）。
#[derive(Clone, Debug, Serialize)]
pub struct Take {
    pub syllable: String,
    /// 峰值、底噪、响的部分（dBFS），响的部分比底噪高多少。
    pub peak_db: f64,
    pub noise_db: f64,
    pub level_db: f64,
    pub snr_db: f64,
    /// 出声、元音落拍、结束。
    pub start_ms: f64,
    pub vowel_ms: f64,
    pub end_ms: f64,
    /// 唱的音高（MIDI，带小数）、音名、比要求的音高偏多少音分、中段起伏多少音分。
    pub pitch: Option<f64>,
    pub note: Option<String>,
    pub cents_off: Option<f64>,
    pub wobble_cents: Option<f64>,
    /// 不能用的原因（有就不存）、提醒（存，但最好重录）。
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
    /// oto.ini 里的五个数：左边界、辅音、右边界（负数：从左边界起的长度）、先行发声、重叠。
    pub oto: [f64; 5],
}

/// MIDI 音高 → 音名（C4 = 60）。
pub fn note_name(key: f64) -> String {
    const N: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let k = key.round() as i32;
    format!("{}{}", N[k.rem_euclid(12) as usize], k.div_euclid(12) - 1)
}

/// 音名 → MIDI（"C4"、"F#3"、"Bb3"）。
pub fn parse_note(s: &str) -> Option<f64> {
    let s = s.trim();
    let split = s.find(|c: char| c.is_ascii_digit() || c == '-')?;
    let (head, oct) = s.split_at(split);
    let mut chars = head.chars();
    let base = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let acc = match chars.as_str() {
        "" => 0,
        "#" => 1,
        "b" => -1,
        _ => return None,
    };
    let oct: i32 = oct.parse().ok()?;
    (0..=8).contains(&oct).then(|| f64::from((oct + 1) * 12 + base + acc))
}

/// 量一条录音（单声道）。`target`：要求唱的音高（MIDI）。
pub fn analyze(x: &[f32], sr: f64, syllable: &str, target: Option<f64>) -> Take {
    if let Some((_, mora)) = link(syllable) {
        return analyze_link(x, sr, syllable, &mora, target);
    }
    let hop = (0.005 * sr) as usize;
    let win = 4 * hop;
    let db = |e: f64| 10.0 * e.max(1e-12).log10();
    // 去掉直流和 60 Hz 以下的隆隆声（话筒的喷气、桌子的震动），再量
    let mut y = x.to_vec();
    let r = (1.0 - std::f64::consts::TAU * 60.0 / sr) as f32;
    let (mut px, mut py) = (y.first().copied().unwrap_or(0.0), 0f32);
    for v in y.iter_mut() {
        let o = *v - px + r * py;
        px = *v;
        py = o;
        *v = o;
    }
    // 3 kHz 以上的那一路（一阶差分两次，粗略的高通）：擦音、送气音在这里
    let high: Vec<f32> = (0..y.len()).map(|i| if i >= 2 { y[i] - 2.0 * y[i - 1] + y[i - 2] } else { 0.0 }).collect();
    let frames = y.len().saturating_sub(win) / hop.max(1);
    let energy = |v: &[f32], i: usize| db(v[i * hop..i * hop + win].iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / win as f64);
    let level: Vec<f64> = (0..frames).map(|i| energy(&y, i)).collect();
    let bright: Vec<f64> = (0..frames).map(|i| energy(&high, i)).collect();
    let peak_db = 20.0 * f64::from(x.iter().fold(0f32, |m, v| m.max(v.abs()))).max(1e-9).log10();
    let mut take = Take {
        syllable: syllable.to_string(),
        peak_db,
        noise_db: -120.0,
        level_db: -120.0,
        snr_db: 0.0,
        start_ms: 0.0,
        vowel_ms: 0.0,
        end_ms: 0.0,
        pitch: None,
        note: None,
        cents_off: None,
        wobble_cents: None,
        problems: Vec::new(),
        warnings: Vec::new(),
        oto: [0.0; 5],
    };
    if frames < 60 {
        take.problems.push("the recording is shorter than 0.3 s".into());
        return take;
    }
    let pct = |v: &[f64], p: f64| {
        let mut s = v.to_vec();
        s.sort_by(|a, b| a.total_cmp(b));
        s[((s.len() - 1) as f64 * p) as usize]
    };
    let (noise, loud) = (pct(&level, 0.1), pct(&level, 0.9));
    let (noise_hi, _) = (pct(&bright, 0.1), ());
    take.noise_db = noise;
    take.level_db = loud;
    take.snr_db = loud - noise;
    if peak_db < -40.0 || loud < -55.0 {
        take.problems.push(format!("almost silent (peak {peak_db:.0} dBFS): check the microphone and its input level"));
        return take;
    }
    if take.snr_db < 15.0 {
        take.problems.push(format!("no clear sound above the background ({:.0} dB): sing louder or closer, or find a quieter room", take.snr_db));
        return take;
    }
    let ms = |frame: usize| (frame * hop) as f64 / sr * 1000.0 + 10.0;
    // 出声：响度或高处的响度超过底噪 8 dB，连着三帧
    let on = |i: usize| level[i] > noise + 8.0 || bright[i] > noise_hi + 10.0;
    let Some(start) = (0..frames - 3).find(|&i| on(i) && on(i + 1) && on(i + 2)) else {
        take.problems.push("no sound found".into());
        return take;
    };
    let end = (0..frames).rev().find(|&i| level[i] > noise + 8.0).unwrap_or(frames - 1);
    // 嗓子在不在振动、音高：每 10 ms 看一次
    let voiced: Vec<Option<f64>> =
        (0..frames).map(|i| if i % 2 == 0 { crate::ysvocal::period_at(&y, i * hop, sr).map(|p| sr / p as f64) } else { None }).collect();
    let is_voiced = |i: usize| voiced[i - i % 2].is_some() && level[i] > loud - 25.0;
    // 最长的一段浊音是元音
    let (mut best, mut run): ((usize, usize), Option<usize>) = ((0, 0), None);
    for i in start..=end {
        match (is_voiced(i), run) {
            (true, None) => run = Some(i),
            // 中间断一两帧不算断
            (false, Some(a)) if !(i + 2 <= end && is_voiced(i + 2)) => {
                if i - a > best.1 - best.0 {
                    best = (a, i);
                }
                run = None;
            }
            _ => {}
        }
    }
    if let Some(a) = run {
        if end + 1 - a > best.1 - best.0 {
            best = (a, end + 1);
        }
    }
    let (v0, v1) = best;
    let sung_s = (v1 - v0) as f64 * hop as f64 / sr;
    if sung_s < 0.25 {
        take.problems.push("no sung vowel found: hold the note for about two beats".into());
        return take;
    }
    // 元音中段：高处多响、音高
    let mid = v0 + (v1 - v0) * 4 / 10..v0 + (v1 - v0) * 7 / 10;
    let mid_bright = pct(&bright[mid.clone()], 0.5);
    let mid_level = pct(&level[mid.clone()], 0.5);
    let hz: Vec<f64> = mid.clone().filter_map(|i| voiced[i - i % 2]).collect();
    if hz.len() >= 4 {
        let med = pct(&hz, 0.5);
        let mut key = 69.0 + 12.0 * (med / 440.0).log2();
        // 基频有时认到高八度或低八度上（u、o 这样二次泛音很强的元音）：正好差一个八度左右时按要求的那个八度算
        if let Some(t) = target {
            for octave in [-12.0, 12.0] {
                if (key - octave - t).abs() < 1.5 {
                    key -= octave;
                }
            }
        }
        let cents: Vec<f64> = hz.iter().map(|h| 1200.0 * (h / med).log2()).collect();
        let wobble = (cents.iter().map(|c| c * c).sum::<f64>() / cents.len() as f64).sqrt();
        take.pitch = Some(key);
        take.note = Some(note_name(key));
        take.wobble_cents = Some(wobble);
        take.cents_off = target.map(|t| (key - t) * 100.0);
    }
    // 元音落拍的那一刻
    let vowel = match initial(syllable) {
        Initial::Unvoiced => v0,
        Initial::Voiced => (v0..v1).find(|&i| bright[i] > mid_bright - 10.0 && level[i] > mid_level - 8.0).unwrap_or(v0),
        Initial::None => start.max(v0.saturating_sub(2)).min(v0),
    };
    // 声母从哪儿开始：从元音落拍的那一刻往前，一直有声的那一段（中间断不超过 30 ms）。再往前的零星声音（开口前咂一下嘴、
    // 吸一口气）不算——算进去的话声母有半秒长，接在别的字后面唱时前一个字被它挤掉一大截。
    let mut start = start.min(vowel);
    let mut i = vowel;
    let mut gap = 0;
    while i > start {
        i -= 1;
        if on(i) {
            gap = 0;
        } else {
            gap += 1;
            if gap > 6 {
                start = i + gap;
                break;
            }
        }
    }
    take.start_ms = ms(start);
    take.vowel_ms = ms(vowel);
    take.end_ms = ms(end);
    let total_ms = x.len() as f64 / sr * 1000.0;
    // 毛病
    if peak_db > -0.3 {
        take.problems.push("clipped (the loudest part hit full scale): turn the input level down or step back".into());
    }
    if take.start_ms < 40.0 {
        take.problems.push("the sound starts at the very beginning of the recording: wait for the count-in, the consonant may be cut".into());
    }
    if take.end_ms > total_ms - 40.0 {
        take.problems.push("still sounding when the recording ended: let the note end before the last beat".into());
    }
    if sung_s < 0.6 {
        take.problems.push(format!("held for only {sung_s:.1} s: hold the note for about two beats"));
    }
    if take.snr_db < 30.0 {
        take.warnings.push(format!("noisy: the voice is only {:.0} dB above the background (40 dB and more is good)", take.snr_db));
    }
    if peak_db < -24.0 {
        take.warnings.push(format!("quiet (peak {peak_db:.0} dBFS): raise the input level or sing closer"));
    }
    if let Some(off) = take.cents_off {
        if off.abs() > 150.0 {
            take.warnings.push(format!("sung on {} ({off:+.0} cents from the guide note)", take.note.clone().unwrap_or_default()));
        }
    }
    if take.wobble_cents.is_some_and(|w| w > 60.0) {
        take.warnings.push("the pitch wavers: hold one steady note, without vibrato".into());
    }
    // oto：左边界在出声前 20 ms；先行发声到元音落拍；固定段再往后一小段（声母到元音的过渡）；右边界在结束后 30 ms
    let offset = (take.start_ms - 20.0).max(0.0);
    let preutter = (take.vowel_ms - offset).max(5.0);
    let consonant = preutter + ((take.end_ms - take.vowel_ms) * 0.2).clamp(30.0, 80.0);
    let length = (take.end_ms + 30.0).min(total_ms) - offset;
    let overlap = (preutter * 0.5).clamp(5.0, 50.0);
    let round = |v: f64| (v * 10.0).round() / 10.0;
    take.oto = [round(offset), round(consonant), round(-length), round(preutter), round(overlap)];
    take
}

/// 量一条连着唱两拍的录音（`a か`：唱「あか」，后一拍拖长）：找出后一拍的辅音从哪儿开始、元音从哪儿落拍，
/// 写成连续音的那一行——左边界在前一拍的元音里（留一段和前面的字交叉淡化），先行发声到后一拍的元音。
///
/// 两拍的交界怎么找：
/// - 后一拍是清辅音（k s t h p…）：两段嗓音之间断开的那一段就是辅音，后一段嗓音一开始就是元音；
/// - 浊辅音（g z d b m n r…）：嗓音不断，响度在辅音那里凹下去——凹的两边就是辅音的头和尾；
/// - 没有辅音（あ→い、あ→ん）或凹得很浅（y、w）：高处的响度相对整体的响度（音色）从前一拍的样子变到后一拍的样子，变到一半的地方。
fn analyze_link(x: &[f32], sr: f64, name: &str, mora: &str, target: Option<f64>) -> Take {
    let hop = (0.005 * sr) as usize;
    let win = 4 * hop;
    let db = |e: f64| 10.0 * e.max(1e-12).log10();
    let mut y = x.to_vec();
    let r = (1.0 - std::f64::consts::TAU * 60.0 / sr) as f32;
    let (mut px, mut py) = (y.first().copied().unwrap_or(0.0), 0f32);
    for v in y.iter_mut() {
        let o = *v - px + r * py;
        px = *v;
        py = o;
        *v = o;
    }
    let frames = y.len().saturating_sub(win) / hop.max(1);
    let energy = |v: &[f32], i: usize| db(v[i * hop..i * hop + win].iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / win as f64);
    let level: Vec<f64> = (0..frames).map(|i| energy(&y, i)).collect();
    let peak_db = 20.0 * f64::from(x.iter().fold(0f32, |m, v| m.max(v.abs()))).max(1e-9).log10();
    let mut take = Take {
        syllable: name.to_string(),
        peak_db,
        noise_db: -120.0,
        level_db: -120.0,
        snr_db: 0.0,
        start_ms: 0.0,
        vowel_ms: 0.0,
        end_ms: 0.0,
        pitch: None,
        note: None,
        cents_off: None,
        wobble_cents: None,
        problems: Vec::new(),
        warnings: Vec::new(),
        oto: [0.0; 5],
    };
    if frames < 120 {
        take.problems.push("the recording is shorter than 0.6 s".into());
        return take;
    }
    let pct = |v: &[f64], p: f64| {
        let mut s = v.to_vec();
        s.sort_by(|a, b| a.total_cmp(b));
        s[((s.len() - 1) as f64 * p) as usize]
    };
    let (noise, loud) = (pct(&level, 0.1), pct(&level, 0.9));
    take.noise_db = noise;
    take.level_db = loud;
    take.snr_db = loud - noise;
    if peak_db < -40.0 || loud < -55.0 {
        take.problems.push(format!("almost silent (peak {peak_db:.0} dBFS): check the microphone and its input level"));
        return take;
    }
    if take.snr_db < 15.0 {
        take.problems.push(format!("no clear sound above the background ({:.0} dB): sing louder or closer, or find a quieter room", take.snr_db));
        return take;
    }
    let ms = |frame: usize| (frame * hop) as f64 / sr * 1000.0 + 10.0;
    let on = |i: usize| level[i] > noise + 8.0;
    let Some(start) = (0..frames - 3).find(|&i| on(i) && on(i + 1) && on(i + 2)) else {
        take.problems.push("no sound found".into());
        return take;
    };
    let end = (0..frames).rev().find(|&i| on(i)).unwrap_or(frames - 1);
    let voiced: Vec<Option<f64>> =
        (0..frames).map(|i| if i % 2 == 0 { crate::ysvocal::period_at(&y, i * hop, sr).map(|p| sr / p as f64) } else { None }).collect();
    let is_voiced = |i: usize| voiced[i - i % 2].is_some() && level[i] > loud - 25.0;
    // 前一拍从哪儿算起：嗓音第一次连着响够 60 ms 的地方。开口之前常有一段很轻的声音（吸气、漏进话筒的参考音，比唱的轻二三十 dB），
    // 不算——算进去的话，它到前一拍开口之间那一大段"没有嗓音"的会被当成两拍之间的清辅音（い→きゅ 的 k），
    // 于是前一拍只剩它前面那 80 ms，报"前一拍太短"（用户拖够了也过不了）。
    // （60 ms 里至多有两帧没认出嗓音：周期认不准的时候会漏一两帧）
    let sung = (start..end.saturating_sub(12)).find(|&i| is_voiced(i) && (i..i + 12).filter(|&k| is_voiced(k)).count() >= 10);
    let Some(start) = sung else {
        take.problems.push("no sung vowel found: sing the first syllable for a beat, then hold the second for about two beats".into());
        return take;
    };
    // 唱到哪儿为止也照嗓音算：收声以后的底噪里偶尔有一下比"底噪 + 8 dB"高的，算进去的话后一拍就显得比实际长，
    // 交界会被找到已经没声音的地方去。
    let end = (start + 12..=end).rev().find(|&i| is_voiced(i) && (i - 11..=i).filter(|&k| is_voiced(k)).count() >= 10).unwrap_or(end);
    // 交界在哪儿找：前一拍至少唱了 120 ms 之后，后一拍至少还剩 400 ms——短于这两个数的录音本来就不收（见下面的检查），
    // 交界不会在这之外；而开口那一下、收声那一下音色和响度都变得厉害，不划出去的话会被当成交界。
    let (lo, hi) = (start + 24, end.saturating_sub(80));
    if hi <= lo + 4 {
        take.problems.push("too short: sing the first syllable for a beat, then hold the second for about two beats".into());
        return take;
    }
    let smooth = |v: &[f64], i: usize| (v[i.saturating_sub(1)] + v[i] + v[(i + 1).min(frames - 1)]) / 3.0;
    let (unvoiced, _) = crate::japanese::onset_kind(mora);
    // 清辅音：最长的一段没有嗓音的
    let mut gap: Option<(usize, usize)> = None;
    let mut run: Option<usize> = None;
    for i in lo..=hi {
        match (is_voiced(i), run) {
            (false, None) => run = Some(i),
            (true, Some(a)) => {
                if i - a >= 3 && gap.is_none_or(|(g0, g1)| i - a > g1 - g0) {
                    gap = Some((a, i));
                }
                run = None;
            }
            _ => {}
        }
    }
    // 音色：六个频段各占多少（dB，相对整体）。分界在 350 / 700 / 1100 / 1700 / 2600 Hz——五个元音的第一、第二共振峰落在不同的段里
    //（お 和 え 的第一共振峰差不多，差在第二共振峰：800 Hz 对 1900 Hz）。每个分界是四阶低通（两个二阶串起来），相邻两个相减是一段。
    const EDGES: [f64; 5] = [350.0, 700.0, 1100.0, 1700.0, 2600.0];
    let shape: Vec<[f64; 6]> = {
        // 四阶的低通 / 高通（两个二阶串起来）。一段 = 先高通到下边界、再低通到上边界
        //（不能拿两个低通的输出相减：低通有相位滞后，减出来的"高处"里漏着一大截低处的声音，各段都成了一个样）
        let pass = |x: &[f32], cut: f64, high: bool| {
            let w = std::f64::consts::TAU * cut / sr;
            let (alpha, cw) = (w.sin() / std::f64::consts::SQRT_2, w.cos());
            let (b0, b1) = if high { ((1.0 + cw) / 2.0, -(1.0 + cw)) } else { ((1.0 - cw) / 2.0, 1.0 - cw) };
            let (a0, a1, a2) = (1.0 + alpha, -2.0 * cw, 1.0 - alpha);
            let mut out: Vec<f32> = x.to_vec();
            for _ in 0..2 {
                let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
                for v in out.iter_mut() {
                    let x = f64::from(*v);
                    let o = (b0 * x + b1 * x1 + b0 * x2 - a1 * y1 - a2 * y2) / a0;
                    (x2, x1, y2, y1) = (x1, x, y1, o);
                    *v = o as f32;
                }
            }
            out
        };
        let band = |k: usize| -> Vec<f32> {
            match k {
                0 => pass(&y, EDGES[0], false),
                5 => pass(&y, EDGES[4], true),
                _ => pass(&pass(&y, EDGES[k - 1], true), EDGES[k], false),
            }
        };
        let bands: Vec<Vec<f32>> = (0..6).map(band).collect();
        (0..frames)
            .map(|i| {
                let mut o = [0.0; 6];
                for (k, v) in o.iter_mut().enumerate() {
                    // 比整体轻 40 dB 以上的段都算一样轻（底噪里的起伏不算音色）
                    *v = (energy(&bands[k], i) - level[i]).max(-40.0);
                }
                o
            })
            .collect()
    };
    let median_shape = |r: std::ops::Range<usize>| {
        let mut out = [0.0; 6];
        for (k, o) in out.iter_mut().enumerate() {
            *o = pct(&r.clone().map(|i| shape[i][k]).collect::<Vec<_>>(), 0.5);
        }
        out
    };
    let dist = |a: &[f64; 6], b: &[f64; 6]| a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt();
    // 两拍在哪儿分开：把唱的这一整段切成前后两段，切在哪儿两段各自最"一个样"、彼此差得最多（六个频段的占比加上整体的响度；
    // 统计上的两段切分：让"段内的起伏"加起来最小的那一刀）。开口那 60 ms、收声那 100 ms 不算。
    //（试过两种别的：拿"开口后 20–70 ms"当前一拍的样子、找第一处更像后一半的地方——ん 刚开口不稳，稳下来的哼声反倒更像后面的 う，
    //   ん→ゆ 一开口就被判成到了后一拍，报"前一拍太短"；找"前后 100 ms 差得最多的一刻"——开口以后慢慢稳下来的那一段也算变化，い→ん 被切在开头。）
    let feature = |i: usize| {
        let mut f = [0.0; 7];
        f[..6].copy_from_slice(&shape[i]);
        f[6] = level[i];
        f
    };
    let (s0, e0) = (start + 12, end.saturating_sub(20).max(start + 13));
    let total = (s0..e0).fold([0.0; 7], |mut a, i| {
        a.iter_mut().zip(feature(i)).for_each(|(x, y)| *x += y);
        a
    });
    let mut left = [0.0; 7];
    let mut best: Option<(f64, usize, f64)> = None;
    for t in s0..e0 {
        if t >= lo && t <= hi {
            let (n1, n2) = ((t - s0) as f64, (e0 - t) as f64);
            let gap2: f64 = left.iter().zip(&total).map(|(l, all)| (l / n1 - (all - l) / n2).powi(2)).sum();
            let score = n1 * n2 / (n1 + n2) * gap2;
            if best.is_none_or(|b| score > b.0) {
                best = Some((score, t, gap2.sqrt()));
            }
        }
        left.iter_mut().zip(feature(t)).for_each(|(x, y)| *x += y);
    }
    // 两段平均下来差不到 4 dB：听不出是两个音色（同一个元音接同一个元音）
    let turn = best.filter(|b| b.2 >= 4.0).map(|b| b.1);
    // 这一刀偏向切在中间（两段越均匀分数越高）：在它前后 120 ms 里再找前 100 ms 和后 100 ms 差得最多的那一刻，就是音色真正换过去的地方
    let mean = |r: std::ops::Range<usize>| {
        let n = r.len().max(1) as f64;
        r.fold([0.0; 7], |mut a, i| {
            a.iter_mut().zip(feature(i)).for_each(|(x, y)| *x += y / n);
            a
        })
    };
    let local = |t: usize| mean(t.saturating_sub(20).max(s0)..t).iter().zip(mean(t..(t + 20).min(end))).map(|(x, y)| (x - y).powi(2)).sum::<f64>();
    let turn = turn.map(|t| (t.saturating_sub(24).max(lo)..=(t + 24).min(hi)).max_by(|&a, &b| local(a).total_cmp(&local(b))).unwrap_or(t));
    let (first, second) = (median_shape(start + 4..start + 14), median_shape(start + (end - start) / 2..end));
    crate::trace(|| format!("voice record: {name}: timbre of the two syllables differs by {:.1} dB, turns at {:?}", dist(&first, &second), turn.map(ms)));
    // 前后两拍是不是同一个元音（`a ら`、`o の`）：是的话音色前后一样，"变到后一拍的样子"无从说起，只看凹下去的地方
    let same_vowel = link(name).is_some_and(|(v, m)| crate::japanese::morae(&m).is_some_and(|r| r[0].ends_with(v)));
    // 浊辅音在哪儿：嗓音不断，但响度凹下去——弹舌的 r、鼻音 m n 整体响度只掉一点，掉得多的是高处（2 kHz 以上），两样加起来看
    let high: Vec<f32> = (0..y.len()).map(|i| if i >= 2 { y[i] - 2.0 * y[i - 1] + y[i - 2] } else { 0.0 }).collect();
    let z: Vec<f64> = (0..frames).map(|i| level[i] + energy(&high, i)).collect();
    let (c0, p) = match gap.filter(|_| unvoiced) {
        Some(g) => g,
        None => {
            // 两拍的元音不一样：音色变了的那一刻前后 120 ms 里找；一样：整段里找
            let (from, to) = match turn.filter(|_| !same_vowel) {
                Some(t) => (t.saturating_sub(24).max(lo), (t + 12).min(hi)),
                None => (lo, hi),
            };
            // 凹：比它前后 150 ms 里最响的地方都低。（不能只找最低的地方：长音唱到后面慢慢轻下去，比辅音那一下还低。）
            let around = |i: usize| {
                let left = (i.saturating_sub(30).max(start)..i).map(|k| z[k]).fold(f64::MIN, f64::max);
                let right = (i + 1..=(i + 30).min(end)).map(|k| z[k]).fold(f64::MIN, f64::max);
                (left, right)
            };
            let depth = |i: usize| {
                let (l, r) = around(i);
                l.min(r) - smooth(&z, i)
            };
            let m = (from..=to).max_by(|&a, &b| depth(a).total_cmp(&depth(b))).unwrap_or(from);
            let (before, after) = around(m);
            let dip = depth(m);
            crate::trace(|| format!("voice record: {name}: the dip is {dip:.1} dB deep at {:.0} ms (same vowel on both sides: {same_vowel})", ms(m)));
            match turn.filter(|_| !same_vowel) {
                _ if dip >= 5.0 => {
                    let c0 = (lo..m).rev().find(|&i| z[i] >= before - 3.0).map_or(lo, |i| i + 1);
                    let p = (m..=hi).find(|&i| z[i] >= after - 5.0).unwrap_or(hi);
                    (c0, p)
                }
                // 没有凹（元音接元音、y、w）：音色变过去的那一刻；辅音算它前面 40 ms
                Some(t) => (t.saturating_sub(8).max(lo), t),
                // 前后同一个元音、中间是 y / w（お→よ、う→ゆ）：响度不凹，音色前后也一样，只有滑过去的那一下音色离开了一会儿——
                // 找离后一拍的音色最远的那一刻，它两边回到一半以内的地方就是这一下的头和尾
                None if same_vowel => {
                    let away = |i: usize| (i.saturating_sub(2)..=(i + 2).min(end)).map(|k| dist(&shape[k], &second)).sum::<f64>() / 5.0;
                    let m = (lo..=hi).max_by(|&a, &b| away(a).total_cmp(&away(b))).unwrap_or(lo);
                    let top = away(m);
                    crate::trace(|| format!("voice record: {name}: the timbre is {top:.1} dB away from the second syllable at {:.0} ms", ms(m)));
                    if top < 4.0 {
                        take.problems.push("the two syllables could not be told apart: sing them clearly one after the other, the first for a beat".into());
                        return take;
                    }
                    let c0 = (lo..m).rev().find(|&i| away(i) <= top / 2.0).map_or(lo, |i| i + 1);
                    let p = (m..=hi).find(|&i| away(i) <= top / 2.0).unwrap_or(hi);
                    (c0, p)
                }
                None => {
                    take.problems.push("the two syllables could not be told apart: sing them clearly one after the other, the first for a beat".into());
                    return take;
                }
            }
        }
    };
    take.start_ms = ms(c0);
    take.vowel_ms = ms(p);
    take.end_ms = ms(end);
    let total_ms = x.len() as f64 / sr * 1000.0;
    // 后一拍的元音中段：音高
    let mid = p + (end - p) * 4 / 10..p + (end - p) * 7 / 10;
    let hz: Vec<f64> = mid.filter_map(|i| voiced[i - i % 2]).collect();
    if hz.len() >= 4 {
        let med = pct(&hz, 0.5);
        let mut key = 69.0 + 12.0 * (med / 440.0).log2();
        if let Some(t) = target {
            for octave in [-12.0, 12.0] {
                if (key - octave - t).abs() < 1.5 {
                    key -= octave;
                }
            }
        }
        let cents: Vec<f64> = hz.iter().map(|h| 1200.0 * (h / med).log2()).collect();
        take.pitch = Some(key);
        take.note = Some(note_name(key));
        take.wobble_cents = Some((cents.iter().map(|c| c * c).sum::<f64>() / cents.len() as f64).sqrt());
        take.cents_off = target.map(|t| (key - t) * 100.0);
    }
    if peak_db > -0.3 {
        take.problems.push("clipped (the loudest part hit full scale): turn the input level down or step back".into());
    }
    if ms(start) < 40.0 {
        take.problems.push("the sound starts at the very beginning of the recording: wait for the count-in".into());
    }
    if take.end_ms > total_ms - 40.0 {
        take.problems.push("still sounding when the recording ended: let the note end before the last beat".into());
    }
    if ms(c0) - ms(start) < 120.0 {
        take.problems.push("the first syllable is too short: sing it for a beat before going into the second".into());
    }
    if take.end_ms - take.vowel_ms < 400.0 {
        take.problems.push(format!("the second syllable was held for only {:.1} s: hold it for about two beats", (take.end_ms - take.vowel_ms) / 1000.0));
    }
    if take.snr_db < 30.0 {
        take.warnings.push(format!("noisy: the voice is only {:.0} dB above the background (40 dB and more is good)", take.snr_db));
    }
    if let Some(off) = take.cents_off {
        if off.abs() > 150.0 {
            take.warnings.push(format!("sung on {} ({off:+.0} cents from the guide note)", take.note.clone().unwrap_or_default()));
        }
    }
    // oto：左边界在前一拍的元音里（辅音之前至多 130 ms，离前一拍出声至少 40 ms）；重叠是这一段元音里和前面的字交叉淡化的长度
    let offset = (take.start_ms - 130.0).max(ms(start) + 40.0).min(take.start_ms - 30.0).max(0.0);
    let preutter = take.vowel_ms - offset;
    let overlap = (take.start_ms - offset - 20.0).clamp(10.0, 80.0).min(preutter * 0.6);
    let consonant = preutter + ((take.end_ms - take.vowel_ms) * 0.2).clamp(30.0, 80.0);
    let length = (take.end_ms + 30.0).min(total_ms) - offset;
    let round = |v: f64| (v * 10.0).round() / 10.0;
    take.oto = [round(offset), round(consonant), round(-length), round(preutter), round(overlap)];
    take
}

/// 音源目录里某个音高的那一套放在哪儿。
pub fn set_dir(root: &Path, pitch: f64) -> PathBuf {
    root.join(note_name(pitch).replace('#', "s"))
}

/// oto.ini 里一个字的那一行。别名是 `- 字_音名`：从静音起唱的一遍，录在这个音高上。
fn oto_line(syllable: &str, pitch: f64, oto: &[f64; 5]) -> String {
    // 连着唱的两拍（`a か`）不是从静音起唱的：别名前面没有 `- `
    let head = if link(syllable).is_some() { "" } else { "- " };
    format!("{syllable}.wav={head}{syllable}_{},{},{},{},{},{}", note_name(pitch), oto[0], oto[1], oto[2], oto[3], oto[4])
}

/// 读一套里已经有的行（文件名 → 那一行）。
fn read_oto(dir: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(dir.join("oto.ini"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('=').map(|(f, _)| (f.trim().to_string(), l.trim().to_string())))
        .collect()
}

fn write_oto(dir: &Path, lines: &BTreeMap<String, String>) -> Result<(), String> {
    let text: String = lines.values().map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.join("oto.ini"), text).map_err(|e| format!("{}: {e}", dir.join("oto.ini").display()))
}

/// 音源的说明文件（没有才写）：名字，怎么录的。
fn ensure_character(root: &Path, name: &str) -> Result<(), String> {
    let path = root.join("character.txt");
    if !path.exists() {
        std::fs::write(&path, format!("name={name}\nauthor=\nweb=\n")).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let readme = root.join("readme.txt");
    if !readme.exists() {
        let text = format!(
            "{name}\n\nA singing voicebank recorded with `muser voice record`: one take per syllable (pinyin), sung from silence and held,\nin folders named after the pitch it was sung on. oto.ini is written automatically from each take.\nUse it in muser with \"instrument\": \"ysvocal:<this folder>\".\n"
        );
        std::fs::write(&readme, text).map_err(|e| format!("{}: {e}", readme.display()))?;
    }
    Ok(())
}

/// 存一条录音（16 位单声道 wav）并把它的那一行写进 oto.ini。返回 wav 的路径。
pub fn save(root: &Path, name: &str, pitch: f64, take: &Take, x: &[f32], sr: u32) -> Result<PathBuf, String> {
    if !take.problems.is_empty() {
        return Err(take.problems.join("; "));
    }
    let dir = set_dir(root, pitch);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    ensure_character(root, name)?;
    let path = dir.join(format!("{}.wav", take.syllable));
    let mut b = AudioBuffer::<f32>::new(1, x.len());
    b.channel_mut(0).copy_from_slice(x);
    manguebyte::prelude::wav::write_file(&path, &b, sr, WavFormat::Int16).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut lines = read_oto(&dir);
    lines.insert(format!("{}.wav", take.syllable), oto_line(&take.syllable, pitch, &take.oto));
    write_oto(&dir, &lines)?;
    Ok(path)
}

/// 删掉一个字的录音和它在 oto.ini 里的那一行。
pub fn remove(root: &Path, pitch: f64, syllable: &str) -> Result<(), String> {
    let dir = set_dir(root, pitch);
    let _ = std::fs::remove_file(dir.join(format!("{syllable}.wav")));
    let mut lines = read_oto(&dir);
    lines.remove(&format!("{syllable}.wav"));
    write_oto(&dir, &lines)
}

/// 这一套里已经录了哪些字。
pub fn recorded(root: &Path, pitch: f64) -> Vec<String> {
    let dir = set_dir(root, pitch);
    read_oto(&dir).keys().filter(|f| dir.join(f).exists()).filter_map(|f| f.strip_suffix(".wav").map(str::to_string)).collect()
}

/// 整个音源里已经录了哪些字（不管录在哪个音高上），和它录在哪个音高的那一套里（好几套都有时取离 `near` 最近的）。
/// 音源是慢慢攒起来的：做一首歌只录它新用到的字，以前录过的不用再录。
pub fn recorded_anywhere(root: &Path, near: f64) -> BTreeMap<String, f64> {
    let mut out: BTreeMap<String, f64> = BTreeMap::new();
    let Ok(dirs) = std::fs::read_dir(root) else { return out };
    for dir in dirs.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let Some(pitch) = dir.file_name().and_then(|n| n.to_str()).and_then(|n| parse_note(&n.replace('s', "#"))) else { continue };
        for s in read_oto(&dir).keys().filter(|f| dir.join(f).exists()).filter_map(|f| f.strip_suffix(".wav")) {
            let better = out.get(s).is_none_or(|old| (pitch - near).abs() < (old - near).abs());
            if better {
                out.insert(s.to_string(), pitch);
            }
        }
    }
    out
}

/// 统一电平的结果。
#[derive(Clone, Debug, Serialize)]
pub struct Levelled {
    /// 处理了几条、其中改了几条（差不到 0.3 dB 的不动）。
    pub takes: usize,
    pub changed: usize,
    /// 元音拉到多响（dBFS，均方根），各条原来差多少 dB（最轻的、最响的，相对拉到的响度）。
    pub target_db: f64,
    pub lowest_db: f64,
    pub highest_db: f64,
}

/// 把整个音源的录音拉到一样响（录完一批以后做一次）：每条按它元音那一段（先行发声之后到结束之前）的均方根，
/// 乘一个数拉到同一个响度，-20 dBFS。哪一条这样会破音（峰值超过 -1 dBFS），就只有那一条少拉一点。录音文件原地改写。
/// 同一个人不同时候录的、离话筒远近不一样的，唱出来就不会一个字响一个字轻。
///
/// 原来是"有哪一条会破音就全体少拉一点"：一条录音里有一下很响的杂音（碰了话筒、喷麦，峰值 -1 dBFS 而元音在 -50 dBFS），
/// 整个音源四百条全被它拖到了 -50 dBFS，唱出来像蚊子叫。
pub fn level(root: &Path) -> Result<Levelled, String> {
    // (文件, 采样, 采样率, 元音的均方根, 峰值)
    let mut takes: Vec<(PathBuf, Vec<f32>, u32, f64, f64)> = Vec::new();
    let dirs = std::fs::read_dir(root).map_err(|e| format!("{}: {e}", root.display()))?;
    for dir in dirs.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        for (file, line) in read_oto(&dir) {
            let path = dir.join(&file);
            let f: Vec<f64> = line.split_once('=').map(|(_, r)| r.split(',').skip(1).filter_map(|v| v.trim().parse().ok()).collect()).unwrap_or_default();
            if f.len() < 5 || !path.exists() {
                continue;
            }
            let (x, sr) = read(&path)?;
            let ms = f64::from(sr) / 1000.0;
            let (offset, cutoff, preutter) = (f[0], f[2], f[3]);
            let end = if cutoff < 0.0 { offset - cutoff } else { x.len() as f64 / ms - cutoff };
            let (a, b) = ((((offset + preutter + 50.0) * ms) as usize).min(x.len()), (((end - 100.0) * ms).max(0.0) as usize).min(x.len()));
            if b <= a + (0.1 * f64::from(sr)) as usize {
                continue;
            }
            let rms = (x[a..b].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / (b - a) as f64).sqrt();
            let peak = f64::from(x.iter().fold(0f32, |m, v| m.max(v.abs())));
            // oto.ini 标错了的（元音那一段标到了没声音的地方：均方根比峰值低 26 dB 以上）：不信它，量录音里响的那些地方
            //（每 20 ms 一段，比最响的一段低不到 20 dB 的都算）。不然这一条会被放大几十倍。
            let rms = if rms < 0.05 * peak {
                let hop = (0.02 * f64::from(sr)) as usize;
                let frames: Vec<f64> = x.chunks(hop.max(1)).map(|c| c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / c.len() as f64).collect();
                let top = frames.iter().cloned().fold(0.0, f64::max);
                let loud: Vec<f64> = frames.into_iter().filter(|e| *e > top * 0.01).collect();
                (loud.iter().sum::<f64>() / loud.len().max(1) as f64).sqrt()
            } else {
                rms
            };
            if rms > 1e-5 {
                takes.push((path, x, sr, rms, peak));
            }
        }
    }
    if takes.is_empty() {
        return Err(format!("{}: no recordings with an oto.ini line here", root.display()));
    }
    let ceiling = 10f64.powf(-1.0 / 20.0);
    let target = 0.1;
    let db = |v: f64| 20.0 * v.log10();
    let (mut changed, mut lowest, mut highest) = (0, 0f64, 0f64);
    for (path, x, sr, rms, peak) in &takes {
        let gain = (target / rms).min(ceiling / peak.max(1e-9));
        (lowest, highest) = (lowest.min(-db(target / rms)), highest.max(-db(target / rms)));
        if db(gain).abs() < 0.3 {
            continue;
        }
        let mut b = AudioBuffer::<f32>::new(1, x.len());
        b.channel_mut(0).iter_mut().zip(x).for_each(|(o, v)| *o = (*v * gain as f32).clamp(-1.0, 1.0));
        manguebyte::prelude::wav::write_file(path, &b, *sr, WavFormat::Int16).map_err(|e| format!("{}: {e}", path.display()))?;
        changed += 1;
    }
    Ok(Levelled { takes: takes.len(), changed, target_db: db(target), lowest_db: lowest, highest_db: highest })
}

/// 读一条 wav（单声道）。
pub fn read(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let f = manguebyte::formats::read_file(path).map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    let src = &f.buffer;
    let mut mono = vec![0f32; src.num_frames()];
    for c in 0..src.num_channels() {
        for (m, v) in mono.iter_mut().zip(src.channel(c)) {
            *m += *v / src.num_channels() as f32;
        }
    }
    Ok((mono, f.sample_rate))
}

/// 给一个目录里已有的录音（`<字>.wav`，别处录的也行）重新量一遍、写 oto.ini（`muser voice label`）。
/// `pitch` 没给时用每条录音自己量到的音高的中位数。返回每条的结果。
pub fn label(dir: &Path, pitch: Option<f64>) -> Result<(f64, Vec<Take>), String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")))
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("{}: no wav files here (name them after the syllable: ba.wav, zhong.wav)", dir.display()));
    }
    let mut takes = Vec::new();
    for f in &files {
        let Some(s) = f.file_stem().and_then(|n| n.to_str()).and_then(entry) else { continue };
        let (x, sr) = read(f)?;
        takes.push(analyze(&x, f64::from(sr), &s, pitch));
    }
    let mut keys: Vec<f64> = takes.iter().filter_map(|t| t.pitch).collect();
    keys.sort_by(|a, b| a.total_cmp(b));
    let pitch = pitch.or_else(|| keys.get(keys.len() / 2).map(|k| k.round())).ok_or("no pitch could be measured in these recordings")?;
    let lines: BTreeMap<String, String> =
        takes.iter().filter(|t| t.problems.is_empty()).map(|t| (format!("{}.wav", t.syllable), oto_line(&t.syllable, pitch, &t.oto))).collect();
    write_oto(dir, &lines)?;
    Ok((pitch, takes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 连着唱的两个元音（お→え：第一共振峰差不多，只有第二共振峰从 800 Hz 到 1900 Hz），中间不停：找得到后一拍从哪儿开始。
    /// （原来各段的响度是拿低通的输出相减算的，段和段之间漏得厉害，这两个元音量出来只差 1.5 dB，报"两拍分不出来"，要停一下再唱才过。）
    #[test]
    fn two_vowels_sung_into_each_other_are_told_apart() {
        let sr = 48_000.0;
        let n = |s: f64| (s * sr) as usize;
        let mut x = vec![0f32; n(0.4 + 0.6 + 1.2 + 0.4)];
        let mut seed = 3u32;
        for v in x.iter_mut() {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *v = ((seed >> 16) as f32 / 32768.0 - 1.0) * 0.0005;
        }
        // 220 Hz 的脉冲串过两个共振峰；第二共振峰在 1.0 秒前后 60 ms 里从 800 Hz 滑到 1900 Hz
        let (mut s1, mut s2) = ([0f64; 2], [0f64; 2]);
        let (from, to) = (n(0.4), n(2.2));
        for (i, v) in x.iter_mut().enumerate().take(to).skip(from) {
            let t = i as f64 / sr;
            let f2 = 800.0 + 1100.0 * ((t - 0.97) / 0.06).clamp(0.0, 1.0);
            let pulse = if (i - from) % (sr as usize / 220) == 0 { 1.0 } else { 0.0 };
            let mut o = 0.0;
            for (st, f, bw) in [(&mut s1, 480.0, 80.0), (&mut s2, f2, 120.0)] {
                let r = (-std::f64::consts::PI * bw / sr).exp();
                let y = pulse + 2.0 * r * (std::f64::consts::TAU * f / sr).cos() * st[0] - r * r * st[1];
                st[1] = st[0];
                st[0] = y;
                o += y;
            }
            let edge = ((i - from).min(to - i) as f64 / n(0.03) as f64).min(1.0);
            *v += (o * 0.01 * edge) as f32;
        }
        let take = analyze(&x, sr, "o え", Some(57.0));
        assert!(take.problems.is_empty(), "{:?}", take.problems);
        assert!((take.vowel_ms - 1000.0).abs() < 60.0, "second syllable found at {} ms", take.vowel_ms);
        assert_eq!(oto_line("o え", 57.0, &take.oto).split('=').nth(1).unwrap().split(',').next(), Some("o え_A3"));
    }

    /// 一条假录音：0.5 秒静（很轻的噪声），`cons` 秒的辅音（噪声，或给浊声母用的暗的嗡声），1.2 秒 220 Hz 的 "a"，再 0.5 秒静。
    fn fake(cons: f64, voiced_consonant: bool) -> (Vec<f32>, f64) {
        let sr = 48_000.0;
        let n = |s: f64| (s * sr) as usize;
        let mut x = vec![0f32; n(0.5 + cons + 1.2 + 0.5)];
        let mut seed = 7u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as f32 / 32768.0 - 1.0
        };
        for v in x.iter_mut() {
            *v = rnd() * 0.0005;
        }
        let res = |f: f64, bw: f64| {
            let r = (-std::f64::consts::PI * bw / sr).exp();
            (2.0 * r * (std::f64::consts::TAU * f / sr).cos(), -r * r)
        };
        let voice = |x: &mut [f32], from: usize, to: usize, formants: &[(f64, f64)], gain: f64| {
            let mut y = vec![0f64; to - from];
            let mut next = 0.0;
            for (i, v) in y.iter_mut().enumerate() {
                if i as f64 >= next {
                    next += sr / 220.0;
                    *v = 1.0;
                }
            }
            for &(f, bw) in formants {
                let (a1, a2) = res(f, bw);
                let (mut y1, mut y2) = (0f64, 0f64);
                for v in y.iter_mut() {
                    let o = *v + a1 * y1 + a2 * y2;
                    (y2, y1) = (y1, o);
                    *v = o;
                }
            }
            let peak = y.iter().fold(0f64, |m, v| m.max(v.abs()));
            for (i, v) in y.iter().enumerate() {
                let fade = (i.min(y.len() - i) as f64 / (0.01 * sr)).min(1.0);
                x[from + i] += (v / peak * gain * fade) as f32;
            }
        };
        let (c0, v0) = (n(0.5), n(0.5 + cons));
        if voiced_consonant {
            voice(&mut x, c0, v0, &[(250.0, 60.0)], 0.1);
        } else {
            for v in x[c0..v0].iter_mut() {
                *v += rnd() * 0.05;
            }
        }
        voice(&mut x, v0, v0 + n(1.2), &[(800.0, 80.0), (1200.0, 100.0)], 0.5);
        (x, sr)
    }

    #[test]
    fn the_syllable_table_is_sane() {
        let all = mandarin();
        assert!((400..=420).contains(&all.len()), "{} syllables", all.len());
        let mut sorted = all.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len(), "no duplicates");
        for s in ["ba", "zhuang", "xiong", "nv", "lve", "ju", "quan", "yue", "er", "weng", "a", "shi", "zi"] {
            assert!(all.iter().any(|x| x == s), "{s} is in the list");
        }
        assert_eq!(syllable("- Guang1"), Some("guang".into()));
        assert_eq!(syllable("lü"), Some("lv".into()));
        assert_eq!(syllable("ang g"), None);
        assert_eq!(syllable("Ni@Breathy"), Some("ni@breathy".into()));
        assert_eq!(syllable("ni@"), None);
    }

    #[test]
    fn finds_the_consonant_and_the_vowel() {
        // 清声母：0.12 秒的噪声，然后元音
        let (x, sr) = fake(0.12, false);
        let t = analyze(&x, sr, "sa", Some(57.0));
        assert!(t.problems.is_empty(), "{:?}", t.problems);
        assert!((t.start_ms - 500.0).abs() < 30.0, "sound starts at {} ms", t.start_ms);
        assert!((t.vowel_ms - 620.0).abs() < 35.0, "vowel starts at {} ms", t.vowel_ms);
        assert!((t.end_ms - 1820.0).abs() < 40.0, "ends at {} ms", t.end_ms);
        assert!((t.pitch.unwrap() - 57.0).abs() < 0.2, "pitch {:?}", t.pitch);
        assert_eq!(t.note.as_deref(), Some("A3"));
        // oto：先行发声大约是辅音的长度加左边界前的 20 ms
        assert!((t.oto[3] - 140.0).abs() < 40.0, "preutterance {}", t.oto[3]);
        assert!(t.oto[2] < -1200.0, "cutoff {}", t.oto[2]);
        // 浊声母：0.1 秒暗的嗡声，元音从高处亮起来算
        let (x, sr) = fake(0.1, true);
        let t = analyze(&x, sr, "ma", None);
        assert!(t.problems.is_empty(), "{:?}", t.problems);
        assert!((t.vowel_ms - 600.0).abs() < 40.0, "vowel of 'ma' starts at {} ms", t.vowel_ms);
        // 开口前 0.3 秒有一下咂嘴声：声母还是从擦音开始算
        let (mut x, sr) = fake(0.12, false);
        let at = (0.2 * sr) as usize;
        for (k, v) in x[at..at + 480].iter_mut().enumerate() {
            *v += 0.02 * ((k as f32) * 0.9).sin();
        }
        let t = analyze(&x, sr, "sa", None);
        assert!((t.start_ms - 500.0).abs() < 30.0, "a click before the syllable is not its start ({} ms)", t.start_ms);
        // 零声母：一出声就是元音
        let (x, sr) = fake(0.0, false);
        let t = analyze(&x, sr, "a", None);
        assert!((t.vowel_ms - t.start_ms).abs() < 25.0 && t.oto[3] < 50.0, "{t:?}");
    }

    #[test]
    fn says_what_is_wrong_with_a_take() {
        let (x, sr) = fake(0.1, false);
        let quiet: Vec<f32> = x.iter().map(|v| v * 0.001).collect();
        assert!(analyze(&quiet, sr, "sa", None).problems[0].contains("silent"));
        let loud: Vec<f32> = x.iter().map(|v| (v * 4.0).clamp(-1.0, 1.0)).collect();
        assert!(analyze(&loud, sr, "sa", None).problems.iter().any(|p| p.contains("clipped")));
        let early = &x[(0.49 * sr) as usize..];
        assert!(analyze(early, sr, "sa", None).problems.iter().any(|p| p.contains("count-in")));
        let off = analyze(&x, sr, "sa", Some(64.0));
        assert!(off.problems.is_empty() && off.warnings.iter().any(|w| w.contains("cents")), "{off:?}");
    }

    #[test]
    fn a_recorded_folder_sings() {
        // 存两条录音，按 ysvocal: 读回来、唱一个音
        let root = std::env::temp_dir().join(format!("muser-voice-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for s in ["sa", "ma"] {
            let (x, sr) = fake(0.1, s == "ma");
            let t = analyze(&x, sr, s, Some(57.0));
            save(&root, "test voice", 57.0, &t, &x, sr as u32).unwrap();
        }
        assert_eq!(recorded(&root, 57.0), vec!["ma".to_string(), "sa".to_string()]);
        // 换一个音高再录一遍 sa：整个音源里它算录过了，取离要唱的音高近的那一套
        let (x, sr) = fake(0.1, false);
        save(&root, "test voice", 62.0, &analyze(&x, sr, "sa", None), &x, sr as u32).unwrap();
        let all = recorded_anywhere(&root, 63.0);
        assert_eq!((all.get("sa"), all.get("ma")), (Some(&62.0), Some(&57.0)));
        remove(&root, 62.0, "sa").unwrap();
        // 统一电平：一条录得轻一半的，拉回到和别的一样响；再做一遍不用改
        let (x, sr) = fake(0.1, false);
        let quiet: Vec<f32> = x.iter().map(|v| v * 0.5).collect();
        save(&root, "test voice", 57.0, &analyze(&quiet, sr, "la", None), &quiet, sr as u32).unwrap();
        let l = level(&root).unwrap();
        assert_eq!((l.takes, l.changed), (3, 3));
        assert!((l.highest_db - l.lowest_db - 6.0).abs() < 0.5, "{l:?}");
        assert_eq!(level(&root).unwrap().changed, 0);
        // 一条录音里有一下很响的杂音（碰了话筒）：只有它自己拉不到那么响，别的不被它拖下去
        let mut bumped = x.clone();
        let at = bumped.len() - 4_000;
        bumped[at..at + 40].iter_mut().for_each(|v| *v = 0.95);
        let take = Take { syllable: "ka".into(), ..analyze(&x, sr, "ka", None) };
        save(&root, "test voice", 57.0, &take, &bumped, sr as u32).unwrap();
        let before = read(&set_dir(&root, 57.0).join("sa.wav")).unwrap().0;
        level(&root).unwrap();
        let after = read(&set_dir(&root, 57.0).join("sa.wav")).unwrap().0;
        let rms = |v: &[f32]| (v.iter().map(|a| f64::from(*a).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
        assert!((rms(&after) / rms(&before) - 1.0).abs() < 0.05, "the other takes keep their level: {} -> {}", rms(&before), rms(&after));
        remove(&root, 57.0, "ka").unwrap();
        remove(&root, 57.0, "la").unwrap();
        let bank = crate::ysvocal::load(&root).unwrap();
        assert_eq!(bank.name, "test voice");
        let e = bank.find("sa", 60.0).expect("sa is in the bank");
        assert_eq!(e.pitch, Some(57.0));
        assert!(e.alias.starts_with('-'));
        remove(&root, 57.0, "ma").unwrap();
        assert_eq!(recorded(&root, 57.0), vec!["sa".to_string()]);
        let _ = std::fs::remove_dir_all(root);
    }
}
