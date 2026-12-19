//! 说唱：把词按节奏写出来，直接当 clip 的内容，每个字的音高照它的声调走。
//!
//! ```json
//! { "start": 0, "length": 8, "rap": "今天 的 风 有点 大 0 | 吹得 我 头发 乱了 - 0 0" }
//! ```
//!
//! - 空格隔开的每一"词"占一个 `unit`（默认半拍）；一个词里几个字平分它（`今天` 是两个十六分音符，`吹得我` 是三连音）。
//! - `-` 把前一个字拖长一格，`0`（或 `.`）空一格；`|` 只是给人看的小节线；换行或 `/` 是一句的结束（下一句的音高从头起）。
//! - 字后面的 `^`：这个字是重音（响一点、高一点）。
//! - 多音字、变调照最常见的读法和下面的规矩来；不对的在字后面写出来：`重(chong2)`、`行(hang2)`。拼音、英文直接写：`yo`、`go2`。
//! - 音高不是旋律，是说话的调子：以 `pitch`（说话的音高，默认 D3）为中心，一声高平、二声升、三声低、四声降、轻声跟着前一个字；
//!   一句话里慢慢往下走（`fall` 个半音）。`"tones": false` 是一个音高念到底（念经、机器人）。
//!
//! 声调的五度（一声 55、二声 35、三声 214——连着说的时候是 21、四声 51）是赵元任的五度标调法给普通话四声定的值；
//! 轻声跟着前一个字（一声后 2、二声后 3、三声后 4、四声后 1）；两个三声连着前一个念成二声，"一""不"在四声前念二声、
//! "一"在别的声调前念四声——这几条是普通话教材里通行的变调规则。每个字的声调照 Unihan（见 `scripts/hanzi_tones.py`）。

use crate::{Beats, Note};
use serde::{Deserialize, Serialize};

const TONES: &str = include_str!("hanzi_tone.txt");

/// 一个汉字的读音（带声调：`zhong4`；头一个最常见）。表里没有的是空的。
pub fn readings(ch: char) -> &'static [String] {
    static TABLE: std::sync::OnceLock<std::collections::HashMap<char, Vec<String>>> = std::sync::OnceLock::new();
    TABLE
        .get_or_init(|| {
            TONES
                .lines()
                .filter_map(|l| {
                    let mut parts = l.split(' ');
                    let ch = parts.next()?.chars().next()?;
                    Some((ch, parts.map(str::to_string).collect()))
                })
                .collect()
        })
        .get(&ch)
        .map_or(&[], Vec::as_slice)
}

/// clip 的 `rap`：一个字符串，或带选项的对象。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Rap {
    Text(String),
    Full {
        text: String,
        /// 一个词占几拍，默认 0.5。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<f64>,
        /// 说话的音高（MIDI，四个声调围着它），默认 50（D3）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pitch: Option<f64>,
        /// 最高的调到最低的调隔几个半音，默认 6。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<f64>,
        /// 一句话从头到尾往下走几个半音，默认 2。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fall: Option<f64>,
        /// 力度的倍数，默认 1。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        velocity: Option<f32>,
        /// 照声调走（默认）；false 是一个音高念到底。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tones: Option<bool>,
        /// 念法（[`STYLES`]）：`talk` 像说话（默认）、`chant` 一个音高念到底、`wide` 声调的起伏大一倍（夸张、戏剧）。
        /// 它只是给 `range`、`tones` 定个默认；这两样自己写了的照写的。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<String>,
    },
}

/// 几种念法：（名字, 声调的幅度, 照不照声调, 说明）。
pub const STYLES: &[(&str, f64, bool, &str)] = &[
    ("talk", 6.0, true, "like speech: every syllable follows its tone (the default)"),
    ("chant", 6.0, false, "everything on one pitch: a chant, a machine"),
    ("wide", 12.0, true, "the tones twice as wide: exaggerated, theatrical"),
];

