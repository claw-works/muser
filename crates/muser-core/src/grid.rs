//! 步进网格（grid）→ 音符：一行字符一个鼓件（或一个音高），一个字符一步。给鼓、贝斯线这类循环节奏用。
//!
//! ```json
//! "grid": { "step": 0.25, "kick": "x...x...x...x...", "snare": "....x.......x...", "hat": "x.x.x.x.x.x.x.x." }
//! ```
//!
//! - `step`：每个字符多少拍，默认 0.25（十六分音符）。
//! - 其余键是一行：鼓件名（`kick` `snare` `hat` `open_hat` `clap` `rim` `crash` `ride` `tom_low` …，见 [`DRUM_PIECES`]）、
//!   MIDI 音高数字（`"36"`），或音名（`"c2"` `"eb3"` `"f#1"`，C4 = 60）。
//! - 字符：`x` 敲击（力度 0.8）、`X` 重音（1.0）、`o` 轻（0.45，鬼音）、`1`–`9` 力度 0.1–0.9；
//!   `=` 或 `~` 延长上一个音一步（贝斯线的长音）；`.` `-` 休止；空格、`|` 只为好看，忽略。
//! - 每一行按自己的长度在整个 clip 里循环（3 步的行在 16 步里会错开，可以做复合节奏）。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Beats, Note};

/// GM 鼓键的别名（音轨乐器为 `drums.*` 时的鼓件）。
pub const DRUM_PIECES: &[(&str, u8)] = &[
    ("kick", 36),
    ("kick2", 35),
    ("side_stick", 37),
    ("rim", 37),
    ("snare", 38),
    ("clap", 39),
    ("snare2", 40),
    ("floor_tom_low", 41),
    ("closed_hat", 42),
    ("hat", 42),
    ("floor_tom", 43),
    ("pedal_hat", 44),
    ("tom_low", 45),
    ("open_hat", 46),
    ("tom_mid_low", 47),
    ("tom_mid", 48),
    ("crash", 49),
    ("tom_high", 50),
    ("ride", 51),
    ("china", 52),
    ("ride_bell", 53),
    ("tambourine", 54),
    ("splash", 55),
    ("cowbell", 56),
    ("crash2", 57),
    ("ride2", 59),
    ("bongo_high", 60),
    ("bongo_low", 61),
    ("conga_mute", 62),
    ("conga_high", 63),
    ("conga_low", 64),
    ("cabasa", 69),
    ("shaker", 70),
    ("maracas", 70),
    ("guiro_short", 73),
    ("guiro_long", 74),
    ("claves", 75),
    // 京剧锣鼓（音色库里的 `yinse:kit/cloudbeer/jingju-luogu`）的件名。
    ("dagu", 36),
    ("gubian", 37),
    ("tanggu", 38),
    ("ban", 39),
    ("bangu", 40),
    ("daluo", 49),
    ("chaoluo", 51),
    ("xiaoluo", 52),
    ("xiaobo", 55),
    ("zhongbo", 56),
    ("naobo", 57),
    ("naobo_mute", 58),
    ("bangzi", 75),
    ("muyu", 76),
    ("muyu_low", 77),
    ("pengling", 81),
];

/// 鼓件名或 MIDI 数字 → GM 鼓键。
pub fn drum_key(name: &str) -> Option<u8> {
    let n = name.trim().to_ascii_lowercase();
    n.parse::<u8>().ok().filter(|k| *k <= 127).or_else(|| DRUM_PIECES.iter().find(|(a, _)| *a == n).map(|(_, k)| *k))
}

/// 音名（`c4` = 60、`eb3`、`f#1`）→ MIDI 音高。
pub fn note_name(name: &str) -> Option<u8> {
    let n = name.trim().to_ascii_lowercase();
    let mut c = n.chars();
    let base = match c.next()? {
        'c' => 0,
        'd' => 2,
        'e' => 4,
        'f' => 5,
        'g' => 7,
        'a' => 9,
        'b' => 11,
        _ => return None,
    };
    let rest: String = c.collect();
    let (acc, oct) = match rest.chars().next() {
        Some('#') => (1, &rest[1..]),
        Some('b') if rest.len() > 1 => (-1, &rest[1..]),
        _ => (0, rest.as_str()),
    };
    let octave: i32 = oct.parse().ok()?;
    u8::try_from(12 * (octave + 1) + base + acc).ok().filter(|p| *p <= 127)
}

/// 一个网格：步长与各行。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Grid {
    /// 每个字符多少拍（默认 0.25）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    /// 行名 → 字符。
    #[serde(flatten)]
    pub rows: BTreeMap<String, String>,
}

