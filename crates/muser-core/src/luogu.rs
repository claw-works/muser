//! 锣鼓经：京剧锣鼓的口念谱，直接写成 clip 的内容。
//!
//! ```json
//! { "start": 0, "length": 10, "luogu": "0 答台 | 仓 - | 仓 切台 | 仓 切 | 仓 0" }
//! ```
//!
//! - 空格隔开的每一"词"占一个 `unit`（默认 1 拍）；一个词里几个字平分这一拍（`切台` 是两个半拍，`仓--切` 是附点加一个十六分）。
//! - `-` `0` `乙` 是空（不打，前面的锣接着响）；`|` 只是给人看的小节线。
//! - 词里带 `^`：这一拍延长（谱上的延长记号）。
//! - `( … )*4` 把括号里的打四遍；`@急急风*4` 是叫得出名字的锣鼓点（`*4` 是谱上反复的那几截各打几遍），见 [`PATTERNS`]。
//! - `小钹:` 之后钹的字（才、切、七）打在小钹上，`铙钹:` 换回来。
//! - 每个字打哪几件见 [`SYLLABLES`]；键位是 `yinse:kit/cloudbeer/jingju-luogu` 的。
//!
//! 字和锣鼓点照刘越主讲《京剧打击乐·锣鼓经》（北京文化艺术音像出版社，1988）画面上的谱：大锣的锣鼓点里钹念"切"，
//! 小钹的念"才"；各家口念的写法不完全一样，要别的打法直接写 `notes`。

use crate::{Beats, Note};
use serde::{Deserialize, Serialize};

const BANGU: u8 = 40;
const BAN: u8 = 39;
const TANGGU: u8 = 38;
const DALUO: u8 = 49;
const XIAOLUO: u8 = 52;
const XIAOBO: u8 = 55;
const NAOBO: u8 = 57;
const NAOBO_MUTE: u8 = 58;

/// 字 → 同时打的几件（键, 力度）。
pub const SYLLABLES: &[(&str, &[(u8, f32)], &str)] = &[
    ("仓匡光", &[(DALUO, 0.95), (NAOBO, 0.8), (XIAOLUO, 0.6), (BANGU, 0.6)], "big gong, cymbals and small gong together"),
    ("顷", &[(DALUO, 0.5), (NAOBO, 0.4), (XIAOLUO, 0.35)], "the same, soft"),
    ("空孔", &[(DALUO, 0.5)], "big gong alone, soft"),
    ("切才", &[(NAOBO, 0.8), (XIAOLUO, 0.5), (BANGU, 0.5)], "cymbals (with the small gong); after 小钹: the small cymbals alone"),
    ("七", &[(NAOBO, 0.65), (BANGU, 0.45)], "cymbals alone, lighter"),
    ("扑", &[(NAOBO_MUTE, 0.75)], "cymbals pressed together (muted)"),
    ("台", &[(XIAOLUO, 0.8), (BANGU, 0.45)], "small gong"),
    ("另令", &[(XIAOLUO, 0.45)], "small gong, soft"),
    ("大答", &[(BANGU, 0.8)], "bangu, one stick"),
    ("八", &[(BANGU, 0.95)], "bangu, both sticks together"),
    ("扎", &[(BAN, 0.8), (BANGU, 0.8)], "clapper and bangu together"),
    ("多拉龙哆", &[(BANGU, 0.5)], "bangu, a light stroke"),
    ("冬", &[(BANGU, 0.7)], "bangu (the second of 龙冬)"),
    ("咚", &[(TANGGU, 0.85)], "tanggu"),
    ("衣", &[(BAN, 0.5)], "clapper (ban)"),
];

/// 滚奏（嘟）一下隔多少秒：按每秒 16 下（常规的滚奏速度，不是量的）。
const ROLL_SECONDS: f64 = 1.0 / 16.0;

