//! 琶音器：按着的几个键，照一个顺序一个一个地弹出来，跟着速度走。也是"音序"音色的那个东西——
//! `steps` 给每一步一个力度（0 是空一步），`transpose` 给每一步移几个半音，按一个键就是一条走着的句子。
//! `pick` 给每一步指定弹按着的第几个音（分解和弦：1-3-2-3 这样的型）、`hold` 让一步的音拖到后面几步，合起来就是伴奏的节奏型；
//! 常用的型有名字（[`PATTERNS`]），可以直接载进来。
//!
//! 两个地方用它：音色自己的（波表合成器文件里的 `arp`，离线渲染也算）、现场演奏的（`keys`，哪件乐器都行，不属于乐器）。

use serde::{Deserialize, Serialize};

pub const MODES: &[&str] = &["up", "down", "updown", "random", "played", "chord"];

/// 一条句子最多几步（0.10.0 是 64：更长的写在音色文件里的话，那份文件要标 `"version": 2`）。
pub const MAX_STEPS: usize = 256;

/// 琶音器的设置。
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ArpSetup {
    pub on: bool,
    /// 顺序：`up` 从低到高、`down` 从高到低、`updown` 上去再下来、`random` 乱着来、`played` 照按下的先后、`chord` 每一步几个音一起。
    pub mode: String,
    /// 一步几拍（0.25 = 十六分音符，0.5 = 八分，0.333 = 八分三连音）。
    pub rate: f64,
    /// 每个音响这一步的几成（1 = 连着，0.5 = 断开一半）。
    pub gate: f64,
    /// 走几个八度（1 = 只有按的那些音）。
    pub octaves: u8,
    /// 摇摆：双数的那一步晚多少（占一步的几成，0 … 0.5）。
    pub swing: f64,
    /// 松手以后接着走，按新的才换（现场演奏用）。
    pub latch: bool,
    /// 每一步的力度（乘在按键的力度上；0 = 这一步空着）。空的 = 每一步都是 1。走完了从头再来。
    pub steps: Vec<f64>,
    /// 每一步移几个半音（和 `steps` 一样长地循环；空的 = 不移）。
    pub transpose: Vec<i32>,
    /// 每一步弹按着的哪个音（分解和弦的型）：0 = 照 `mode` 的顺序走（不写就是这样）；1 = 最低的那个、2 = 往上第二个……
    /// 超过按着的个数就往上一个八度接着数（按三个音的时候 4 是高八度的最低音）；-1 = 按着的全部一起；-2 = 除了最低的那个都一起（"嘭嚓嚓"的"嚓"）。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pick: Vec<i32>,
    /// 每一步的音拖几步（1 = 就这一步，响多长照 `gate`；2 = 再多响一整步……）。空的 = 都是 1。拖着的那几步一般写成空步（`steps` 里的 0）。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hold: Vec<f64>,
    /// 每满这么多拍，句子从头来（一小节几拍：4/4 是 4，3/4 是 3，6/8 是 3）。0 = 不管小节，句子走完才从头。
    /// 句子比一小节长的时候会被切掉后面的；用在句子的长短和歌的拍子对不上的时候，保证每小节的头一拍都是句子的头。
    #[serde(skip_serializing_if = "is_zero")]
    pub bar: f64,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

impl Default for ArpSetup {
    fn default() -> Self {
        Self {
            on: true,
            mode: "up".into(),
            rate: 0.25,
            gate: 0.8,
            octaves: 1,
            swing: 0.0,
            latch: false,
            steps: Vec::new(),
            transpose: Vec::new(),
            pick: Vec::new(),
            hold: Vec::new(),
            bar: 0.0,
        }
    }
}

/// 常用的伴奏型：（名字, 中文名, 说的是什么, 设置）。设置里写的是这个型自己的东西（步子、顺序、一步多长）；开没开、松手走不走不归它管。
/// 都是通行的叫法和走法：阿尔贝蒂低音是"低、高、中、高"，圆舞曲是"嘭嚓嚓"，tresillo 是 3+3+2，son clave（3-2）是两小节里的"1、2 后半、4 | 2、3"。
pub const PATTERNS: &[(&str, &str, &str, &str)] = &[
    (
        "alberti",
        "阿尔贝蒂低音",
        "Alberti bass: lowest, highest, middle, highest - the left hand of classical piano sonatas",
        r#"{ "rate": 0.25, "gate": 0.9, "pick": [1, 3, 2, 3] }"#,
    ),
    (
        "broken-up",
        "分解和弦 · 上行",
        "Broken chord going up: the chord's notes from the bottom, then the lowest an octave higher",
        r#"{ "rate": 0.5, "gate": 0.95, "pick": [1, 2, 3, 4] }"#,
    ),
    (
        "broken-updown",
        "分解和弦 · 上去再下来",
        "Broken chord up and back down, six steps (fits 3/4 and 6/8)",
        r#"{ "rate": 0.5, "gate": 0.95, "pick": [1, 2, 3, 4, 3, 2] }"#,
    ),
    (
        "ballad",
        "抒情分解",
        "Ballad arpeggio in eighths: up through an octave and a third and rocking at the top - pop and piano ballads",
        r#"{ "rate": 0.5, "gate": 1.0, "pick": [1, 3, 4, 5, 4, 3, 4, 5], "steps": [1, 0.6, 0.7, 0.8, 0.7, 0.6, 0.7, 0.6] }"#,
    ),
    // 吉他的指弹分解：弦号 5 3 2 3 1 3 2 3（拇指、食指、中指、食指、无名指、食指、中指、食指）。按四个音——低音和上面三个——的时候，
    // 在 Am 上出来的是 6 6 1 6 3 6 1 6（低音 la、la、do、la、mi、la、do、la）
    ("guitar-pick", "吉他分解 53231323", "Guitar fingerpicking, strings 5 3 2 3 1 3 2 3 (thumb, index, middle, index, ring, index, middle, index): hold the bass note and three notes above it - the first arpeggio a guitarist learns", r#"{ "rate": 0.5, "gate": 1.0, "pick": [1, 2, 3, 2, 4, 2, 3, 2], "steps": [1, 0.6, 0.7, 0.6, 0.85, 0.6, 0.7, 0.6] }"#),
    ("guitar-pick-held", "吉他分解 5321-323", "Guitar fingerpicking, strings 5 3 2 1 - 3 2 3: straight up to the top note, which rings for a beat, then 3 2 3. Hold the bass note and three notes above it", r#"{ "rate": 0.5, "gate": 1.0, "pick": [1, 2, 3, 4, 4, 2, 3, 2], "steps": [1, 0.6, 0.7, 0.85, 0, 0.6, 0.7, 0.6], "hold": [1, 1, 1, 2, 1, 1, 1, 1] }"#),
    (
        "sweep",
        "一口气扫上去",
        "A sweep: eight notes straight up through the chord and beyond (a triad reaches two octaves and a fifth), like a harp",
        r#"{ "rate": 0.25, "gate": 1.0, "pick": [1, 2, 3, 4, 5, 6, 7, 8], "steps": [1, 0.6, 0.65, 0.7, 0.75, 0.8, 0.85, 0.9] }"#,
    ),
    (
        "waltz",
        "圆舞曲（嘭嚓嚓）",
        "Waltz: the bass note on one, the rest of the chord on two and three",
        r#"{ "rate": 1.0, "gate": 0.7, "pick": [1, -2, -2], "steps": [1, 0.6, 0.6] }"#,
    ),
    (
        "oom-pah",
        "嘭嚓（进行曲、波尔卡）",
        "Oom-pah: bass, chord, the bass a fourth lower, chord - marches, polkas, stride",
        r#"{ "rate": 0.5, "gate": 0.6, "pick": [1, -2, 1, -2], "transpose": [0, 0, -5, 0], "steps": [1, 0.6, 0.85, 0.6] }"#,
    ),
    (
        "chords-8",
        "八分柱式和弦",
        "The whole chord on every eighth, accents on the beats - pop-rock piano, driving ballads",
        r#"{ "rate": 0.5, "gate": 0.7, "pick": [-1], "steps": [1, 0.5, 0.65, 0.5, 0.9, 0.5, 0.65, 0.5] }"#,
    ),
    (
        "offbeat",
        "反拍和弦",
        "The chord on the off-beats only - reggae and ska skank",
        r#"{ "rate": 0.5, "gate": 0.45, "pick": [-1], "steps": [0, 1, 0, 0.9] }"#,
    ),
    (
        "strum-16",
        "十六分扫弦",
        "A sixteenth-note strum with gaps (down, -, down, up, -, up, down, up): the acoustic guitar of a pop song, on any instrument",
        r#"{ "rate": 0.25, "gate": 0.8, "pick": [-1], "steps": [1, 0, 0.7, 0.5, 0, 0.5, 0.75, 0.5] }"#,
    ),
    (
        "tresillo",
        "Tresillo（3+3+2）",
        "Tresillo: the chord on 3 + 3 + 2 eighths - habanera, reggaeton, a great deal of pop",
        r#"{ "rate": 0.5, "gate": 0.9, "pick": [-1], "steps": [1, 0, 0, 0.85, 0, 0, 0.9, 0], "hold": [2.5, 1, 1, 2.5, 1, 1, 1.6, 1] }"#,
    ),
    (
        "son-clave",
        "Son clave（3-2）",
        "Son clave 3-2 over two bars of eighths: the chord on 1, the and of 2, 4 | 2, 3",
        r#"{ "rate": 0.5, "gate": 0.6, "pick": [-1], "steps": [1, 0, 0, 0.9, 0, 0, 0.9, 0, 0, 0, 0.9, 0, 0.9, 0, 0, 0] }"#,
    ),
    (
        "gallop",
        "奔马",
        "Gallop on the lowest note: long-short-short in sixteenths - metal riffs, film chases",
        r#"{ "rate": 0.25, "gate": 0.7, "pick": [1], "steps": [1, 0, 0.7, 0.8] }"#,
    ),
    (
        "octave-bass",
        "八度贝斯",
        "The lowest note and its octave in eighths - disco, synth-pop",
        r#"{ "rate": 0.5, "gate": 0.7, "pick": [1], "transpose": [0, 12], "steps": [1, 0.8] }"#,
    ),
    (
        "fifth-octave",
        "五度八度",
        "Root, fifth, octave, fifth on the lowest note in eighths: a moving bass under any chord",
        r#"{ "rate": 0.5, "gate": 0.9, "pick": [1], "transpose": [0, 7, 12, 7], "steps": [1, 0.7, 0.85, 0.7] }"#,
    ),
];

/// 一个有名字的伴奏型的设置（开着；别的照默认）：内置的，或者自己存的（[`user_patterns`]）。
pub fn pattern(name: &str) -> Option<ArpSetup> {
    match PATTERNS.iter().find(|p| p.0 == name) {
        Some(p) => serde_json::from_str::<ArpSetup>(p.3).ok(),
        None => user_patterns().into_iter().find(|p| p.0 == name).map(|p| p.1),
    }
}

/// 自己存的伴奏型记在这个文件里：`$MUSER_HOME/arp-patterns.json`，`{ "<名字>": { 琶音器的设置 }, … }`。
fn user_file() -> std::path::PathBuf {
    crate::profile::muser_home().join("arp-patterns.json")
}

/// 自己存的伴奏型（名字, 设置），照名字排。读不出来的那几个跳过。
pub fn user_patterns() -> Vec<(String, ArpSetup)> {
    let doc: serde_json::Value = std::fs::read_to_string(user_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut out: Vec<(String, ArpSetup)> = doc
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| serde_json::from_value::<ArpSetup>(v.clone()).ok().filter(|a| a.check().is_ok()).map(|a| (k.clone(), a)))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// 存一个自己的伴奏型（同名的换掉）；`setup` 是 None 就删掉它。名字不能和内置的重。
pub fn save_user_pattern(name: &str, setup: Option<&ArpSetup>) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 40 {
        return Err("a pattern needs a name (up to 40 characters)".into());
    }
    if PATTERNS.iter().any(|p| p.0 == name || p.1 == name) {
        return Err(format!("'{name}' is a built-in pattern: choose another name"));
    }
    let file = user_file();
    let mut doc: serde_json::Value = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    if !doc.is_object() {
        doc = serde_json::json!({});
    }
    match setup {
        Some(a) => {
            a.check()?;
            // 型自己的东西才存：开关、保持不归它
            let mut v = serde_json::to_value(ArpSetup { on: true, latch: false, ..a.clone() }).map_err(|e| e.to_string())?;
            if let Some(o) = v.as_object_mut() {
                o.remove("on");
                o.remove("latch");
            }
            doc[name] = v;
        }
        None => {
            doc.as_object_mut().map(|o| o.remove(name));
        }
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&file, serde_json::to_string_pretty(&doc).unwrap_or_default()).map_err(|e| format!("{}: {e}", file.display()))
}

impl ArpSetup {
    pub fn check(&self) -> Result<(), String> {
        if !MODES.contains(&self.mode.as_str()) {
            return Err(format!("arp.mode '{}': one of {}", self.mode, MODES.join(", ")));
        }
        if !(0.02..=16.0).contains(&self.rate) || !(0.05..=1.0).contains(&self.gate) || !(1..=4).contains(&self.octaves) || !(0.0..=0.5).contains(&self.swing) {
            return Err("arp: rate 0.02 … 16 beats a step, gate 0.05 … 1, octaves 1 … 4, swing 0 … 0.5".into());
        }
        if self.steps.len() > MAX_STEPS
            || self.transpose.len() > MAX_STEPS
            || self.steps.iter().any(|v| !(0.0..=2.0).contains(v))
            || self.transpose.iter().any(|t| t.abs() > 48)
        {
            return Err("arp: up to 256 steps; a step's velocity 0 … 2 (0 = a rest), its transpose within four octaves".into());
        }
        if self.bar != 0.0 && !(0.5..=32.0).contains(&self.bar) {
            return Err("arp: bar is how many beats a bar has (0.5 … 32; 0 = the phrase is not cut at bar lines)".into());
        }
        if self.pick.len() > MAX_STEPS
            || self.hold.len() > MAX_STEPS
            || self.pick.iter().any(|p| !(-2..=16).contains(p))
            || self.hold.iter().any(|h| !(0.1..=32.0).contains(h))
        {
            return Err(
                "arp: pick is which held note a step plays (1 = the lowest … 16, 0 = by `mode`, -1 = all of them, -2 = all but the lowest); hold is how many steps a step's note lasts (0.1 … 32)"
                    .into(),
            );
        }
        Ok(())
    }
}

/// 琶音器出来的一件事。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    On(u8, f32),
    Off(u8),
}

/// 走着的琶音器：收按下 / 松开，[`Arp::advance`] 往前走一段，吐出该弹、该放的音。
pub struct Arp {
    pub setup: ArpSetup,
    /// 按着的键：（键, 力度, 松手了没有——latch 的时候留着）。照按下的先后。
    held: Vec<(u8, f32, bool)>,
    /// 正响着的：（键, 还有多少个样本放掉）。
    sounding: Vec<(u8, f64)>,
    /// 离下一步还有多少个样本；走到第几步了（数顺序用、数 steps 用）。
    wait: f64,
    index: usize,
    step: usize,
    /// 从句子的头走了几拍了（`bar` 用）。
    since: f64,
    rng: u32,
}

impl Arp {
    pub fn new(setup: ArpSetup) -> Self {
        Self { setup, held: Vec::new(), sounding: Vec::new(), wait: 0.0, index: 0, step: 0, since: 0.0, rng: 0x2545_F491 }
    }

    pub fn note_on(&mut self, key: u8, velocity: f32) {
        // latch：手都松开以后按新的 = 换一组
        if self.setup.latch && !self.held.is_empty() && self.held.iter().all(|h| h.2) {
            self.held.clear();
        }
        if self.held.is_empty() {
            // 头一个键：从头起，马上弹
            (self.wait, self.index, self.step, self.since) = (0.0, 0, 0, 0.0);
        }
        self.held.retain(|h| h.0 != key);
        self.held.push((key, velocity, false));
    }

    pub fn note_off(&mut self, key: u8) {
        if self.setup.latch {
            self.held.iter_mut().filter(|h| h.0 == key).for_each(|h| h.2 = true);
        } else {
            self.held.retain(|h| h.0 != key);
        }
    }

    /// 全部放掉（停了、换设置了）：把还响着的音的"放"吐出来。
    pub fn stop(&mut self, emit: &mut dyn FnMut(Event)) {
        self.held.clear();
        for (k, _) in self.sounding.drain(..) {
            emit(Event::Off(k));
        }
    }

    /// 现在这一圈要弹的音（照顺序排好、铺到几个八度上）。
    fn notes(&self) -> Vec<(u8, f32)> {
        let mut base: Vec<(u8, f32)> = self.held.iter().map(|h| (h.0, h.1)).collect();
        if self.setup.mode != "played" {
            base.sort_by_key(|n| n.0);
        }
        let mut all: Vec<(u8, f32)> = (0..i32::from(self.setup.octaves))
            .flat_map(|o| base.iter().filter_map(move |(k, v)| u8::try_from(i32::from(*k) + 12 * o).ok().filter(|k| *k <= 127).map(|k| (k, *v))))
            .collect();
        match self.setup.mode.as_str() {
            "down" => all.reverse(),
            "updown" if all.len() > 2 => {
                let back: Vec<(u8, f32)> = all[1..all.len() - 1].iter().rev().copied().collect();
                all.extend(back);
            }
            _ => {}
        }
        all
    }

    /// 往前走 `frames` 个样本（`sr` 采样率、`bpm` 速度）。这一段里该发生的事都吐出来（先放后弹）。
    pub fn advance(&mut self, frames: usize, sr: f64, bpm: f64, emit: &mut dyn FnMut(Event)) {
        let n = frames as f64;
        // 到时候的先放
        let mut i = 0;
        while i < self.sounding.len() {
            self.sounding[i].1 -= n;
            if self.sounding[i].1 <= 0.0 {
                emit(Event::Off(self.sounding.remove(i).0));
            } else {
                i += 1;
            }
        }
        if self.held.is_empty() {
            self.wait = 0.0;
            return;
        }
        self.wait -= n;
        let len = (self.setup.rate * 60.0 / bpm.max(20.0) * sr).max(32.0);
        while self.wait <= 0.0 {
            let notes = self.notes();
            if notes.is_empty() {
                break;
            }
            // 满一小节了：句子从头来
            if self.setup.bar > 0.0 && self.since + 1e-6 >= self.setup.bar {
                (self.index, self.step, self.since) = (0, 0, 0.0);
            }
            let pattern = self.setup.steps.len().max(self.setup.transpose.len()).max(self.setup.pick.len()).max(self.setup.hold.len()).max(1);
            let at = self.step % pattern;
            let level = if self.setup.steps.is_empty() { 1.0 } else { self.setup.steps[at % self.setup.steps.len()] };
            let shift = if self.setup.transpose.is_empty() { 0 } else { self.setup.transpose[at % self.setup.transpose.len()] };
            let pick = if self.setup.pick.is_empty() { 0 } else { self.setup.pick[at % self.setup.pick.len()] };
            let hold = if self.setup.hold.is_empty() { 1.0 } else { self.setup.hold[at % self.setup.hold.len()] };
            // 这一步多长：摇摆让单数步（0 起数）长一点、双数步短一点
            let this =
                if self.setup.swing > 0.0 { len * if self.step.is_multiple_of(2) { 1.0 + self.setup.swing } else { 1.0 - self.setup.swing } } else { len };
            if level > 0.0 {
                // 这一步指定了弹哪个音：从按着的（由低到高）里取，不管顺序和八度
                let mut low: Vec<(u8, f32)> = self.held.iter().map(|h| (h.0, h.1)).collect();
                low.sort_by_key(|n| n.0);
                let chosen: Vec<(u8, f32)> = match self.setup.mode.as_str() {
                    _ if pick == -1 => low,
                    _ if pick == -2 => {
                        if low.len() > 1 {
                            low[1..].to_vec()
                        } else {
                            low
                        }
                    }
                    _ if pick > 0 => {
                        let i = (pick - 1) as usize;
                        let (k, v) = low[i % low.len()];
                        u8::try_from(i32::from(k) + 12 * (i / low.len()) as i32).ok().filter(|k| *k <= 127).map(|k| vec![(k, v)]).unwrap_or_default()
                    }
                    "chord" => notes.clone(),
                    "random" => {
                        self.rng ^= self.rng << 13;
                        self.rng ^= self.rng >> 17;
                        self.rng ^= self.rng << 5;
                        vec![notes[self.rng as usize % notes.len()]]
                    }
                    _ => vec![notes[self.index % notes.len()]],
                };
                for (k, v) in chosen {
                    let Some(key) = u8::try_from(i32::from(k) + shift).ok().filter(|k| *k <= 127) else { continue };
                    // 同一个键还响着：先放
                    if let Some(p) = self.sounding.iter().position(|s| s.0 == key) {
                        self.sounding.remove(p);
                        emit(Event::Off(key));
                    }
                    emit(Event::On(key, (v * level as f32).clamp(0.02, 1.0)));
                    // 拖几步：多出来的是整步，这一步自己的照 gate
                    self.sounding.push((key, (len * (hold - 1.0).max(0.0) + this * self.setup.gate * hold.min(1.0)).max(16.0) + self.wait));
                }
                if pick == 0 {
                    self.index += 1;
                }
            }
            self.step += 1;
            self.since += self.setup.rate;
            self.wait += this;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 走 `beats` 拍（120 拍一分钟、48 kHz，一块 64 个样本），记下弹了哪些键、在第几个十六分音符上。
    fn run(arp: &mut Arp, beats: f64) -> Vec<(u8, usize)> {
        let (mut out, mut at) = (Vec::new(), 0usize);
        while (at as f64) < beats * 24_000.0 {
            arp.advance(64, 48_000.0, 120.0, &mut |e| {
                if let Event::On(k, _) = e {
                    out.push((k, ((at as f64) / 6000.0).round() as usize));
                }
            });
            at += 64;
        }
        out
    }

    #[test]
    fn plays_the_held_notes_in_order_and_in_time() {
        let mut a = Arp::new(ArpSetup::default());
        for k in [64, 60, 67] {
            a.note_on(k, 0.8);
        }
        // 从低到高、十六分音符一步
        assert_eq!(run(&mut a, 1.5)[..6], [(60, 0), (64, 1), (67, 2), (60, 3), (64, 4), (67, 5)]);
        // 松手就停；再按从头起
        for k in [60, 64, 67] {
            a.note_off(k);
        }
        assert!(run(&mut a, 1.0).is_empty());
        let keys = |mode: &str, octaves: u8| -> Vec<u8> {
            let mut a = Arp::new(ArpSetup { mode: mode.into(), octaves, ..Default::default() });
            for k in [64, 60, 67] {
                a.note_on(k, 0.8);
            }
            run(&mut a, 2.0).iter().map(|n| n.0).collect()
        };
        assert_eq!(keys("down", 1)[..4], [67, 64, 60, 67]);
        assert_eq!(keys("updown", 1)[..6], [60, 64, 67, 64, 60, 64]);
        assert_eq!(keys("played", 1)[..4], [64, 60, 67, 64]);
        assert_eq!(keys("up", 2)[..7], [60, 64, 67, 72, 76, 79, 60]);
        assert_eq!(keys("chord", 1)[..6], [60, 64, 67, 60, 64, 67]);
        assert!(keys("random", 1).iter().all(|k| [60, 64, 67].contains(k)));
    }

    #[test]
    fn steps_make_a_sequence_and_every_note_is_let_go() {
        // 一个键、四步的句子：响、空、高八度、轻的五度
        let mut a = Arp::new(ArpSetup { steps: vec![1.0, 0.0, 1.0, 0.5], transpose: vec![0, 0, 12, 7], gate: 0.5, ..Default::default() });
        a.note_on(48, 0.8);
        let (mut on, mut off, mut vel) = (Vec::new(), 0, Vec::new());
        for _ in 0..(48_000 / 64) {
            a.advance(64, 48_000.0, 120.0, &mut |e| match e {
                Event::On(k, v) => {
                    on.push(k);
                    vel.push(v);
                }
                Event::Off(_) => off += 1,
            });
        }
        assert_eq!(on[..6], [48, 60, 55, 48, 60, 55]);
        assert!((vel[2] - 0.4).abs() < 1e-6 && (vel[0] - 0.8).abs() < 1e-6);
        a.note_off(48);
        a.advance(48_000, 48_000.0, 120.0, &mut |e| {
            if matches!(e, Event::Off(_)) {
                off += 1;
            }
        });
        assert_eq!(off, on.len(), "every note that was started is let go");
        // latch：松了手还走，按新的换
        let mut l = Arp::new(ArpSetup { latch: true, ..Default::default() });
        l.note_on(60, 0.8);
        l.note_off(60);
        assert!(run(&mut l, 0.5).len() >= 2);
        l.note_on(72, 0.8);
        assert!(run(&mut l, 0.5).iter().all(|n| n.0 == 72));
        assert!(ArpSetup { mode: "sideways".into(), ..Default::default() }.check().is_err());
    }

    /// 分解和弦的型：每一步指定弹按着的第几个音；拖几步；有名字的型都读得出来、过得了检查。
    #[test]
    fn a_step_can_pick_its_note_and_hold_it() {
        let held = |setup: ArpSetup, keys: &[u8], beats: f64| -> Vec<(u8, usize)> {
            let mut a = Arp::new(setup);
            for k in keys {
                a.note_on(*k, 0.8);
            }
            run(&mut a, beats)
        };
        // 阿尔贝蒂低音：低、高、中、高（按的先后不管）
        let alberti = held(pattern("alberti").unwrap(), &[64, 67, 60], 2.0);
        assert_eq!(alberti[..8], [(60, 0), (67, 1), (64, 2), (67, 3), (60, 4), (67, 5), (64, 6), (67, 7)]);
        // 吉他的 5 3 2 3 1 3 2 3：按 Am 的四个音（低音 la、la、do、mi）出来是 6 6 1 6 3 6 1 6
        let guitar: Vec<u8> = held(pattern("guitar-pick").unwrap(), &[45, 57, 60, 64], 4.0).iter().map(|n| n.0).collect();
        assert_eq!(guitar[..8], [45, 57, 60, 57, 64, 57, 60, 57]);
        // 5 3 2 1 - 3 2 3：第四个音拖一拍，第五步空着
        let heldtop = held(pattern("guitar-pick-held").unwrap(), &[45, 57, 60, 64], 4.0);
        assert_eq!(heldtop[..7], [(45, 0), (57, 2), (60, 4), (64, 6), (57, 10), (60, 12), (57, 14)]);
        // 超过按着的个数：往上一个八度接着数
        let up: Vec<u8> = held(ArpSetup { pick: vec![1, 2, 3, 4, 5], ..Default::default() }, &[60, 64, 67], 1.25).iter().map(|n| n.0).collect();
        assert_eq!(up[..5], [60, 64, 67, 72, 76]);
        // 圆舞曲：一拍一步——低音，然后两回"除了低音的那些一起"
        let waltz = held(pattern("waltz").unwrap(), &[48, 64, 67, 72], 3.0);
        assert_eq!(waltz[..7], [(48, 0), (64, 4), (67, 4), (72, 4), (64, 8), (67, 8), (72, 8)]);
        // 只按一个键的时候"除了低音"就是它自己
        assert_eq!(held(pattern("waltz").unwrap(), &[48], 3.0)[..3], [(48, 0), (48, 4), (48, 8)]);
        // 有的步子指定、有的不指定（0）：不指定的照顺序走，指定的不占顺序
        let mixed: Vec<u8> = held(ArpSetup { pick: vec![0, 3, 0, 3], ..Default::default() }, &[60, 64, 67], 2.0).iter().map(|n| n.0).collect();
        assert_eq!(mixed[..8], [60, 67, 64, 67, 67, 67, 60, 67]);
        // 拖几步：第一步的音拖两步半（半拍一步的话是 1.25 拍），第四步的照常
        let mut a = Arp::new(ArpSetup { rate: 0.5, gate: 0.5, steps: vec![1.0, 0.0, 0.0, 1.0], hold: vec![2.5, 1.0, 1.0, 1.0], ..Default::default() });
        a.note_on(60, 0.8);
        let (mut at, mut log) = (0usize, Vec::new());
        while at < 48_000 {
            a.advance(64, 48_000.0, 120.0, &mut |e| log.push((matches!(e, Event::On(..)), at)));
            at += 64;
        }
        // 120 拍：一步 12000 个样本。第一个音：多拖的一步半（18000）+ 这一步照 gate 的半步（6000）= 24000；第四步的音响半步 = 6000
        let lasted = |n: usize| log.iter().filter(|e| !e.0).nth(n).unwrap().1 as i64 - log.iter().filter(|e| e.0).nth(n).unwrap().1 as i64;
        assert!((lasted(0) - 24_000).abs() < 200 && (lasted(1) - 6000).abs() < 200, "{} {}", lasted(0), lasted(1));
        for (name, _, _, text) in PATTERNS {
            let p: ArpSetup = serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
            p.check().unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(p.on && !p.pick.is_empty());
        }
        assert!(ArpSetup { pick: vec![17], ..Default::default() }.check().is_err() && ArpSetup { hold: vec![0.0], ..Default::default() }.check().is_err());
        // 每小节从头来：四拍的句子（1 2 3 4，一拍一步）放进三拍子，每满三拍回到 1
        let cut: Vec<u8> =
            held(ArpSetup { rate: 1.0, pick: vec![1, 2, 3, 4], bar: 3.0, ..Default::default() }, &[60, 64, 67], 7.0).iter().map(|n| n.0).collect();
        assert_eq!(cut[..7], [60, 64, 67, 60, 64, 67, 60]);
        // 不切的话走完四步才从头
        let whole: Vec<u8> = held(ArpSetup { rate: 1.0, pick: vec![1, 2, 3, 4], ..Default::default() }, &[60, 64, 67], 7.0).iter().map(|n| n.0).collect();
        assert_eq!(whole[..7], [60, 64, 67, 72, 60, 64, 67]);
        // 句子比小节短：照常循环，小节线上本来就是头（十六分的四步在四拍里正好四圈）
        let short: Vec<u8> = held(ArpSetup { pick: vec![1, 3, 2, 3], bar: 4.0, ..Default::default() }, &[60, 64, 67], 5.0).iter().map(|n| n.0).collect();
        assert_eq!(short[14..18], [64, 67, 60, 67]);
    }
}