impl Grid {
    /// 在 `length` 拍里展开成音符（相对 clip 起点）。
    pub fn expand(&self, length: f64) -> Result<Vec<Note>, String> {
        let step = self.step.unwrap_or(0.25);
        if !(step > 0.0 && step <= 4.0) {
            return Err(format!("grid.step = {step} must be in (0, 4] beats"));
        }
        if self.rows.is_empty() {
            return Err("grid has no rows (e.g. \"kick\": \"x...x...\")".into());
        }
        let mut notes = Vec::new();
        for (key, row) in &self.rows {
            let pitch = drum_key(key).or_else(|| note_name(key)).ok_or_else(|| {
                format!(
                    "grid.{key}: not a drum name, MIDI number or note name (e.g. c2). Drum names: {}",
                    DRUM_PIECES.iter().map(|(a, _)| *a).collect::<Vec<_>>().join(" ")
                )
            })?;
            // 一格一个字；方括号里的几个字挤在一格里（`[xx]` 一格两下、`[xxx]` 一格三下——踩镲的滚奏）
            let mut cells: Vec<Vec<char>> = Vec::new();
            let mut group: Option<Vec<char>> = None;
            for c in row.chars().filter(|c| !matches!(c, ' ' | '|')) {
                match (c, &mut group) {
                    ('[', None) => group = Some(Vec::new()),
                    (']', Some(g)) => {
                        if g.is_empty() {
                            return Err(format!("grid.{key}: empty [ ]"));
                        }
                        cells.push(std::mem::take(g));
                        group = None;
                    }
                    ('[', Some(_)) | (']', None) => return Err(format!("grid.{key}: [ ] cannot be nested or left open")),
                    ('x' | 'X' | 'o' | '1'..='9' | '.' | '-', Some(g)) => g.push(c),
                    ('=' | '~', Some(_)) => return Err(format!("grid.{key}: '{c}' cannot stand inside [ ] (it extends a whole step)")),
                    ('x' | 'X' | 'o' | '1'..='9' | '=' | '~' | '.' | '-', None) => cells.push(vec![c]),
                    _ => return Err(format!("grid.{key}: unrecognized character '{c}' (x X o 1-9 = ~ . - and [ ] around the hits of one step)")),
                }
            }
            if group.is_some() {
                return Err(format!("grid.{key}: [ ] cannot be nested or left open"));
            }
            if cells.is_empty() {
                continue;
            }
            let steps = (length / step - 1e-9).ceil().max(0.0) as usize;
            let mut last: Option<usize> = None;
            for k in 0..steps {
                let cell = &cells[k % cells.len()];
                let sub = step / cell.len() as f64;
                for (j, &c) in cell.iter().enumerate() {
                    let velocity = match c {
                        'x' => 0.8,
                        'X' => 1.0,
                        'o' => 0.45,
                        '1'..='9' => f32::from(c as u8 - b'0') / 10.0,
                        '=' | '~' => {
                            if let Some(i) = last {
                                let n: &mut Note = &mut notes[i];
                                n.length = Beats(n.length.0 + step);
                            }
                            continue;
                        }
                        _ => {
                            last = None;
                            continue;
                        }
                    };
                    notes.push(Note {
                        pitch,
                        start: Beats(k as f64 * step + j as f64 * sub),
                        length: Beats(sub),
                        velocity,
                        accent: c == 'X',
                        mute: false,
                        tremolo: false,
                        slide: false,
                        slide_out: false,
                        breath: false,
                        damp: false,
                        flutter: false,
                        trill: 0,
                        half_trill: false,
                        grace: Vec::new(),
                        mordent: 0,
                        fermata: 0.0,
                        scoop: 0.0,
                        fall: 0.0,
                        bend: Vec::new(),
                        lyric: None,
                        text: None,
                        technique: None,
                        harmonic: None,
                        vibrato: None,
                        swell: Vec::new(),
                        articulation: None,
                    });
                    last = Some(notes.len() - 1);
                }
            }
        }
        notes.sort_by(|a, b| a.start.0.total_cmp(&b.start.0).then(a.pitch.cmp(&b.pitch)));
        Ok(notes)
    }
}