/// 叫得出名字的锣鼓点：(名字, 拼音名, 谱, 说明)。谱里的 `*N` 是反复的那一截（`@名字*4` 给的遍数，不给是 2）。
/// 名字前面的"大锣"可以不写（`@四击头` 就是大锣四击头）。照刘越讲座画面上的谱；开头鼓师的"一指"写成 `大`。
pub const PATTERNS: &[(&str, &str, &str, &str)] = &[
    ("大锣导板", "daoban", "0 答台 仓--嘟^ 切台 仓 仓 台答 0", "before a 导板 line"),
    ("小锣导板", "xiaoluo_daoban", "0 0答答 台 台 台大 另台 乙另^ 台", "before a 导板 line, light"),
    ("大锣帽子头", "maozitou", "大台 仓 切 仓 切答 另^ 仓 仓 0", "opens an aria (二黄回龙, 原板)"),
    ("小锣帽子头", "xiaoluo_maozitou", "大 台 台 台 台答 台答 台^ 台 0", "opens an aria, light"),
    ("慢长锤", "manchangchui", "大台 (仓 七 台 七)*N 仓 七 台七 台 仓 另切 乙台 仓 答扑 台 仓", "slow walking; opens 慢板 and 原板 (it ends with 夺头)"),
    ("快长锤", "kuaichangchui", "大台 (仓七 台七)*N 仓答 衣 空 切 仓 另切 衣台 仓 0", "walking, faster; opens 摇板 (it ends with 凤点头)"),
    ("大锣夺头", "duotou", "龙冬 答答 答台 仓 另切 乙台 仓 答扑 台 仓", "opens 原板"),
    ("小锣夺头", "xiaoluo_duotou", "龙冬 答答 答另 台 另台 乙另 台 答 台 台 0", "opens 原板, light"),
    ("紧锤", "jinchui", "答答答 仓切 仓切 (仓切 仓切)*N (仓 仓)*N 衣 衣 仓--切 另 仓", "urgent; opens 快板, 摇板, 散板"),
    ("硬三锤", "yingsanchui", "答答 衣 衣 仓--切 仓 仓", "a short opening for 摇板 and 散板"),
    ("大锣凤点头", "fengdiantou", "答答 衣 衣 顷 切 仓 另切 乙台 仓", "opens 摇板, 散板, 流水"),
    ("小锣凤点头", "xiaoluo_fengdiantou", "哆哆 衣 衣 台 台 台 另台 乙另 台", "the same, light"),
    ("双楗凤点头", "shuangjian_fengdiantou", "八答台- 仓--嘟 切 台 仓 另切 乙台 仓^", "the same with a roll"),
    ("闪锤", "shanchui", "龙冬衣 答衣台 (仓-另 切乙台)*N 仓-另 切乙台 仓答另 切乙台 仓 0", "in triplets (also 拗锤); opens 流水 and 快板, anger"),
    ("慢纽丝", "manniusi", "龙冬 八答台- 仓台 切台 仓台 七台乙台 (仓台 七台乙台)*N 仓台 切 仓台 切台 仓 0", "opens 散板 and 摇板"),
    ("快纽丝", "kuainiusi", "龙冬八答台--- 仓台切- (仓切 仓切)*N 仓切 台台 仓", "opens 散板 and 摇板, hurried"),
    ("大锣抽头", "choutou", "答答 答答 衣答 衣台 (仓 另切 七台 乙台)*N 仓 另台 衣答 衣台 仓--切 乙台 仓", "walking; opens 二黄摇板 (also between lines)"),
    ("小锣抽头", "xiaoluo_choutou", "答答 答答 衣答 衣另 (台 另台 乙台 乙另)*N 台 另台 衣答 衣 另台 乙另 台", "walking, light; opens 二黄原板 and 西皮摇板"),
    ("大锣四击头", "sijitou", "0 答台 仓 - 仓 切台 仓 切 仓 0", "four gong strokes: an entrance, a pose (亮相)"),
    ("大锣软四击头", "ruansijitou", "八-答八 仓 仓 另 仓", "the short form"),
    ("小钹四击头", "xiaobo_sijitou", "小钹: 0 答台 才 - 才 答八 才 台 才 0 铙钹:", "the same on the small cymbals"),
    (
        "急急风",
        "jijifeng",
        "八 八嘟 仓切 仓切 (仓切 仓切)*N 仓切 仓 仓 仓 (仓 仓)*N 仓 切^ 仓0",
        "fast running, fighting, urgency; quick tempo, getting faster",
    ),
    ("冲头", "chongtou", "八嘟 仓切 (仓切)*N 仓切 仓切 仓^ 切 仓", "coming and going on stage"),
    ("长尖", "changjian", "答台 仓七 七七 切切 仓切 仓切 (仓切 仓切)*N 仓^ 切 仓", "a long run-up to a pose"),
    ("大锣住头", "zhutou", "0 答台 仓 切 仓 -", "closes a passage"),
    ("小锣住头", "xiaoluo_zhutou", "大 台--答 台 -", "closes a passage, light"),
    ("大锣归位", "guiwei", "答台 仓--嘟 切 台 仓 - 仓", "the character takes their place"),
    ("大锣五击头", "wujitou", "答台 仓 切 仓 切 仓", "an entrance or exit"),
    ("小锣五击头", "xiaoluo_wujitou", "大 台 台 台 另 台", "an entrance or exit, light"),
    ("大锣叫头", "jiaotou", "八答台- 顷 仓 扎扎扎扎 扎 扎 仓 仓 另 仓", "a cry (叫头) before an aria"),
    ("大锣收头", "shoutou", "龙冬 衣答 衣台 仓 另切 乙台 仓", "ends an aria"),
    ("小锣收头", "xiaoluo_shoutou", "哆哆 衣答 衣 台 另台 乙另 台", "ends an aria, light"),
    ("大锣哭头", "kutou", "大 仓 - 仓--嘟 仓 仓 仓切 台 仓 -", "weeping"),
    ("快扫头", "saotou", "台嘟 仓切 仓切 仓 仓仓 顷仓", "cuts an aria short"),
    ("大锣圆场", "yuanchang", "嘟 八答台- 仓切 仓切 仓切 另切 仓另 切 仓 切 (仓 切)*N 仓 切^ 仓 0", "walking round the stage"),
    ("硬脆头", "cuitou", "冬冬 八台 (仓 仓)*N 仓 仓 仓^ 切 仓", "anger, a sudden turn"),
    ("乱锤", "luanchui", "八台 (仓仓仓仓 仓仓仓)*N 仓仓仓切^ 仓", "confusion, panic"),
    ("撕边一击", "sibian", "嘟 - 仓 0", "a roll and one gong stroke: a sudden thought, a shock"),
    ("大锣两击", "liangji", "八答台- 顷 - 仓 0", "two strokes"),
    ("大锣三击", "sanji", "答八台- 仓 仓 仓", "three strokes"),
    ("马腿儿", "matuir", "0嘟鲁 龙冬 乙八 乙嘟 (仓0 另切 乙台)*N 仓0 另切 乙台 仓0", "riding, fighting on the move"),
    ("阴锣", "yinluo", "八答台- (仓切)*N (仓台)*N 仓七 台 仓", "soft gongs: night, stealth"),
];