/// 展开以后的一个字：给人看、也给 `muser rap` 打出来核对读音。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Syllable {
    /// 写的字（汉字，或者拼音 / 英文本身）。
    pub text: String,
    /// 唱出来的读音（不带声调的拼音）。
    pub lyric: String,
    /// 声调：1–4，5 是轻声，0 是没有声调的（英文、拟声）。
    pub tone: u8,
    /// 从 clip 开头起第几拍、多长（拍）。
    pub start: f64,
    pub length: f64,
    pub accent: bool,
    /// 第几句（从 0 起）。
    pub line: usize,
    /// 这个字有别的读法（多音字）：都列出来，头一个是用的那个。
    pub others: Vec<String>,
}

/// 拼音加声调（`zhong4`、`de5`、`yo`）拆成（不带调的, 调）。
fn toned(p: &str) -> (String, u8) {
    let p = p.trim().to_lowercase().replace('ü', "v");
    match p.chars().last().and_then(|c| c.to_digit(10)) {
        Some(d @ 1..=5) => (p[..p.len() - 1].to_string(), d as u8),
        _ => (p, 0),
    }
}

impl Rap {
    fn parts(&self) -> (&str, f64, f64, f64, f64, f32, bool) {
        match self {
            Rap::Text(t) => (t, 0.5, 50.0, 6.0, 2.0, 1.0, true),
            Rap::Full { text, unit, pitch, range, fall, velocity, tones, style } => {
                // 念法给幅度和照不照声调定个默认；不认识的念法在 expand 里报
                let (_, wide, toned, _) = style.as_deref().and_then(|s| STYLES.iter().find(|x| x.0 == s)).copied().unwrap_or(STYLES[0]);
                (text, unit.unwrap_or(0.5), pitch.unwrap_or(50.0), range.unwrap_or(wide), fall.unwrap_or(2.0), velocity.unwrap_or(1.0), tones.unwrap_or(toned))
            }
        }
    }