/// 生成式鼓手：以 loop 库里的一个节奏型为底，按复杂度、力度加变化，每隔几小节打一个过门。
/// 每小节都不完全一样；同一个种子结果相同，换种子换一种打法。由引擎展开（要读 loop 库）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drummer {
    /// 底子：loop 名（`muser loop list`）。
    #[serde(rename = "loop")]
    pub base: String,
    /// 复杂度 0–1：0 照着 loop 打；越高鬼音、加花、切分越多。
    #[serde(default = "half")]
    pub complexity: f64,
    /// 力度 0–1：整体打多重（0.5 适中）。
    #[serde(default = "half")]
    pub intensity: f64,
    /// 过门：缺省自动——clip 最后一小节一定打，中间每个 4 小节乐句末尾随机打（约三分之一），长短不一，
    /// 不会机械地每 4 小节一次（"AI 味"）。写数字 N 则每 N 小节一个（这一组最后一小节末尾），0 不打。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill_every: Option<u32>,
    /// 过门之后的下一小节第一拍加镲（crash）。
    #[serde(default = "yes")]
    pub crash: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

fn half() -> f64 {
    0.5
}
fn yes() -> bool {
    true
}

impl Drummer {
    pub fn validate(&self, at: &str) -> Result<(), String> {
        for (name, v) in [("complexity", self.complexity), ("intensity", self.intensity)] {
            if !(0.0..=1.0).contains(&v) {
                return Err(format!("{at}.{name} = {v} is out of range [0, 1]"));
            }
        }
        if let Some(n) = self.fill_every.filter(|&n| n > 64) {
            return Err(format!("{at}.fill_every = {n} is out of range [0, 64]"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(rows: &[(&str, &str)]) -> Grid {
        Grid { step: None, rows: rows.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
    }

    /// 方括号：一格里挤几下（踩镲的滚奏、三连音），力度照字。
    #[test]
    fn brackets_put_several_hits_in_one_step() {
        let n = grid(&[("hat", "x.[xx]x[369].")]).expand(1.5).unwrap();
        let at: Vec<(f64, f32)> = n.iter().map(|n| ((n.start.0 * 1000.0).round() / 1000.0, n.velocity)).collect();
        assert_eq!(at, [(0.0, 0.8), (0.5, 0.8), (0.625, 0.8), (0.75, 0.8), (1.0, 0.3), (1.083, 0.6), (1.167, 0.9)]);
        assert!((n[2].length.0 - 0.125).abs() < 1e-9 && (n[4].length.0 - 0.25 / 3.0).abs() < 1e-9);
        for bad in ["x[x", "x]x", "[[x]]", "[]", "[x=]"] {
            assert!(grid(&[("hat", bad)]).expand(4.0).is_err(), "{bad}");
        }
    }

    #[test]
    fn four_on_the_floor_tiles_the_clip() {
        let n = grid(&[("kick", "x..."), ("hat", "..x.")]).expand(4.0).unwrap();
        let kicks: Vec<f64> = n.iter().filter(|n| n.pitch == 36).map(|n| n.start.0).collect();
        assert_eq!(kicks, [0.0, 1.0, 2.0, 3.0]);
        assert_eq!(n.iter().filter(|n| n.pitch == 42).count(), 4);
    }

    #[test]
    fn velocities_accents_and_sustain() {
        let n = grid(&[("c2", "X=o.5~~")]).expand(1.75).unwrap();
        assert_eq!(n.len(), 3);
        assert_eq!((n[0].pitch, n[0].velocity, n[0].accent, n[0].length.0), (36, 1.0, true, 0.5));
        assert_eq!(n[1].velocity, 0.45);
        assert_eq!((n[2].velocity, n[2].length.0), (0.5, 0.75));
    }

    #[test]
    fn names_and_errors() {
        assert_eq!(note_name("c4"), Some(60));
        assert_eq!(note_name("eb3"), Some(51));
        assert_eq!(note_name("f#1"), Some(30));
        assert_eq!(note_name("b"), None);
        assert_eq!(drum_key("Open_Hat"), Some(46));
        assert_eq!(drum_key("40"), Some(40));
        assert!(grid(&[("kik", "x")]).expand(1.0).unwrap_err().contains("grid.kik"));
        assert!(grid(&[("kick", "x?")]).expand(1.0).unwrap_err().contains("'?'"));
        // 空格与小节线只为好看。
        assert_eq!(grid(&[("kick", "x... | x...")]).expand(2.0).unwrap().len(), 2);
    }

    #[test]
    fn json_shape() {
        let g: Grid = serde_json::from_str(r#"{ "step": 0.5, "kick": "x.x." }"#).unwrap();
        assert_eq!((g.step, g.rows["kick"].as_str()), (Some(0.5), "x.x."));
    }
}