/// clip 的 `luogu`：一个字符串，或带选项的对象。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Luogu {
    Text(String),
    Full {
        text: String,
        /// 一个词占几拍，默认 1。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<f64>,
        /// 力度的倍数，默认 1。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        velocity: Option<f32>,
        /// 打完了从头再来，直到 clip 结束。默认只打一遍。
        #[serde(default, rename = "loop", skip_serializing_if = "std::ops::Not::not")]
        repeat: bool,
    },
}

fn is_rest(c: char) -> bool {
    matches!(c, '-' | '—' | '－' | '0' | '乙' | '个' | '·' | '.' | '鲁' | '罗')
}

fn hits(c: char) -> Option<&'static [(u8, f32)]> {
    SYLLABLES.iter().find(|(names, _, _)| names.contains(c)).map(|(_, h, _)| *h)
}

/// `*4` 这样的遍数（没有就是 `default`）。
fn times(rest: &str, default: usize) -> Result<usize, String> {
    match rest.strip_prefix(['*', '×', 'x']) {
        None if rest.is_empty() => Ok(default),
        Some(n) => n.parse::<usize>().ok().filter(|n| (1..=256).contains(n)).ok_or_else(|| format!("'{rest}': the count after * is 1 - 256")),
        None => Err(format!("'{rest}': write a count as *4")),
    }
}