    /// 词照节奏排开：每个字在第几拍、多长、读什么、第几声。
    pub fn syllables(&self) -> Result<Vec<Syllable>, String> {
        let (text, unit, ..) = self.parts();
        if !(unit > 0.0 && unit <= 8.0) {
            return Err(format!("rap.unit = {unit} must be in (0, 8] beats"));
        }
        let mut out: Vec<Syllable> = Vec::new();
        let mut at = 0.0;
        // 空的句子（"/" 后面紧跟着换行）不算一句
        for (line, phrase) in text.split(['\n', '/', '／']).filter(|p| !p.trim().is_empty()).enumerate() {
            for word in phrase.split_whitespace().filter(|w| !matches!(*w, "|" | "｜" | "‖")) {
                // 这个词里的格子：字、拖长、空
                #[derive(Debug)]
                enum Cell {
                    Syl(String, String, u8, Vec<String>, bool),
                    Hold,
                    Rest,
                }
                let mut cells: Vec<Cell> = Vec::new();
                let chars: Vec<char> = word.chars().collect();
                let mut i = 0;
                while i < chars.len() {
                    let c = chars[i];
                    match c {
                        '-' | '—' | '－' | '~' => cells.push(Cell::Hold),
                        '0' | '.' | '·' | '。' if !c.is_alphabetic() => {
                            // 句号这类标点也当成一格空的不合适：只有 0 . · 是空格子
                            if c == '。' {
                                i += 1;
                                continue;
                            }
                            cells.push(Cell::Rest);
                        }
                        '^' => match cells.last_mut() {
                            Some(Cell::Syl(.., accent)) => *accent = true,
                            _ => return Err(format!("rap: '^' in '{word}' marks the syllable before it as an accent")),
                        },
                        '(' | '（' => {
                            // 前一个字的读音写在括号里
                            let end = chars[i..].iter().position(|x| matches!(x, ')' | '）')).ok_or_else(|| format!("rap: '(' without ')' in '{word}'"))?;
                            let said: String = chars[i + 1..i + end].iter().collect();
                            let (p, tone) = toned(&said);
                            match cells.last_mut() {
                                Some(Cell::Syl(_, lyric, t, others, _)) if !p.is_empty() && p.chars().all(|x| x.is_ascii_lowercase()) => {
                                    (*lyric, *t) = (p, tone);
                                    // 写明了的读音不再变调
                                    others.clear();
                                    others.push("=".into());
                                }
                                _ => {
                                    return Err(format!(
                                        "rap: '({said})' in '{word}': a reading in brackets follows the character it belongs to, e.g. 重(chong2)"
                                    ))
                                }
                            }
                            i += end;
                        }
                        _ if c.is_ascii_alphabetic() => {
                            // 一串字母（后面可以跟一个声调数字）是一个音节
                            let mut j = i;
                            while j < chars.len() && chars[j].is_ascii_alphabetic() {
                                j += 1;
                            }
                            if j < chars.len() && matches!(chars[j], '1'..='5') {
                                j += 1;
                            }
                            let said: String = chars[i..j].iter().collect();
                            let (p, tone) = toned(&said);
                            cells.push(Cell::Syl(said.clone(), p, tone, Vec::new(), false));
                            i = j - 1;
                        }
                        _ => match readings(c) {
                            [] if c.is_alphanumeric() => {
                                return Err(format!("rap: '{c}' in '{word}' has no reading in the table: write it after the character, e.g. {c}(pin1)"))
                            }
                            // 标点
                            [] => {}
                            all => {
                                let (p, tone) = toned(&all[0]);
                                cells.push(Cell::Syl(c.to_string(), p, tone, all.to_vec(), false));
                            }
                        },
                    }
                    i += 1;
                }
                if cells.is_empty() {
                    continue;
                }
                let each = unit / cells.len() as f64;
                // 词里的变调：两个三声连着前一个念二声；"一""不"看后面的字
                for k in 0..cells.len().saturating_sub(1) {
                    let next = match &cells[k + 1] {
                        Cell::Syl(_, _, t, ..) => *t,
                        _ => continue,
                    };
                    if let Cell::Syl(text, _, tone, others, _) = &mut cells[k] {
                        if others.first().is_some_and(|o| o == "=") {
                            continue;
                        }
                        if (*tone == 3 && next == 3) || (text == "不" && next == 4) {
                            *tone = 2;
                        } else if text == "一" {
                            *tone = if next == 4 {
                                2
                            } else if (1..=3).contains(&next) {
                                4
                            } else {
                                *tone
                            };
                        }
                    }
                }
                for cell in cells {
                    match cell {
                        Cell::Syl(text, lyric, tone, others, accent) => out.push(Syllable {
                            text,
                            lyric,
                            tone,
                            start: at,
                            length: each,
                            accent,
                            line,
                            others: others.into_iter().filter(|o| o != "=").collect(),
                        }),
                        Cell::Hold => match out.last_mut().filter(|s| (s.start + s.length - at).abs() < 1e-9) {
                            Some(s) => s.length += each,
                            None => return Err(format!("rap: '-' in '{word}' holds the syllable before it, and there is none (use 0 for a rest)")),
                        },
                        Cell::Rest => {}
                    }
                    at += each;
                }
            }
        }
        if out.is_empty() {
            return Err("rap is empty (e.g. \"今天 的 风 有点 大 0 | 吹得 我 头发 乱了 - 0 0\")".into());
        }
        Ok(out)
    }

    /// 一遍多少拍。
    pub fn beats(&self) -> Result<f64, String> {
        let (text, unit, ..) = self.parts();
        let words = text.split(['\n', '/', '／']).flat_map(str::split_whitespace).filter(|w| !matches!(*w, "|" | "｜" | "‖")).count();
        self.syllables().map(|_| words as f64 * unit)
    }