/// 把括号、遍数、名字都展开成一串词。
fn words(text: &str) -> Result<Vec<String>, String> {
    let spaced: String = text
        .chars()
        .flat_map(|c| {
            if c == '(' || c == '（' {
                vec![' ', '(', ' ']
            } else if c == ')' || c == '）' {
                vec![' ', ')']
            } else {
                vec![c]
            }
        })
        .collect();
    let raw: Vec<&str> =
        spaced.split(|c: char| c.is_whitespace() || c == '\u{3000}').filter(|w| !w.is_empty() && !w.chars().all(|c| "|｜‖:".contains(c))).collect();
    fn seq(raw: &[&str], i: &mut usize, depth: usize) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        while *i < raw.len() {
            let w = raw[*i];
            *i += 1;
            if w == "(" {
                let inner = seq(raw, i, depth + 1)?;
                // 右括号上带着遍数：`)*4`
                let n = times(raw[*i - 1].trim_start_matches(')'), 1)?;
                (0..n).for_each(|_| out.extend(inner.iter().cloned()));
            } else if w.starts_with(')') {
                if depth == 0 {
                    return Err("a ) without its (".into());
                }
                return Ok(out);
            } else if let Some(name) = w.strip_prefix('@') {
                let (name, rest) = name.find(['*', '×']).map_or((name, ""), |k| name.split_at(k));
                let p = PATTERNS.iter().find(|p| p.0 == name || p.0.strip_prefix("大锣") == Some(name) || p.1.eq_ignore_ascii_case(name)).ok_or_else(|| {
                    format!("@{name}: no such pattern. There are: {}", PATTERNS.iter().map(|p| format!("{} ({})", p.0, p.1)).collect::<Vec<_>>().join(", "))
                })?;
                let n = times(rest, 2)?;
                out.extend(words(&p.2.replace("*N", &format!("*{n}")))?);
            } else {
                out.push(w.to_string());
            }
        }
        if depth > 0 {
            return Err("a ( that is never closed".into());
        }
        Ok(out)
    }
    seq(&raw, &mut 0, 0)
}

impl Luogu {
    fn parts(&self) -> (&str, f64, f32, bool) {
        match self {
            Luogu::Text(t) => (t, 1.0, 1.0, false),
            Luogu::Full { text, unit, velocity, repeat } => (text, unit.unwrap_or(1.0), velocity.unwrap_or(1.0), *repeat),
        }
    }

    /// 一遍多少拍。
    pub fn beats(&self) -> Result<f64, String> {
        let (text, unit, _, _) = self.parts();
        Ok(words(text)?.iter().filter(|w| !w.ends_with([':', '：'])).count() as f64 * unit)
    }

    /// 展开成音符（相对 clip 起点）。`seconds_per_beat` 用来排滚奏的密度。
    pub fn expand(&self, length: f64, seconds_per_beat: f64) -> Result<Vec<Note>, String> {
        let (text, unit, scale, repeat) = self.parts();
        if !(unit > 0.0 && unit <= 8.0) {
            return Err(format!("luogu.unit = {unit} must be in (0, 8] beats"));
        }
        if !(scale > 0.0 && scale <= 2.0) {
            return Err(format!("luogu.velocity = {scale} must be in (0, 2]"));
        }
        let words = words(text)?;
        if words.is_empty() {
            return Err("luogu is empty (e.g. \"大 台 | 仓 才 | 仓 才台 | 仓 -\")".into());
        }
        // 每个字：(起点拍, 占几拍, 字, 用小钹, 这一拍延长到词尾的拍数——只有词里带 ^ 的第一个字有)
        let mut slots: Vec<(f64, f64, char, bool, Option<f64>)> = Vec::new();
        let (mut small, mut wi) = (false, 0usize);
        for w in &words {
            if matches!(w.as_str(), "小钹:" | "小钹：" | "铙钹:" | "铙钹：") {
                small = w.starts_with('小');
                continue;
            }
            let hold = w.contains('^');
            let chars: Vec<char> = w.chars().filter(|c| *c != '^').collect();
            let each = unit / chars.len().max(1) as f64;
            let mut held = !hold;
            for (ci, &c) in chars.iter().enumerate() {
                if !is_rest(c) && c != '嘟' && hits(c).is_none() {
                    let all: String = SYLLABLES.iter().map(|s| s.0).collect::<Vec<_>>().join(" ");
                    return Err(format!("luogu: '{c}' in '{w}' is not a syllable. Syllables: {all} 嘟 (roll); rests: - 0 乙"));
                }
                let fermata = (!held && !is_rest(c)).then_some(unit - ci as f64 * each);
                held |= fermata.is_some();
                slots.push((wi as f64 * unit + ci as f64 * each, each, c, small, fermata));
            }
            wi += 1;
        }
        if slots.is_empty() {
            return Err("luogu has no strokes".into());
        }
        let once = wi as f64 * unit;
        let mut notes = Vec::new();
        let mut put = |pitch: u8, start: f64, velocity: f32, hold: Option<f64>| {
            if start < length - 1e-9 {
                let mut n = Note::new(pitch, Beats(start), Beats(hold.unwrap_or(0.25)));
                n.velocity = (velocity * scale).clamp(0.02, 1.0);
                if hold.is_some() {
                    n.fermata = crate::FERMATA;
                }
                notes.push(n);
            }
        };
        let rounds = if repeat { (length / once - 1e-9).ceil().max(1.0) as usize } else { 1 };
        for r in 0..rounds {
            let base = r as f64 * once;
            for (i, &(start, len, c, small, hold)) in slots.iter().enumerate() {
                if c == '嘟' {
                    // 滚奏：一直滚到下一个打的字（后面的空也算进去），由轻到重
                    let end = slots[i + 1..].iter().find(|s| !is_rest(s.2)).map_or(start + len.max(once - start), |s| s.0);
                    let gap = (ROLL_SECONDS / seconds_per_beat.max(1e-6)).max(1e-3);
                    let n = ((end - start) / gap).floor().max(1.0) as usize;
                    for k in 0..n {
                        put(BANGU, base + start + k as f64 * gap, 0.35 + 0.4 * k as f32 / n as f32, None);
                    }
                } else if small && "切才七".contains(c) {
                    put(XIAOBO, base + start, 0.8, hold);
                } else if let Some(h) = hits(c) {
                    // 延长记号只挂在这一下的第一件上（速度表按音符收延长，一个就够）
                    h.iter().enumerate().for_each(|(k, &(pitch, v))| put(pitch, base + start, v, hold.filter(|_| k == 0)));
                }
            }
        }
        Ok(notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_share_a_beat_and_rests_are_silent() {
        let l = Luogu::Text("0 答台 | 仓 - | 仓 切台 | 仓 切 | 仓 0".into());
        let n = l.expand(10.0, 0.5).unwrap();
        let at = |p: u8| n.iter().filter(|x| x.pitch == p).map(|x| x.start.0).collect::<Vec<_>>();
        assert_eq!(at(DALUO), vec![2.0, 4.0, 6.0, 8.0]);
        assert_eq!(at(XIAOLUO), vec![1.5, 2.0, 4.0, 5.0, 5.5, 6.0, 7.0, 8.0]);
        assert_eq!(l.beats().unwrap(), 10.0);
    }

    #[test]
    fn names_and_repeats_expand() {
        let a = Luogu::Text("@四击头".into()).expand(16.0, 0.5).unwrap();
        let b = Luogu::Text("0 答台 仓 - 仓 切台 仓 切 仓 0".into()).expand(16.0, 0.5).unwrap();
        assert_eq!(a, b);
        assert_eq!(Luogu::Text("@sijitou".into()).expand(16.0, 0.5).unwrap(), b);
        let c = Luogu::Text("@冲头*3".into()).expand(32.0, 0.5).unwrap();
        assert_eq!(c, Luogu::Text("八嘟 仓切 (仓切)*3 仓切 仓切 仓^ 切 仓".into()).expand(32.0, 0.5).unwrap());
        assert!(Luogu::Text("@没有这个".into()).expand(4.0, 0.5).is_err());
        assert!(Luogu::Text("仓 呀".into()).expand(4.0, 0.5).is_err());
        // 每一个内置的锣鼓点都展开得了
        for p in PATTERNS {
            let l = Luogu::Text(format!("@{}", p.0));
            assert!(!l.expand(l.beats().unwrap(), 0.5).unwrap().is_empty(), "{}", p.0);
        }
    }

    #[test]
    fn a_roll_fills_up_to_the_next_stroke() {
        let n = Luogu::Text("嘟 - 仓".into()).expand(4.0, 0.5).unwrap();
        let roll: Vec<f64> = n.iter().filter(|x| x.pitch == BANGU && x.start.0 < 2.0).map(|x| x.start.0).collect();
        assert_eq!(roll.len(), 16, "{roll:?}");
        assert!(n.iter().any(|x| x.pitch == DALUO && x.start.0 == 2.0));
    }

    #[test]
    fn small_cymbals_and_fermatas() {
        let n = Luogu::Text("小钹: 才 台 铙钹: 切^ 仓".into()).expand(8.0, 0.5).unwrap();
        assert!(n.iter().any(|x| x.pitch == XIAOBO && x.start.0 == 0.0));
        assert!(!n.iter().any(|x| x.pitch == XIAOBO && x.start.0 > 0.0));
        let held: Vec<&Note> = n.iter().filter(|x| x.fermata > 1.0).collect();
        assert_eq!(held.len(), 1);
        assert_eq!((held[0].start.0, held[0].length.0), (2.0, 1.0));
    }
}