    /// 展开成音符（相对 clip 起点）：每个字一个音符（带 `lyric` 和 `text`），声调里要走的音高是后面跟着的 `+` 音符。
    /// `seconds_per_beat`：字太短的时候（不到十分之一秒）不拆，只取这个调的大概位置。
    pub fn expand(&self, length: f64, seconds_per_beat: f64) -> Result<Vec<Note>, String> {
        let (_, _, pitch, range, fall, scale, tones) = self.parts();
        if let Rap::Full { style: Some(s), .. } = self {
            if !STYLES.iter().any(|x| x.0 == s) {
                return Err(format!("rap.style '{s}': one of {}", STYLES.iter().map(|x| x.0).collect::<Vec<_>>().join(", ")));
            }
        }
        if !(24.0..=96.0).contains(&pitch) || !(0.0..=24.0).contains(&range) || !(0.0..=12.0).contains(&fall) || !(scale > 0.0 && scale <= 2.0) {
            return Err("rap: pitch 24 … 96 (MIDI), range 0 … 24 semitones, fall 0 … 12 semitones, velocity (0, 2]".into());
        }
        let syl = self.syllables()?;
        let mut notes = Vec::new();
        let mut before = 0u8;
        for (i, s) in syl.iter().enumerate() {
            if s.start >= length - 1e-9 {
                break;
            }
            // 这一句里走到哪儿了（0 … 1）：音高跟着往下
            let (first, count) = (syl.iter().position(|x| x.line == s.line).unwrap_or(i), syl.iter().filter(|x| x.line == s.line).count());
            let along = if count > 1 { (i - first) as f64 / (count - 1) as f64 } else { 0.0 };
            let last = i + 1 == syl.len() || syl[i + 1].line != s.line;
            let seconds = s.length * seconds_per_beat;
            // 五度：5 最高，1 最低
            let levels: Vec<f64> = if !tones {
                vec![3.0]
            } else {
                match (s.tone, seconds) {
                    (1, _) => vec![5.0],
                    (2, t) if t < 0.1 => vec![4.0],
                    (2, _) => vec![3.0, 5.0],
                    (3, t) if t < 0.1 => vec![1.5],
                    (3, t) if last && t >= 0.3 => vec![2.0, 1.0, 4.0],
                    (3, _) => vec![2.0, 1.0],
                    (4, t) if t < 0.1 => vec![4.0],
                    (4, t) if t >= 0.25 => vec![5.0, 3.0, 1.0],
                    (4, _) => vec![5.0, 1.0],
                    // 轻声跟着前一个字
                    (5, _) => vec![match before {
                        1 => 2.0,
                        2 => 3.0,
                        3 => 4.0,
                        _ => 1.0,
                    }],
                    _ => vec![3.0],
                }
            };
            before = s.tone;
            let on_beat = (s.start - s.start.round()).abs() < 1e-6;
            let velocity =
                (0.74 * scale * if s.accent { 1.22 } else { 1.0 } * if on_beat { 1.08 } else { 1.0 } * if s.tone == 5 { 0.85 } else { 1.0 }).clamp(0.05, 1.0);
            let len = s.length.min(length - s.start);
            let part = len / levels.len() as f64;
            for (k, level) in levels.iter().enumerate() {
                let semis = pitch + (level - 3.0) * range / 4.0 - fall * along + if s.accent { 1.0 } else { 0.0 };
                let mut note = Note::new(semis.round().clamp(0.0, 127.0) as u8, Beats(s.start + part * k as f64), Beats(part));
                note.velocity = velocity;
                note.lyric = Some(if k == 0 { s.lyric.clone() } else { "+".into() });
                note.text = (k == 0).then(|| s.text.clone());
                notes.push(note);
            }
        }
        Ok(notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> Vec<(String, u8, f64, f64)> {
        Rap::Text(text.into()).syllables().unwrap().into_iter().map(|s| (s.lyric, s.tone, s.start, s.length)).collect()
    }

    #[test]
    fn words_share_the_beat_and_marks_do_what_they_say() {
        // 一个词半拍；两个字各四分之一拍；- 拖长；0 空着；| 不占地方
        let s = said("今天 的 风 - 0 | 大");
        assert_eq!(s.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["jin", "tian", "de", "feng", "da"]);
        assert_eq!(s.iter().map(|x| x.1).collect::<Vec<_>>(), [1, 1, 5, 1, 4]);
        assert_eq!(s.iter().map(|x| (x.2, x.3)).collect::<Vec<_>>(), [(0.0, 0.25), (0.25, 0.25), (0.5, 0.5), (1.0, 1.0), (2.5, 0.5)]);
        assert_eq!(Rap::Text("今天 的 风 - 0 | 大".into()).beats().unwrap(), 3.0);
        // 变调：两个三声、"不"在四声前、"一"；括号里写明的读音照写的来
        assert_eq!(said("你好")[0].1, 2);
        assert_eq!(said("不要")[0].1, 2);
        assert_eq!((said("一个")[0].1, said("一天")[0].1, said("一")[0].1), (2, 4, 1));
        assert_eq!(said("一样")[0].1, 2);
        assert_eq!(said("重(chong2)来")[0], ("chong".to_string(), 2, 0.0, 0.25));
        // 拼音、英文直接写；重音
        let mixed = Rap::Text("yo 我^ go2".into()).syllables().unwrap();
        assert_eq!((mixed[0].lyric.as_str(), mixed[0].tone, mixed[1].accent, mixed[2].tone), ("yo", 0, true, 2));
        // 换行是下一句
        assert_eq!(Rap::Text("风 大 / 天 黑".into()).syllables().unwrap().iter().map(|s| s.line).collect::<Vec<_>>(), [0, 0, 1, 1]);
        assert!(Rap::Text("- 风".into()).syllables().is_err());
        assert!(Rap::Text("".into()).syllables().is_err());
    }

    #[test]
    fn the_pitch_follows_the_tones() {
        // 慢一点（一拍一个字、一拍半秒）：一声一个高音；二声低到高；三声低；四声高到低
        let notes = |text: &str| {
            Rap::Full { text: text.into(), unit: Some(1.0), pitch: Some(50.0), range: Some(8.0), fall: Some(0.0), velocity: None, tones: None, style: None }
                .expand(8.0, 0.5)
                .unwrap()
        };
        let pitches = |text: &str| notes(text).iter().map(|n| n.pitch).collect::<Vec<_>>();
        assert_eq!(pitches("天"), [54]);
        assert_eq!(pitches("来"), [50, 54]);
        assert_eq!(pitches("我 天")[..2], [48, 46]);
        // 句尾的三声够长：低下去再扬起来
        assert_eq!(pitches("我"), [48, 46, 52]);
        assert_eq!(pitches("去"), [54, 50, 46]);
        // 字和读音在头一个音符上，后面的是接着唱的
        let n = notes("来");
        assert_eq!((n[0].lyric.as_deref(), n[0].text.as_deref(), n[1].lyric.as_deref()), (Some("lai"), Some("来"), Some("+")));
        // 一句话往下走；不照声调就是一个音高
        let falling = Rap::Full {
            text: "天 天 天".into(),
            unit: Some(1.0),
            pitch: Some(50.0),
            range: Some(8.0),
            fall: Some(4.0),
            velocity: None,
            tones: None,
            style: None,
        }
        .expand(8.0, 0.5)
        .unwrap();
        assert_eq!(falling.iter().map(|n| n.pitch).collect::<Vec<_>>(), [54, 52, 50]);
        let flat = Rap::Full {
            text: "天 来 我 去".into(),
            unit: None,
            pitch: Some(50.0),
            range: None,
            fall: Some(0.0),
            velocity: None,
            tones: Some(false),
            style: None,
        }
        .expand(8.0, 0.5)
        .unwrap();
        assert!(flat.iter().all(|n| n.pitch == 50));
        // 念法：chant 一个音高，wide 幅度大一倍；不认识的说出来
        let styled = |style: &str| {
            Rap::Full {
                text: "天 去".into(),
                unit: Some(1.0),
                pitch: Some(50.0),
                range: None,
                fall: Some(0.0),
                velocity: None,
                tones: None,
                style: Some(style.into()),
            }
            .expand(8.0, 0.5)
        };
        assert!(styled("chant").unwrap().iter().all(|n| n.pitch == 50));
        assert_eq!((styled("talk").unwrap()[0].pitch, styled("wide").unwrap()[0].pitch), (53, 56));
        assert!(styled("sideways").is_err());
        // 表里每个字都有读音和声调
        assert_eq!((readings('的')[0].as_str(), readings('发')), ("de5", &["fa1".to_string(), "fa4".to_string()][..]));
    }
}
