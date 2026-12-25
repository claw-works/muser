//! 波表合成器。库里有两种东西：
//! - **模式**（`yinse:synth/<作者>/<名字>`，格式 `muser-yinse-synth`）：那一套参数——两个波表振荡器（位置、齐奏、扭曲）、副振荡器、
//!   噪声、滤波器、三个包络、四个能画形状的 LFO、调制矩阵、四个宏。它写着默认用哪几张波表。
//! - **波表**（`yinse:wavetable/<作者>/<名字>`）：一个 wav，一帧接一帧的单周期波形（Serum / Vital 通用的那种），旁边的 `meta.json` 写每帧多长。
//!
//! 两样分开存，所以模式只要一份：工程里 `"instrument_params": { "table1": "yinse:wavetable/…" }` 换一张波表就是另一件乐器；
//! 用户自己的乐器文件写 `"base": "yinse:synth/…"`，只带自己的 wav 和要改的几样。`synth.poly` 的波表是写死在程序里的十二张，做不到这些。
//!
//! 声音是怎么来的：
//! - 波表由 manguebyte 的 [`Wavetable`] 存成按八度分层、限了带宽的表，读的时候不混叠。
//! - 扭曲（warp）改的是读表的相位（硬同步、弯曲、挤压、镜像、量化），会生出表里没有的高频；振荡器之间还可以调相、调幅。
//!   所以整台琴在两倍采样率上算，再滤掉一半降回来。
//! - 调制（包络、LFO、力度、键位、宏……）每 16 个样本算一次。

use std::collections::{BTreeMap, HashMap};
use std::f64::consts::{PI, TAU};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use manguebyte::dsp::wavetable::Wavetable;

use crate::drift::{Drift, DriftState, Sheet, Turn};
use crate::vector::{Vector, VectorState};
use manguebyte::midi::MidiMessage;
use manguebyte::prelude::{AudioBuffer, NoteRef, ProcessSpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::blend::{Blend, BlendState, Parts};
use crate::instrument::Playable;

pub const FORMAT: &str = "muser-yinse-synth";
/// `yinse:` 后面这样开头的是一张波表。
pub const WAVETABLE: &str = "wavetable/";
/// 2：最多四个振荡器、`by`（0.10.1）。3：`splice`（0.10.2）。用到这些的文件写上，老的 muser 读到会说"更新 muser"，不会读错。
/// 0.10.1 不看带层的文件最外面的版本，只看每层的：用 `splice` 的文件在一层里也写 3。
pub const VERSION: u32 = 3;
/// 弯音轮满偏几个半音（和提取的乐器一样：音符的 `bend` 最多两个八度）。
pub const BEND_RANGE: f64 = 24.0;
/// 调制多久算一次（两倍采样率下的样本数）。
const CONTROL: usize = 16;
const MAX_UNISON: usize = 16;

// —— 音色文件 ——

fn one() -> f64 {
    1.0
}
fn json_object() -> Value {
    Value::Object(serde_json::Map::new())
}

fn velocity_depth() -> f64 {
    0.8
}

/// 齐奏：几个声部、音高散多开（半音，最外面两个声部各偏这么多）、散开的声部和中间的声部各占多少、左右摆多开。
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Unison {
    pub voices: usize,
    pub detune: f64,
    pub blend: f64,
    pub spread: f64,
    /// 声部排得多不齐（0 = 匀着排：拍频是规则的，有一点镶边 / 移相的转动感，经典的 supersaw；大一点 = 各偏各的，更散、更平）。
    pub jitter: f64,
}

impl Default for Unison {
    fn default() -> Self {
        Self { voices: 1, detune: 0.2, blend: 0.75, spread: 0.6, jitter: 0.0 }
    }
}

/// 扭曲：读表的时候怎么加工相位（`mode`），多少（`amount`，0…1）。
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Warp {
    pub mode: String,
    pub amount: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Osc {
    /// `tables` 里的名字。
    pub table: String,
    /// 读表的位置，0 = 第一帧，1 = 最后一帧。`reverse`：倒着读（这张表是从亮到暗排的时候）。
    pub position: f64,
    pub reverse: bool,
    pub level: f64,
    pub pan: f64,
    pub octave: f64,
    pub semi: f64,
    /// 音分。
    pub fine: f64,
    pub unison: Unison,
    pub warp: Warp,
    /// 起音时的相位（0…1）和它随机多少（0 = 每次一样，1 = 完全随机）。
    pub phase: f64,
    pub random_phase: f64,
    /// 另一个振荡器来调它的相位（调频，弧度 / 2π）、调它的幅度（0…1）。
    pub fm: f64,
    pub am: f64,
    /// 和另一个振荡器相乘（环形调制，0…1 是原样和乘出来的各占多少）：两边的频率加出来、减出来的那些音，金属、钟。
    pub ring: f64,
    /// 另一个振荡器每转完一圈，把这个振荡器拉回起点（振荡器同步）：音高跟着那一个走，这一个的音高只管音色。
    pub sync: bool,
    /// 和另一个振荡器用别的算法合成一个（见 [`Join`]）。
    #[serde(skip_serializing_if = "Join::is_off")]
    pub join: Join,
    /// 叠上几张波表，读到的帧在层间飘（见 [`crate::drift`]）。放录音、放混合的时候不管用。
    #[serde(skip_serializing_if = "Drift::is_off")]
    pub drift: Drift,
    /// 左右两边读到的相位差多少圈（-0.5…0.5）：不加齐奏、不走音就有宽度。合成单声道的时候会抵消一些，0.5 上单数的泛音全没了。放录音的时候不管用。
    #[serde(skip_serializing_if = "is_zero")]
    pub stereo: f64,
    /// 不读波表，放一段录音（一声人声、一下撞击、一段噪音）：按下键从头放，按音高变速，照样过滤波器、包络、调制。
    /// 写了它，`table`、`position`、扭曲、调频、同步就不管这个振荡器了。录音留在自己机器上（音色的文件夹里），不进音色库。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample: Option<SampleSrc>,
    /// 不读波表，放两段录音混成的一个声音（见 [`crate::blend`]）。和 `sample` 一样：波表那几样不管这个振荡器；两样都写了，放混合。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend: Option<Blend>,
    /// 移调只落在这几个音上（见 [`Snap`]）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap: Option<Snap>,
    /// 调频、调幅、环形调制、同步里说的"另一个振荡器"是第几个（1 起）。不写（0）：下一个，最后一个的是第一个——
    /// 两个振荡器的时候就是对方；三四个的时候 1 ← 2 ← 3 ← 4 连成一串。写自己的号：自己上一个样本调自己（反馈）。
    #[serde(skip_serializing_if = "by_default")]
    pub by: usize,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn by_default(by: &usize) -> bool {
    *by == 0
}

/// 移调落在音阶上：`octave`、`semi` 加上调制推的 `oscN.pitch` 一起，落到最近的一个允许的音。整件乐器的 `pitch`（揉弦）、`fine`、弯音轮、滑音不管，照样是滑的。
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Snap {
    /// 允许的音：从根音往上几个半音（0…11）。
    pub notes: Vec<u8>,
    /// 根音（0 = C … 11 = B）。不写：弹的那个键就是根音。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<u8>,
}

/// 常用的几个音阶。
pub const SCALES: &[(&str, &[u8])] = &[
    ("major", &[0, 2, 4, 5, 7, 9, 11]),
    ("minor", &[0, 2, 3, 5, 7, 8, 10]),
    ("pentatonic", &[0, 2, 4, 7, 9]),
    ("minor-pentatonic", &[0, 3, 5, 7, 10]),
    ("dorian", &[0, 2, 3, 5, 7, 9, 10]),
    ("whole-tone", &[0, 2, 4, 6, 8, 10]),
    ("fifths", &[0, 7]),
    ("octaves", &[0]),
    ("semitones", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]),
];

impl Snap {
    /// 弹 `key`、想移 `by` 个半音：实际移多少。
    fn near(&self, key: f64, by: f64) -> f64 {
        let from = self.root.map_or(0.0, |r| key - f64::from(r));
        let want = from + by;
        let to = self.notes.iter().map(|n| f64::from(*n)).map(|n| n + 12.0 * ((want - n) / 12.0).round());
        to.min_by(|a, b| (a - want).abs().total_cmp(&(b - want).abs())).map_or(by, |t| t - from)
    }
}

/// 合并：这个振荡器和另一个（`by`）逐个样本地算成一个波形。不是相加（那只是混音）——会长出两边都没有的泛音。
/// 另一个的 `level` 可以是 0，只当材料。`amount` 0 是原样，0.12 以后全是算出来的，再往上算法越走越深。
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Join {
    /// 见 [`JOINS`]。
    pub mode: String,
    pub amount: f64,
}

/// `shift` 减去错开的自己（锯齿变成脉冲，错开多少就是多宽；用不到另一个）；`fold` 加起来、太大了折回来；`compare` 每一刻听大的那个；
/// `xor` 当成二进制数逐位比；`switch` 另一个高的时候放这个，低的时候放那个。
pub const JOINS: &[&str] = &["none", "shift", "fold", "compare", "xor", "switch"];

impl Default for Join {
    fn default() -> Self {
        Self { mode: "none".into(), amount: 0.0 }
    }
}

impl Join {
    fn is_off(&self) -> bool {
        *self == Self::default()
    }
}

/// 两个样本合成一个（表的均方根是 0.5，先放大到差不多满幅再算）。
fn join(mode: usize, a: f64, b: f64, m: f64) -> f64 {
    const FULL: f64 = 1.35;
    let (x, y) = (a * FULL, b * FULL);
    let out = match mode {
        2 => (PI / 2.0 * (x + y) * (0.5 + 4.5 * m)).sin(),
        3 => {
            // 大的 → 离零远的 → 谁大就用谁的正负
            let (big, far, sign) = (x.max(y), if x.abs() > y.abs() { x } else { y }, if x > y { x.abs() } else { -y.abs() });
            let u = 2.0 * m;
            if u < 1.0 {
                big + (far - big) * u
            } else {
                far + (sign - far) * (u - 1.0)
            }
        }
        4 => {
            let bits = |v: f64| ((v.clamp(-0.999, 0.999) + 1.0) * 1024.0) as i32;
            0.6 * (x + y) * (1.0 - m) + m * (f64::from((bits(x) ^ bits(y)) & 2047) / 1024.0 - 1.0)
        }
        5 => {
            if y > 1.9 * m - 0.95 {
                x
            } else {
                -0.8 * y
            }
        }
        _ => x,
    };
    out / FULL
}

/// 左、右、给别的振荡器听的那一路，各和另一个合一次。折角很硬：两个样本之间补三个点一起算、取平均，混叠小得多；
/// 比大小会带出直流，顺手去掉（不然起音、收尾"噗"一下）。
fn joined(st: &mut OscState, mode: usize, x: [f64; 3], b: f64) -> [f64; 3] {
    let b0 = std::mem::replace(&mut st.join_b, b);
    let from = std::mem::replace(&mut st.join_a, x);
    std::array::from_fn(|c| {
        let y = (1..=4).map(|k| f64::from(k) / 4.0).map(|k| join(mode, from[c] + (x[c] - from[c]) * k, b0 + (b - b0) * k, st.join)).sum::<f64>() / 4.0;
        let out = y - st.join_dc[c].0 + 0.9995 * st.join_dc[c].1;
        st.join_dc[c] = (y, out);
        x[c] + (out - x[c]) * (8.0 * st.join).min(1.0)
    })
}

/// 一件音色里最多几个振荡器。
pub const MAX_OSC: usize = 4;

/// 振荡器放的那段录音。
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SampleSrc {
    /// 录音（相对音色的文件，或者完整的路径）。
    pub wav: String,
    /// 放它（默认）。写 false：这个振荡器还是读波表，录音只是记着（它的波表是从这段录音里拆出来的，或者留着回头再用）。
    pub play: bool,
    /// 弹哪个键的时候是原来的速度（MIDI 键号，60 = 中央 C）。
    pub root: f64,
    /// 用录音的哪一段：从哪（0…1）到哪。下面的事都只在这一段里。
    pub start: f64,
    pub end: f64,
    /// 放到头以后绕回去接着放（长音）；不然放一遍就没了。
    #[serde(rename = "loop")]
    pub looped: bool,
    /// 绕的那一段：从哪到哪（0…1，在用的那一段里量——0 是它的头，1 是它的尾）。
    pub loop_start: f64,
    pub loop_end: f64,
    /// 绕回去的时候两头叠着过渡多长（占那一段的几成，0…0.5）：0 是硬接（会"咔"一下），0.1 上下就顺了。
    pub loop_fade: f64,
    /// 怎么放：`play` 照原样（到头绕回去）；`pingpong` 到头掉头往回放（接口没有断，适合平稳的长音）；
    /// `grain` 切成一小粒一小粒叠着放——时间和音高分开：`speed` 管在录音里走多快（0 = 停在一处不动），键管音高。
    /// 任何一段录音都能拉成一个不断的长音、铺底。
    pub mode: String,
    /// 粒子：一粒多少毫秒。
    pub grain_ms: f64,
    /// 粒子：在录音里走多快（1 = 原来的速度，0 = 停住，负的往回走）。
    pub speed: f64,
    /// 粒子：每一粒的起点乱多少（0…1，占一粒的长度）：大了更散、更像一片。
    pub spray: f64,
}

pub const SAMPLE_MODES: &[&str] = &["play", "pingpong", "grain"];

impl Default for SampleSrc {
    fn default() -> Self {
        Self {
            wav: String::new(),
            play: true,
            root: 60.0,
            start: 0.0,
            end: 1.0,
            looped: false,
            loop_start: 0.0,
            loop_end: 1.0,
            loop_fade: 0.05,
            mode: "play".into(),
            grain_ms: 90.0,
            speed: 1.0,
            spray: 0.2,
        }
    }
}

impl Default for Osc {
    fn default() -> Self {
        Self {
            table: String::new(),
            position: 0.0,
            reverse: false,
            level: 0.0,
            pan: 0.0,
            octave: 0.0,
            semi: 0.0,
            fine: 0.0,
            unison: Unison::default(),
            warp: Warp::default(),
            phase: 0.0,
            random_phase: 1.0,
            fm: 0.0,
            am: 0.0,
            ring: 0.0,
            sync: false,
            join: Join::default(),
            drift: Drift::default(),
            stereo: 0.0,
            sample: None,
            blend: None,
            snap: None,
            by: 0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sub {
    /// sine / triangle / square / saw。
    pub wave: String,
    pub level: f64,
    pub octave: f64,
}

impl Default for Sub {
    fn default() -> Self {
        Self { wave: "sine".into(), level: 0.0, octave: -1.0 }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Noise {
    pub level: f64,
    /// white / pink。
    pub color: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    /// off / lp12 / lp24 / hp12 / hp24 / bp12 / notch。
    pub model: String,
    pub cutoff: f64,
    /// 0…1。
    pub resonance: f64,
    /// 进滤波器之前推多少 dB（软削）。
    pub drive_db: f64,
    /// 截止频率跟着键位走多少（1 = 高一个八度截止也高一个八度；以 C4 为准）。
    pub keytrack: f64,
}

impl Default for Filter {
    fn default() -> Self {
        Self { model: "off".into(), cutoff: 20_000.0, resonance: 0.0, drive_db: 0.0, keytrack: 0.0 }
    }
}

/// 包络：起、落、持、收（秒，持是 0…1）；`curve` 越大落和收的弧越陡（0 = 直线）。
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Env {
    pub attack: f64,
    pub hold: f64,
    pub decay: f64,
    pub sustain: f64,
    pub release: f64,
    pub curve: f64,
}

impl Default for Env {
    fn default() -> Self {
        Self { attack: 0.003, hold: 0.0, decay: 0.2, sustain: 1.0, release: 0.08, curve: 3.0 }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Envs {
    pub amp: Env,
    pub env2: Env,
    pub env3: Env,
    /// 还不够的时候再加的三个（没写就没有）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env4: Option<Env>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env5: Option<Env>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env6: Option<Env>,
}

/// 一层里最多几个包络、几个 LFO（会重复的和随机的一共）。
pub const MAX_ENV: usize = 6;
pub const MAX_LFO: usize = 12;

impl Envs {
    /// 从头数下来；音量的那个用 `amp`（大旋钮改过的）。
    fn list<'a>(&'a self, amp: &'a Env) -> [Option<&'a Env>; MAX_ENV] {
        [Some(amp), Some(&self.env2), Some(&self.env3), self.env4.as_ref(), self.env5.as_ref(), self.env6.as_ref()]
    }
}

/// LFO 的形状。不重复的三种（随机）：`wander` 一圈漂到一个新的地方，`step` 一圈跳到一个新的地方、停在那，`chaos` 绕着转、说不准哪一圈甩到另一头。
pub const LFO_SHAPES: &[&str] = &["sine", "triangle", "saw_up", "saw_down", "square", "wander", "step", "chaos"];

/// LFO 的形状：名字（[`LFO_SHAPES`]），或者一圈里的几个点 `[[x, y], …]`（x、y 都是 0…1，连直线）。
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Shape {
    Name(String),
    Points(Vec<[f64; 2]>),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Lfo {
    pub shape: Shape,
    /// 一秒几圈；写了 `beats` 就按拍子（一圈几拍）。
    pub rate: f64,
    pub beats: Option<f64>,
    /// 每个音从头走（不然所有音共用一条、一直走着）。
    pub retrigger: bool,
    /// 只走一圈（当一条自己画的包络用）。
    pub once: bool,
    /// 起音后等多久开始、多久长到全幅（秒）。
    pub delay: f64,
    pub rise: f64,
    /// 输出 -1…1（不然 0…1）。
    pub bipolar: bool,
    pub phase: f64,
}

impl Default for Lfo {
    fn default() -> Self {
        Self { shape: Shape::Name("sine".into()), rate: 2.0, beats: None, retrigger: true, once: false, delay: 0.0, rise: 0.0, bipolar: true, phase: 0.0 }
    }
}

/// 调制矩阵的一行：谁（`source`）去动什么（`target`）、动多少（`amount`，单位随目标）。
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mod {
    pub source: String,
    pub target: String,
    pub amount: f64,
    /// 弯：0 是直的；正的先慢后快（到头才使劲），负的一碰就到。-1…1。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub curve: f64,
    /// 另一个来源说它现在使多大劲（两个相乘）：`lfo1` 经 `pressure` 到 `pitch` 就是按得越重揉得越深。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceSetup {
    pub polyphony: usize,
    /// 一次只响一个音；`legato`：连着的音不重新起包络；`glide`：滑到新的音高要几秒。
    pub mono: bool,
    pub legato: bool,
    pub glide: f64,
}

impl Default for VoiceSetup {
    fn default() -> Self {
        Self { polyphony: 8, mono: false, legato: false, glide: 0.0 }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Macro {
    pub name: String,
    pub value: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SynthPatch {
    pub format: String,
    #[serde(default)]
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub zh: String,
    #[serde(default)]
    pub description: String,
    /// 做什么用的（[`KINDS`] 里的一个；选音色的时候按它分）。没写就是没分。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub license: String,
    /// 这件乐器合适的音域（MIDI 音）。
    #[serde(default)]
    pub range: Option<(u8, u8)>,
    /// 波表：名字 → 怎么来的（见 [`build_table`]）。
    pub tables: serde_json::Map<String, Value>,
    pub osc: Vec<Osc>,
    #[serde(default)]
    pub sub: Sub,
    #[serde(default)]
    pub noise: Noise,
    #[serde(default)]
    pub filter: Filter,
    #[serde(default)]
    pub env: Envs,
    #[serde(default)]
    pub lfo: Vec<Lfo>,
    #[serde(default, rename = "mod")]
    pub mods: Vec<Mod>,
    #[serde(default)]
    pub macros: Vec<Macro>,
    #[serde(default)]
    pub voice: VoiceSetup,
    #[serde(default)]
    pub level_db: f64,
    /// 力度管多少音量（0 = 不管；默认 0.8：力度 0.3 比 0.8 轻 10 dB，1.0 响 3 dB；1 = 音量照力度的平方走）。
    #[serde(default = "velocity_depth")]
    pub velocity: f64,
    #[serde(default = "one")]
    pub pitch_bend: f64,
    /// 六个大旋钮现在拧在哪（`bright`、`attack`、`release`、`motion`、`width`、`space`；没写的是 0 = 照音色本来的样子）。
    /// 每件波表合成器都有这六个，意思都一样；工程里写在 `instrument_params` 里的盖过这里的。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub play: BTreeMap<String, f64>,
    /// 琶音器 / 音序：按着的键照一个顺序一个个弹出来（见 [`crate::arp::ArpSetup`]）。几层的音色写在最外面。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arp: Option<crate::arp::ArpSetup>,
    /// 这一件（这一层）自己的效果器，一个接一个（和工程里轨道上的 `effects` 一个写法）。
    /// 几层叠起来的音色：每层各有各的，最外面再写一串 `effects` 是几层加在一起以后过的。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<muser_core::EffectSlot>,
}

/// 读的时候就把效果器建一遍：有毛病（没有的种类、写错的字段）在这里说。
fn check_effects(list: &[muser_core::EffectSlot], at: &str) -> Result<(), String> {
    let spec = ProcessSpec { sample_rate: 48_000.0, max_block_size: 64, num_channels: 2 };
    for (i, e) in list.iter().enumerate() {
        if let Some(note) = e.ignored_note() {
            return Err(format!("{at}effects[{i}]: {note}"));
        }
    }
    crate::effects::build_chain(list, &spec, 120.0).map(|_| ()).map_err(|e| format!("{at}effects: {e}"))
}

/// 一张读好的波表。
pub struct TableData {
    pub table: Arc<Wavetable>,
    /// 它的文件（写在音色文件里的没有）和读的时候文件的样子（大小、修改时间）。
    pub path: Option<PathBuf>,
    pub stamp: String,
}

/// 读好的一段录音（单声道，峰值调到 0.9）。
pub struct SampleData {
    /// 左右混在一起的一路（找接口、量长短用）。
    pub data: Vec<f32>,
    /// 放的时候读的：`levels[n][声道]`，第 0 层是原样（一路或两路），往后每层是上一层滤掉上半截频率、隔一个取一个的——
    /// 往高处移调的时候读粗的那一层，高频不会折回来（不混叠）。
    pub levels: Vec<Vec<Vec<f32>>>,
    pub sr: f64,
    pub path: PathBuf,
    pub stamp: String,
}

static SAMPLES: Mutex<Option<HashMap<PathBuf, &'static SampleData>>> = Mutex::new(None);

/// 读一段录音当振荡器的声源。文件没改过就不再读。
pub fn load_sample(path: &Path) -> Result<&'static SampleData, String> {
    let now = stamp(path);
    let mut cache = SAMPLES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(s) = cache.get(path).filter(|s| s.stamp == now) {
        return Ok(s);
    }
    let f = manguebyte::formats::read_file(path).map_err(|e| format!("sample '{}': {e}", path.display()))?;
    let (n, ch) = (f.buffer.num_frames(), f.buffer.num_channels());
    if n < 16 || ch == 0 {
        return Err(format!("sample '{}': too short", path.display()));
    }
    if n as f64 / f64::from(f.sample_rate) > 120.0 {
        return Err(format!("sample '{}': longer than two minutes (an oscillator plays short recordings; put long ones on an audio track)", path.display()));
    }
    let mut data = vec![0f32; n];
    for c in 0..ch {
        for (d, v) in data.iter_mut().zip(f.buffer.channel(c)) {
            *d += *v / ch as f32;
        }
    }
    // 两路的留着两路（三路以上的只取头两路）；峰值照最响的那一路调到 0.9
    let mut chans: Vec<Vec<f32>> = (0..ch.min(2)).map(|c| f.buffer.channel(c).to_vec()).collect();
    let peak = chans.iter().flatten().fold(0f32, |m, v| m.max(v.abs())).max(data.iter().fold(0f32, |m, v| m.max(v.abs())));
    if peak > 1e-6 {
        data.iter_mut().for_each(|v| *v *= 0.9 / peak);
        chans.iter_mut().flatten().for_each(|v| *v *= 0.9 / peak);
    }
    // 一层层减半：31 点的半带低通，隔一个取一个
    let half: Vec<f32> = (0..31)
        .map(|i| {
            let x = i as f64 - 15.0;
            let sinc = if x == 0.0 { 0.5 } else { (PI * x / 2.0).sin() / (PI * x) };
            (sinc * (0.54 + 0.46 * (PI * x / 15.0).cos())) as f32
        })
        .collect();
    let mut levels = vec![chans];
    while levels.len() < 9 && levels.last().is_some_and(|l| l[0].len() > 128) {
        let next: Vec<Vec<f32>> = levels
            .last()
            .expect("a level")
            .iter()
            .map(|c| {
                (0..c.len() / 2)
                    .map(|j| {
                        half.iter().enumerate().map(|(t, w)| (2 * j + t).checked_sub(15).and_then(|at| c.get(at)).copied().unwrap_or(0.0) * w).sum::<f32>()
                    })
                    .collect()
            })
            .collect();
        levels.push(next);
    }
    let s: &'static SampleData = Box::leak(Box::new(SampleData { data, levels, sr: f64::from(f.sample_rate), path: path.to_path_buf(), stamp: now }));
    cache.insert(path.to_path_buf(), s);
    Ok(s)
}

/// 给绕着放找一个顺的接口：在 `end` 附近找一处，它前后的波形和 `start` 前后的最像（绕回去的时候听不出接缝）。
/// `start`、`end` 和返回的都是录音里的位置（0…1）。
pub fn find_loop(path: &Path, start: f64, end: f64) -> Result<f64, String> {
    let data = load_sample(path)?;
    let d = &data.data;
    let len = d.len();
    let (a, b) = (((start * len as f64) as usize).min(len - 1), ((end * len as f64) as usize).min(len - 1));
    if b <= a + 64 {
        return Err("the loop is too short".into());
    }
    // 比的窗：大约二十毫秒；找的范围：绕的那段的一成以内
    let w = ((0.02 * data.sr) as usize).clamp(64, (b - a) / 2);
    let reach = ((b - a) / 10).clamp(32, 16_384);
    let around = |c: usize, i: usize| -> f32 { d.get((c + i).wrapping_sub(w / 2)).copied().unwrap_or(0.0) };
    let (lo, hi) = (b.saturating_sub(reach).max(a + 64), (b + reach).min(len - 1));
    let best = (lo..=hi)
        .min_by(|p, q| {
            let cost = |c: usize| (0..w).step_by(2).map(|i| (around(a, i) - around(c, i)).powi(2)).sum::<f32>();
            cost(*p).total_cmp(&cost(*q))
        })
        .unwrap_or(b);
    Ok(((best as f64 / len as f64) * 100_000.0).round() / 100_000.0)
}

/// 读好、建好表的一件音色。
pub struct Loaded {
    pub patch: SynthPatch,
    tables: Vec<&'static TableData>,
    /// 每个振荡器用第几张表。
    osc_table: Vec<usize>,
    /// 每个振荡器放的录音（没有就是读波表）。
    samples: Vec<Option<&'static SampleData>>,
    /// 每个振荡器放的混合：两边拆好的录音。
    blends: Vec<Option<[&'static Parts; 2]>>,
    /// 每个振荡器叠着的波表（不飘的是空的）。
    sheets: Vec<Vec<&'static Sheet>>,
    mods: Vec<(Wire, Target)>,
    /// 每个振荡器的"另一个"是第几个（只有一个振荡器、又没写自己的时候没有）。
    from: Vec<Option<usize>>,
    /// 这个振荡器自己不出声的时候还要不要算：有别的振荡器拿它来调。
    needed: Vec<bool>,
    /// 管效果器参数的调制：（从哪来, 哪一串 0 这层的 / 1 公共的 / 2 辅助的, 第几个, 参数名, 多少）。
    fx_mods: Vec<(Wire, u8, usize, String)>,
    pub path: PathBuf,
    /// 它是从哪些文件来的（自己、`base`、波表的 wav 和 meta）：哪个变了都要重读。
    deps: Vec<(PathBuf, String)>,
}

pub fn stamp(path: &Path) -> String {
    std::fs::metadata(path).ok().map_or_else(|| "missing".into(), |m| format!("{}:{:?}", m.len(), m.modified().ok()))
}

static CACHE: Mutex<Option<HashMap<PathBuf, &'static Instrument>>> = Mutex::new(None);
static TABLES: Mutex<Option<HashMap<PathBuf, &'static TableData>>> = Mutex::new(None);

/// `yinse:` 后面的路径是不是一个波表合成器的模式（只看文件头）。
pub fn is_synth(path: &str) -> bool {
    use std::io::Read;
    if path.starts_with(WAVETABLE) {
        return false;
    }
    let mut head = [0u8; 256];
    let n = std::fs::File::open(crate::modal::resolve(path)).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    String::from_utf8_lossy(&head[..n]).contains(FORMAT)
}

/// 库里的一张波表（`wavetable/<作者>/<名字>`，`yinse:` 后面的部分）在哪：各个库的 `wavetables/<作者>/<名字>/<名字>.wav`，取先找到的。
pub fn wavetable_path(rel: &str) -> PathBuf {
    let rel = rel.trim().trim_start_matches("yinse:").trim_start_matches(WAVETABLE).trim_matches('/');
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let file = Path::new("wavetables").join(rel).join(format!("{name}.wav"));
    let roots = crate::modal::roots();
    roots.iter().map(|r| r.join(&file)).find(|p| p.is_file()).unwrap_or_else(|| roots.first().cloned().unwrap_or_default().join(file))
}

/// 一张波表里所有的帧一起调到一样的响度：最响的那一帧均方根 0.5。帧和帧之间谁响谁轻不动。换一张表音量不会跳。
fn level(frames: &mut [Vec<f32>]) {
    let rms = |f: &Vec<f32>| (f.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / f.len().max(1) as f64).sqrt();
    let top = frames.iter().map(rms).fold(0.0f64, f64::max);
    if top > 1e-9 {
        let g = (0.5 / top) as f32;
        frames.iter_mut().flatten().for_each(|v| *v *= g);
    }
}

/// 读一个 wav 当波表（同一文件没改过就不再读）。`frame`：每帧几个样本；没给就看旁边的 `meta.json`（`"frame"`），再没有是 2048。
pub fn load_wavetable(path: &Path, frame: Option<usize>) -> Result<&'static TableData, String> {
    let meta = path.with_file_name("meta.json");
    let now = format!("{}|{}|{frame:?}", stamp(path), stamp(&meta));
    let mut cache = TABLES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(t) = cache.get(path).filter(|t| t.stamp == now) {
        return Ok(t);
    }
    let mut frames = crate::wavetable_make::from_wav(path, frame)?;
    level(&mut frames);
    let table = Wavetable::new(&frames).map_err(|e| format!("wavetable '{}': {e:?}", path.display()))?;
    let data: &'static TableData = Box::leak(Box::new(TableData { table: Arc::new(table), path: Some(path.to_path_buf()), stamp: now }));
    cache.insert(path.to_path_buf(), data);
    Ok(data)
}

/// 写在工程里（或音色文件里）的一张波表：`yinse:wavetable/<作者>/<名字>`，或者一个 wav 的路径（相对 `dir`）。
pub fn wavetable_of(spec: &str, dir: &Path) -> Result<&'static TableData, String> {
    let spec = spec.trim();
    match spec.strip_prefix("yinse:") {
        Some(rel) if rel.starts_with(WAVETABLE) => {
            let path = wavetable_path(rel);
            if !path.is_file() {
                return Err(format!(
                    "wavetable '{spec}' is not in the yinse libraries on this machine (looked for {}); install it: `muser yinse install {rel}`",
                    path.display()
                ));
            }
            load_wavetable(&path, None)
        }
        Some(_) => Err(format!("'{spec}' is not a wavetable (wavetables are written yinse:wavetable/<owner>/<name>)")),
        None => load_wavetable(&dir.join(&*crate::plugin::expand_home(spec)), None),
    }
}

/// 读一件（`yinse:` 后面的路径）。它自己、它的 `base`、它用的波表都没改过就不再读。
pub fn load(path: &str) -> Result<&'static Instrument, String> {
    let path = crate::modal::resolve(path);
    {
        let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(l) = cache.get_or_insert_with(HashMap::new).get(&path).filter(|l| l.deps.iter().all(|(p, s)| stamp(p) == *s)) {
            return Ok(l);
        }
    }
    let mut deps = Vec::new();
    let doc = document(&path, &mut deps, 0)?;
    let inst: &'static Instrument = Box::leak(Box::new(instrument_from(doc, &path, deps)?));
    CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(path, inst);
    Ok(inst)
}

/// 工程里换上的一张波表现在的版本。
pub fn wavetable_version(spec: &str) -> String {
    let spec = spec.trim();
    match spec.strip_prefix("yinse:") {
        Some(rel) => stamp(&wavetable_path(rel)),
        None => stamp(Path::new(&*crate::plugin::expand_home(spec))),
    }
}

/// 这件音色现在的版本（它依赖的文件的样子）：渲染缓存用。
pub fn version(path: &str) -> String {
    load(path).map_or_else(|e| e, |l| l.deps.iter().map(|(p, _)| stamp(p)).collect::<Vec<_>>().join(";"))
}

/// 读一个音色文件成 JSON，照 `base` 一层层叠好。
fn document(path: &Path, deps: &mut Vec<(PathBuf, String)>, depth: usize) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read yinse synth '{}': {e}", path.display()))?;
    deps.push((path.to_path_buf(), stamp(path)));
    document_of(&text, path, deps, depth)
}

/// 表里相对的 wav 路径改成完整的（叠了以后就不知道是谁的了），再叠到它的 `base` 上。
fn document_of(text: &str, path: &Path, deps: &mut Vec<(PathBuf, String)>, depth: usize) -> Result<Value, String> {
    let doc: Value = serde_json::from_str(text).map_err(|e| format!("'{}' is not a yinse synth: {e}", path.display()))?;
    document_value(doc, path, deps, depth)
}

fn document_value(mut doc: Value, path: &Path, deps: &mut Vec<(PathBuf, String)>, depth: usize) -> Result<Value, String> {
    let origin = path.display().to_string();
    // 写成完整的路径：后面建表、读录音的时候还会再照音色的文件夹接一次，相对的路径接两次就错了
    let dir = std::path::absolute(path.parent().unwrap_or(Path::new("."))).unwrap_or_else(|_| path.parent().unwrap_or(Path::new(".")).to_path_buf());
    let dir = dir.as_path();
    for t in doc.get_mut("tables").and_then(Value::as_object_mut).into_iter().flat_map(|m| m.values_mut()) {
        if let Some(w) = t.get("wav").and_then(Value::as_str).map(|w| dir.join(&*crate::plugin::expand_home(w))) {
            t["wav"] = Value::String(w.display().to_string());
        }
    }
    for o in doc.get_mut("osc").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(w) =
            o.get("sample").and_then(|s| s.get("wav")).and_then(Value::as_str).filter(|w| !w.is_empty()).map(|w| dir.join(&*crate::plugin::expand_home(w)))
        {
            o["sample"]["wav"] = Value::String(w.display().to_string());
        }
        for side in ["a", "b"] {
            if let Some(w) = o.get("blend").and_then(|b| b[side]["wav"].as_str()).filter(|w| !w.is_empty()).map(|w| dir.join(&*crate::plugin::expand_home(w))) {
                o["blend"][side]["wav"] = Value::String(w.display().to_string());
            }
        }
    }
    let Some(base) = doc.get("base").and_then(Value::as_str).map(str::to_string) else { return Ok(doc) };
    if depth >= 8 {
        return Err(format!("'{origin}': `base` goes more than eight levels deep (a loop?)"));
    }
    let rel = base.trim().strip_prefix("yinse:").ok_or_else(|| format!("'{origin}': base '{base}' must be a library synth (yinse:synth/<owner>/<name>)"))?;
    let file = crate::modal::resolve(rel);
    if !file.is_file() {
        return Err(format!("'{origin}': its base '{base}' is not in the yinse libraries on this machine; install it: `muser yinse install {rel}`"));
    }
    let mut out = document(&file, deps, depth + 1)?;
    // 库里那一件的说明、来源是它自己的：这一件没写就空着
    for k in ["zh", "description", "source", "license"] {
        if let Some(o) = out.as_object_mut() {
            o.remove(k);
        }
    }
    if let Some(o) = doc.as_object_mut() {
        o.remove("base");
    }
    merge(&mut out, doc);
    Ok(out)
}

/// 把 `over` 叠到 `base` 上：对象一项一项叠；`osc`、`lfo` 这样的对象列表按位置叠（只写要改的那几样）；别的列表、数、字整个换。
/// `macros` 可以写成 `{ "名字": 值 }`：只改那几个宏的初始值。
fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                if k == "macros" && v.is_object() {
                    for (name, value) in v.as_object().into_iter().flatten() {
                        if let Some(m) = b.get_mut("macros").and_then(Value::as_array_mut).and_then(|a| a.iter_mut().find(|m| m["name"] == *name)) {
                            m["value"] = value.clone();
                        }
                    }
                } else if let Some(slot) = b.get_mut(&k) {
                    merge(slot, v);
                } else {
                    b.insert(k, v);
                }
            }
        }
        (Value::Array(b), Value::Array(o)) if !o.is_empty() && o.len() <= b.len() && o.iter().chain(b.iter()).all(Value::is_object) => {
            for (slot, v) in b.iter_mut().zip(o) {
                merge(slot, v);
            }
        }
        (b, o) => *b = o,
    }
}

/// 从文字读一件音色（测试、还没存盘的音色用）：`path` 是它算在哪个文件上（表里引用的 wav 相对它找）。
pub fn parse(text: &str, path: &Path) -> Result<Instrument, String> {
    let mut deps = Vec::new();
    let doc = document_of(text, path, &mut deps, 0)?;
    instrument_from(doc, path, deps)
}

fn build(doc: Value, path: &Path, mut deps: Vec<(PathBuf, String)>) -> Result<Loaded, String> {
    let origin = path.display().to_string();
    let patch: SynthPatch = serde_json::from_value(doc).map_err(|e| format!("'{origin}' is not a yinse synth: {e}"))?;
    if patch.format != FORMAT {
        return Err(format!("'{origin}' is not a yinse synth (format {FORMAT})"));
    }
    if patch.version > VERSION {
        return Err(format!("'{origin}' was written by a newer muser (version {}, this muser reads up to {VERSION}): update muser", patch.version));
    }
    if patch.osc.is_empty() || patch.osc.len() > MAX_OSC {
        return Err(format!("'{origin}': `osc` needs one to {MAX_OSC} oscillators"));
    }
    let n_osc = patch.osc.len();
    let mut from = Vec::new();
    for (i, o) in patch.osc.iter().enumerate() {
        if o.by > n_osc {
            return Err(format!("'{origin}': osc[{i}].by = {} (this instrument has {n_osc} oscillator(s): 1 … {n_osc})", o.by));
        }
        from.push(match o.by {
            0 if n_osc == 1 => None,
            0 => Some((i + 1) % n_osc),
            b => Some(b - 1),
        });
    }
    let names: Vec<&String> = patch.tables.keys().collect();
    let mut tables = Vec::new();
    for (name, spec) in &patch.tables {
        let t = build_table(spec, path.parent().unwrap_or(Path::new("."))).map_err(|e| format!("'{origin}': table '{name}': {e}"))?;
        if let Some(p) = &t.path {
            deps.push((p.clone(), stamp(p)));
            deps.push((p.with_file_name("meta.json"), stamp(&p.with_file_name("meta.json"))));
        }
        tables.push(t);
    }
    if !patch.kind.is_empty() && !KINDS.contains(&patch.kind.as_str()) {
        return Err(format!("'{origin}': kind '{}': one of {}", patch.kind, KINDS.join(", ")));
    }
    // 宏不能叫六个大旋钮的名字：那几个名字在哪件音色上都得是同一个意思
    if let Some(m) = patch.macros.iter().find(|m| PLAY.iter().any(|p| p.0 == m.name)) {
        return Err(format!(
            "'{origin}': a macro cannot be called '{}': that is one of the six knobs every instrument has ({})",
            m.name,
            PLAY.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")
        ));
    }
    for (k, v) in &patch.play {
        let Some((_, lo, hi, _)) = PLAY.iter().find(|p| p.0 == k) else {
            return Err(format!("'{origin}': play.{k}: the six are {}", PLAY.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")));
        };
        if !(*lo..=*hi).contains(v) {
            return Err(format!("'{origin}': play.{k} = {v} is out of range ({lo} – {hi})"));
        }
    }
    let mut osc_table = Vec::new();
    let mut samples = Vec::new();
    let mut blends = Vec::new();
    let mut sheets = vec![Vec::new(); n_osc];
    for (i, o) in patch.osc.iter().enumerate() {
        if !JOINS.contains(&o.join.mode.as_str()) || !(0.0..=1.0).contains(&o.join.amount) {
            return Err(format!("'{origin}': osc[{i}].join: mode is one of {}; amount 0 … 1", JOINS.join(", ")));
        }
        let mixed = o.blend.as_ref().filter(|b| b.play);
        blends.push(match mixed {
            None => None,
            Some(b) => {
                b.check().map_err(|e| format!("'{origin}': osc[{i}].blend.{e}"))?;
                let mut side = |s: &crate::blend::BlendSrc| {
                    let file = path.parent().unwrap_or(Path::new(".")).join(&*crate::plugin::expand_home(s.wav.trim()));
                    let now = stamp(&file);
                    deps.push((file.clone(), now.clone()));
                    crate::blend::of(&file, s, &now).map_err(|e| format!("'{origin}': osc[{i}].blend: {e}"))
                };
                Some([side(&b.a)?, side(&b.b)?])
            }
        });
        if mixed.is_some() {
            // 不用表（和放录音的一样，留一张占着位置）
            samples.push(None);
            if tables.is_empty() {
                tables.push(build_table(&Value::String("sine".into()), Path::new(".")).map_err(|e| format!("'{origin}': {e}"))?);
            }
            osc_table.push(names.iter().position(|n| **n == o.table).unwrap_or(0));
            if o.unison.voices == 0 || o.unison.voices > MAX_UNISON {
                return Err(format!("'{origin}': osc[{i}].unison.voices must be 1 … {MAX_UNISON}"));
            }
            continue;
        }
        // 放录音的振荡器：不用表（留一张正弦占着位置）
        if let Some(src) = o.sample.as_ref().filter(|s| s.play && !s.wav.trim().is_empty()) {
            let file = path.parent().unwrap_or(Path::new(".")).join(&*crate::plugin::expand_home(src.wav.trim()));
            let data = load_sample(&file).map_err(|e| format!("'{origin}': osc[{i}]: {e}"))?;
            deps.push((file.clone(), stamp(&file)));
            if !(0.0..=1.0).contains(&src.start)
                || !(0.0..=1.0).contains(&src.loop_start)
                || !(0.0..=1.0).contains(&src.loop_end)
                || src.loop_end <= src.loop_start
                || !(0.0..=1.0).contains(&src.end)
                || src.end <= src.start
            {
                return Err(format!(
                    "'{origin}': osc[{i}].sample: start, end and the loop are places 0 … 1 (the loop inside start … end), each end after its start"
                ));
            }
            if !SAMPLE_MODES.contains(&src.mode.as_str())
                || !(0.0..=0.5).contains(&src.loop_fade)
                || !(5.0..=1000.0).contains(&src.grain_ms)
                || !(-8.0..=8.0).contains(&src.speed)
                || !(0.0..=1.0).contains(&src.spray)
            {
                return Err(format!(
                    "'{origin}': osc[{i}].sample: mode is one of {}; loop_fade 0 … 0.5, grain_ms 5 … 1000, speed -8 … 8, spray 0 … 1",
                    SAMPLE_MODES.join(", ")
                ));
            }
            samples.push(Some(data));
            if tables.is_empty() {
                tables.push(build_table(&Value::String("sine".into()), Path::new(".")).map_err(|e| format!("'{origin}': {e}"))?);
            }
            osc_table.push(names.iter().position(|n| **n == o.table).unwrap_or(0));
            if o.unison.voices == 0 || o.unison.voices > MAX_UNISON {
                return Err(format!("'{origin}': osc[{i}].unison.voices must be 1 … {MAX_UNISON}"));
            }
            continue;
        }
        samples.push(None);
        let at = names.iter().position(|n| **n == o.table).ok_or_else(|| {
            format!("'{origin}': osc[{i}].table '{}' is not in `tables` ({})", o.table, names.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", "))
        })?;
        osc_table.push(at);
        if !o.drift.is_off() {
            let wrong = |e: String| format!("'{origin}': osc[{i}].drift.{e}");
            o.drift.check().map_err(wrong)?;
            let key = |spec: &Value, t: Option<&TableData>| format!("{spec}|{:?}|{}", t.and_then(|t| t.path.as_deref()), t.map_or("", |t| t.stamp.as_str()));
            let own = tables[at];
            sheets[i].push(crate::drift::sheet(key(&patch.tables[&o.table], Some(own)), || Ok(own.table.clone())).map_err(wrong)?);
            for spec in &o.drift.tables {
                // 库里的要看看文件变没变；写在这里的，字一样就是同一张
                let lib = spec.as_str().is_some_and(|s| s.trim().starts_with("yinse:"));
                let made = if lib { Some(build_table(spec, Path::new(".")).map_err(|e| wrong(format!("tables: {e}")))?) } else { None };
                if let Some(p) = made.and_then(|t| t.path.as_ref()) {
                    deps.push((p.clone(), stamp(p)));
                }
                let table = || made.map_or_else(|| build_table(spec, Path::new(".")), Ok).map(|t| t.table.clone());
                sheets[i].push(crate::drift::sheet(key(spec, made), table).map_err(|e| wrong(format!("tables: {e}")))?);
            }
        }
        if !WARPS.contains(&o.warp.mode.as_str()) {
            return Err(format!("'{origin}': osc[{i}].warp.mode '{}' (there are: {})", o.warp.mode, WARPS[1..].join(", ")));
        }
        if o.unison.voices == 0 || o.unison.voices > MAX_UNISON {
            return Err(format!("'{origin}': osc[{i}].unison.voices must be 1 … {MAX_UNISON}"));
        }
    }
    for (i, s) in patch.osc.iter().enumerate().filter_map(|(i, o)| Some((i, o.snap.as_ref()?))) {
        if s.notes.is_empty() || s.notes.iter().chain(&s.root).any(|n| *n > 11) {
            return Err(format!("'{origin}': osc[{i}].snap: notes is a list of semitones above the root (0 … 11), at least one; root is 0 (C) … 11 (B), or left out: the key played"));
        }
    }
    if !FILTERS.contains(&patch.filter.model.as_str()) {
        return Err(format!("'{origin}': filter.model '{}' (there are: {})", patch.filter.model, FILTERS.join(", ")));
    }
    if patch.lfo.len() > MAX_LFO || patch.macros.len() > 4 {
        return Err(format!("'{origin}': at most {MAX_LFO} LFOs and four macros"));
    }
    for (i, l) in patch.lfo.iter().enumerate() {
        match &l.shape {
            Shape::Name(n) if !LFO_SHAPES.contains(&n.as_str()) => {
                return Err(format!("'{origin}': lfo[{i}].shape '{n}' ({}, or a list of [x, y] points)", LFO_SHAPES.join(", ")));
            }
            // 那条路先算好：响起来以后再算就断了
            Shape::Name(n) if n == "chaos" => {
                crate::drift::chaos(0.0);
            }
            Shape::Points(p) if p.len() < 2 || p.windows(2).any(|w| w[1][0] < w[0][0]) || p.iter().any(|q| !(0.0..=1.0).contains(&q[0])) => {
                return Err(format!("'{origin}': lfo[{i}].shape: two or more [x, y] points with x rising from 0 to 1"));
            }
            _ => {}
        }
    }
    let mut mods = Vec::new();
    let mut fx_mods = Vec::new();
    for (i, m) in patch.mods.iter().enumerate() {
        let s = Source::parse(&m.source, &patch).ok_or_else(|| format!("'{origin}': mod[{i}].source '{}' (there are: {})", m.source, SOURCES))?;
        let via = match m.via.as_deref().filter(|v| !v.is_empty()) {
            Some(v) => Some(Source::parse(v, &patch).ok_or_else(|| format!("'{origin}': mod[{i}].via '{v}' (there are: {SOURCES})"))?),
            None => None,
        };
        if !(-1.0..=1.0).contains(&m.curve) {
            return Err(format!("'{origin}': mod[{i}].curve is -1 … 1 (0 = straight)"));
        }
        let wire = Wire { source: s, via, amount: m.amount, curve: m.curve };
        // 不分哪个音的东西，只有不分哪个音的来源管得了
        let shared = |s: &Source| matches!(s, Source::Macro(_) | Source::Lfo(_) | Source::Wheel | Source::Pressure);
        let shared = shared(&s) && via.as_ref().is_none_or(shared);
        // 目标是效果器的参数：`effects1.mix`（这一层的第一个）、`common1.…`（公共的）、`aux1.…`（辅助的）。效果器在所有的音后面，
        // 所以只有不分哪个音的来源管得了它：宏、LFO（照不重新起的那样走）、调制轮
        // 四角的点（`vector.x`）也是整件乐器的，一样
        if let Some(axis) = m.target.strip_prefix("vector.") {
            if !["x", "y", "depth"].contains(&axis) {
                return Err(format!("'{origin}': mod[{i}].target '{}': vector.x, vector.y or vector.depth", m.target));
            }
            if !shared {
                return Err(format!(
                    "'{origin}': mod[{i}]: the point between the corners is shared by all the notes, so only a macro, an LFO, the wheel or the pressure can move it (not '{}')",
                    m.source
                ));
            }
            fx_mods.push((wire, VECTOR, 0, axis.to_string()));
            continue;
        }
        if let Some((chain, rest)) = [("effects", 0u8), ("common", 1), ("aux", 2)].iter().find_map(|(p, c)| m.target.strip_prefix(p).map(|r| (*c, r))) {
            let (n, param) = rest.split_once('.').ok_or_else(|| format!("'{origin}': mod[{i}].target '{}': write effects1.<parameter>", m.target))?;
            let index =
                n.parse::<usize>().ok().filter(|n| *n >= 1).ok_or_else(|| format!("'{origin}': mod[{i}].target '{}': effects are counted from 1", m.target))?
                    - 1;
            if !shared {
                return Err(format!(
                    "'{origin}': mod[{i}]: an effect comes after all the notes, so only a macro, an LFO, the wheel or the pressure can move it (not '{}')",
                    m.source
                ));
            }
            if chain == 0 {
                let e = patch
                    .effects
                    .get(index)
                    .ok_or_else(|| format!("'{origin}': mod[{i}].target '{}': this layer has {} effect(s)", m.target, patch.effects.len()))?;
                let kind = e.effect.type_name();
                if !muser_core::effect_spec(kind).is_some_and(|sp| sp.params.iter().any(|p| p.name == param)) {
                    let names: Vec<&str> = muser_core::effect_spec(kind).map(|sp| sp.params.iter().map(|p| p.name).collect()).unwrap_or_default();
                    return Err(format!("'{origin}': mod[{i}].target '{}': {kind} has no '{param}' (it has: {})", m.target, names.join(", ")));
                }
            }
            fx_mods.push((wire, chain, index, param.to_string()));
            continue;
        }
        let t = Target::parse(&m.target, patch.osc.len()).ok_or_else(|| format!("'{origin}': mod[{i}].target '{}' (there are: {})", m.target, TARGETS))?;
        mods.push((wire, t));
    }
    // 谁被别的振荡器拿去用了（调频、调幅、环形调制、同步，或者调制矩阵里往这些量上加东西）
    let mut needed = vec![false; n_osc];
    for (j, o) in patch.osc.iter().enumerate() {
        let moved = mods.iter().any(|(_, t)| matches!(t, Target::Fm(k) | Target::Ring(k) | Target::Join(k) if *k == j));
        if let Some(i) = from[j].filter(|_| o.fm > 0.0 || o.am > 0.0 || o.ring > 0.0 || o.sync || o.join.amount > 0.0 || moved) {
            needed[i] = true;
        }
    }
    Ok(Loaded { patch, tables, osc_table, samples, blends, sheets, mods, from, needed, fx_mods, path: path.to_path_buf(), deps })
}

pub const WARPS: &[&str] = &["", "sync", "bend", "squeeze", "mirror", "quantize", "asym"];
pub const FILTERS: &[&str] = &["off", "lp12", "lp24", "hp12", "hp24", "bp12", "notch"];
const SOURCES: &str = "env2, env3 (env4 … env6 once they are written in `env`), lfo1 … lfo12 (as many as there are), velocity, key, wheel, bend (the pitch wheel), pressure (aftertouch), random, macro1 … macro4 (or a macro's name)";
const TARGETS: &str = "osc1.position, osc1.warp, osc1.level, osc1.pitch, osc1.pan, osc1.detune, osc1.fm, osc1.ring, osc1.join, osc1.spread (how far apart its unison voices sit), osc1.phase (cycles; heard against another oscillator), osc1.stereo (left and right that many cycles apart), osc1.layer and osc1.drift (tables stacked with `drift`: which one, how far it wanders), osc1.mix (a blend: 0 all a, 1 all b) (and osc2.… to osc4.…), pitch, filter.cutoff, filter.resonance, sub.level, noise.level, level, width (-1 mono, 0 as it is, 1 twice as wide); vector.x, vector.y, vector.depth (from a macro, an LFO, the wheel or the pressure); \
    an effect's parameter: effects1.mix (this layer's first effect), common1.…, aux1.… (from the same)";

/// 一张波表怎么来：库里的一张（`"yinse:wavetable/<作者>/<名字>"`）、一个 wav（`{ "wav": … }`），或者一份文字的描述
///（帧、式子、两张表合成一张——见 [`crate::wavetable_make`]）。
pub fn build_table(spec: &Value, dir: &Path) -> Result<&'static TableData, String> {
    match spec {
        Value::String(s) if s.trim().starts_with("yinse:") => return wavetable_of(s, dir),
        Value::Object(o) if o.contains_key("wav") => {
            let file = o["wav"].as_str().ok_or("wav: a file name")?;
            return load_wavetable(&dir.join(&*crate::plugin::expand_home(file)), o.get("frame").and_then(Value::as_u64).map(|n| n as usize));
        }
        _ => {}
    }
    let mut frames = crate::wavetable_make::frames(spec, dir)?;
    level(&mut frames);
    let table = Wavetable::new(&frames).map_err(|e| format!("{e:?}"))?;
    Ok(Box::leak(Box::new(TableData { table: Arc::new(table), path: None, stamp: String::new() })))
}

/// 给页面画一张表：最多 `max_frames` 帧（匀着取），每帧 `points` 个点。
pub fn table_shape(spec: &Value, dir: &Path, points: usize, max_frames: usize) -> Result<Vec<Vec<f32>>, String> {
    let table = &build_table(spec, dir)?.table;
    let n = table.num_frames().clamp(1, max_frames.max(1));
    Ok((0..n)
        .map(|f| {
            let position = if n == 1 { 0.0 } else { f as f64 / (n - 1) as f64 };
            (0..points).map(|i| ((table.read(0, position, i as f64 / points as f64) * 1000.0).round() / 1000.0) as f32).collect()
        })
        .collect())
}

/// 一件音色读好以后各样东西的值（没写的都是默认值）：编辑页用。带层的只给第一层的。
pub fn patch_value(inst: &Instrument) -> Value {
    serde_json::to_value(&inst.layers[0].loaded.patch).unwrap_or(Value::Null)
}

/// 同上，每层一份。
pub fn layer_values(inst: &Instrument) -> Vec<Value> {
    inst.layers.iter().map(|l| serde_json::to_value(&l.loaded.patch).unwrap_or(Value::Null)).collect()
}

// —— 调制 ——

#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Env(usize),
    Lfo(usize),
    Velocity,
    Key,
    Wheel,
    Bend,
    Pressure,
    Random,
    Macro(usize),
}

/// 一条调制：谁、经过谁、多少、多弯。
#[derive(Clone, Copy, Debug)]
struct Wire {
    source: Source,
    via: Option<Source>,
    amount: f64,
    curve: f64,
}

impl Wire {
    /// `get` 给出一个来源现在的值；`motion` 是大旋钮"动静"把 LFO 放大几倍。
    fn value(&self, motion: f64, get: impl Fn(Source) -> f64) -> f64 {
        let mut x = get(self.source);
        // 正负两边对称地弯；过了 1 的（按八度算的 `key`）照直走
        if self.curve != 0.0 && x.abs() < 1.0 {
            x = x.signum() * x.abs().powf(8f64.powf(self.curve));
        }
        let lfo = matches!(self.source, Source::Lfo(_)) || matches!(self.via, Some(Source::Lfo(_)));
        x * self.via.map_or(1.0, get) * self.amount * if lfo { motion } else { 1.0 }
    }
}

impl Source {
    fn parse(s: &str, patch: &SynthPatch) -> Option<Self> {
        let num = |pre: &str, max: usize| s.strip_prefix(pre)?.parse::<usize>().ok().filter(|n| (1..=max).contains(n)).map(|n| n - 1);
        Some(match s {
            "env2" => Self::Env(1),
            "env3" => Self::Env(2),
            "velocity" => Self::Velocity,
            "key" => Self::Key,
            "wheel" => Self::Wheel,
            "bend" => Self::Bend,
            "env4" if patch.env.env4.is_some() => Self::Env(3),
            "env5" if patch.env.env5.is_some() => Self::Env(4),
            "env6" if patch.env.env6.is_some() => Self::Env(5),
            "pressure" => Self::Pressure,
            "random" => Self::Random,
            _ => {
                if let Some(i) = num("lfo", patch.lfo.len()) {
                    Self::Lfo(i)
                } else if let Some(i) = num("macro", 4) {
                    Self::Macro(i)
                } else {
                    Self::Macro(patch.macros.iter().position(|m| !m.name.is_empty() && m.name == s)?)
                }
            }
        })
    }
}

/// 调制加出来的量放在哪一格：每个振荡器的十样各占 [`MAX_OSC`] 格，总的几样在后面。
const A_POS: usize = 0;
const A_WARP: usize = MAX_OSC;
const A_LEVEL: usize = 2 * MAX_OSC;
const A_PITCH: usize = 3 * MAX_OSC;
const A_PAN: usize = 4 * MAX_OSC;
const A_DETUNE: usize = 5 * MAX_OSC;
const A_FM: usize = 6 * MAX_OSC;
const A_RING: usize = 7 * MAX_OSC;
const A_MIX: usize = 8 * MAX_OSC;
const A_JOIN: usize = 9 * MAX_OSC;
const A_LAYER: usize = 10 * MAX_OSC;
const A_DRIFT: usize = 11 * MAX_OSC;
const A_SPREAD: usize = 12 * MAX_OSC;
const A_PHASE: usize = 13 * MAX_OSC;
const A_STEREO: usize = 14 * MAX_OSC;
const A_ALL: usize = 15 * MAX_OSC;
/// 调制里除了 `effects`（0）、`common`（1）、`aux`（2）以外的一串：四角的点。
const VECTOR: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Position(usize),
    WarpAmount(usize),
    OscLevel(usize),
    OscPitch(usize),
    OscPan(usize),
    Detune(usize),
    Fm(usize),
    Ring(usize),
    Mix(usize),
    Join(usize),
    Layer(usize),
    Drift(usize),
    Spread(usize),
    Phase(usize),
    Stereo(usize),
    Pitch,
    Cutoff,
    Resonance,
    SubLevel,
    NoiseLevel,
    Level,
    Width,
}

impl Target {
    /// 加出来的量放在哪一格。
    fn slot(self) -> usize {
        match self {
            Self::Position(i) => A_POS + i,
            Self::WarpAmount(i) => A_WARP + i,
            Self::OscLevel(i) => A_LEVEL + i,
            Self::OscPitch(i) => A_PITCH + i,
            Self::OscPan(i) => A_PAN + i,
            Self::Detune(i) => A_DETUNE + i,
            Self::Fm(i) => A_FM + i,
            Self::Ring(i) => A_RING + i,
            Self::Mix(i) => A_MIX + i,
            Self::Join(i) => A_JOIN + i,
            Self::Layer(i) => A_LAYER + i,
            Self::Drift(i) => A_DRIFT + i,
            Self::Spread(i) => A_SPREAD + i,
            Self::Phase(i) => A_PHASE + i,
            Self::Stereo(i) => A_STEREO + i,
            Self::Pitch => A_ALL,
            Self::Cutoff => A_ALL + 1,
            Self::Resonance => A_ALL + 2,
            Self::SubLevel => A_ALL + 3,
            Self::NoiseLevel => A_ALL + 4,
            Self::Level => A_ALL + 5,
            Self::Width => A_ALL + 6,
        }
    }
    fn parse(s: &str, oscs: usize) -> Option<Self> {
        if let Some((o, what)) = s.split_once('.') {
            let i = o.strip_prefix("osc").and_then(|n| n.parse::<usize>().ok()).filter(|n| (1..=oscs).contains(n)).map(|n| n - 1);
            return Some(match (i, o, what) {
                (Some(i), _, "position") => Self::Position(i),
                (Some(i), _, "warp") => Self::WarpAmount(i),
                (Some(i), _, "level") => Self::OscLevel(i),
                (Some(i), _, "pitch") => Self::OscPitch(i),
                (Some(i), _, "pan") => Self::OscPan(i),
                (Some(i), _, "detune") => Self::Detune(i),
                (Some(i), _, "fm") => Self::Fm(i),
                (Some(i), _, "ring") => Self::Ring(i),
                (Some(i), _, "mix") => Self::Mix(i),
                (Some(i), _, "join") => Self::Join(i),
                (Some(i), _, "layer") => Self::Layer(i),
                (Some(i), _, "drift") => Self::Drift(i),
                (Some(i), _, "spread") => Self::Spread(i),
                (Some(i), _, "phase") => Self::Phase(i),
                (Some(i), _, "stereo") => Self::Stereo(i),
                (None, "filter", "cutoff") => Self::Cutoff,
                (None, "filter", "resonance") => Self::Resonance,
                (None, "sub", "level") => Self::SubLevel,
                (None, "noise", "level") => Self::NoiseLevel,
                _ => return None,
            });
        }
        match s {
            "pitch" => Some(Self::Pitch),
            "level" => Some(Self::Level),
            "width" => Some(Self::Width),
            _ => None,
        }
    }
}

/// 可调的参数（`instrument_params`，也能自动化）：四个宏，和几个常用的总量。
#[derive(Clone, Copy)]
pub struct SynthParams {
    pub macros: [f64; 4],
    /// 截止频率乘多少、共振加多少、两个振荡器的位置各加多少、总音量（dB）、滑音（秒，负数 = 用音色里的）。
    pub cutoff: f64,
    pub resonance: f64,
    pub position: [f64; MAX_OSC],
    pub level_db: f64,
    pub glide: f64,
    /// 六个大旋钮（见 [`PLAY`]）：亮度、起音、收尾、动静、宽度、空间。
    pub play: [f64; 6],
    /// 这一层分多少去辅助效果器（负的 = 用音色文件里的）。
    pub send: f64,
    /// 四角的点：横、竖、走多远，各加多少（整件乐器一个点，看第一层的）。
    pub vector: [f64; 3],
    /// 谱子里推的调制轮、按的力（0…1）：加在真的轮子、触后上。
    pub touch: [f64; 2],
    /// 工程里给振荡器另换的波表（`table1` … `table4`）。
    pub tables: [Option<&'static TableData>; MAX_OSC],
}

impl SynthParams {
    pub fn of(loaded: &Loaded) -> Self {
        let mut macros = [0.0; 4];
        for (i, m) in loaded.patch.macros.iter().enumerate() {
            macros[i] = m.value;
        }
        let mut play = [0.0; 6];
        for (i, (name, lo, hi, _)) in PLAY.iter().enumerate() {
            play[i] = loaded.patch.play.get(*name).copied().unwrap_or(0.0).clamp(*lo, *hi);
        }
        Self {
            macros,
            cutoff: 1.0,
            resonance: 0.0,
            position: [0.0; MAX_OSC],
            level_db: 0.0,
            glide: -1.0,
            play,
            send: -1.0,
            vector: [0.0; 3],
            touch: [0.0; 2],
            tables: [None; MAX_OSC],
        }
    }
}

/// 音色的用途：选音色的时候按它分。
pub const KINDS: &[&str] = &["pad", "keys", "bass", "lead", "pluck", "bell", "fx"];

/// 六个大旋钮：每件波表合成器都有，意思都一样，0 是音色本来的样子。给不想（不必）知道里面怎么接的人和 AI 用。
pub const PLAY: &[(&str, f64, f64, &str)] = &[
    ("bright", -1.0, 1.0, "Brightness: moves the filter up to three octaves up (1) or down (-1). 0 = as designed"),
    ("attack", -1.0, 1.0, "How the note begins: -1 at once (30 times faster), 1 a slow swell (30 times slower). 0 = as designed"),
    ("release", -1.0, 1.0, "How long it rings: the decay and the release of the level, up to 8 times shorter (-1) or longer (1). 0 = as designed"),
    ("motion", -1.0, 1.0, "How much the sound moves by itself (everything the LFOs do): -1 still, 0 as designed, 1 twice as much"),
    ("width", -1.0, 1.0, "Stereo width: -1 mono, 0 as designed, 1 twice as wide"),
    ("space", 0.0, 1.0, "Room around it: a hall added behind the sound (0 none, 0.3 some, 1 far away). The instrument's own effects stay as they are"),
];

/// 工程里给第几个振荡器换波表的参数名。
pub const TABLE_PARAMS: [&str; MAX_OSC] = ["table1", "table2", "table3", "table4"];

/// 参数表：(名字, 最小, 最大, 说明)。宏的名字另外是音色文件里起的。
pub const PARAMS: &[(&str, f64, f64, &str)] = &[
    ("macro1", 0.0, 1.0, "Macro 1 (what it moves is set in the instrument's file; it may also be written by its name)"),
    ("macro2", 0.0, 1.0, "Macro 2"),
    ("macro3", 0.0, 1.0, "Macro 3"),
    ("macro4", 0.0, 1.0, "Macro 4"),
    ("cutoff", 0.05, 8.0, "Filter cutoff, as a multiple of the instrument's own (0.5 = an octave darker)"),
    ("resonance", -1.0, 1.0, "Added to the filter's resonance"),
    ("position1", -1.0, 1.0, "Added to oscillator 1's wavetable position (0 … 1 is the whole table)"),
    ("position2", -1.0, 1.0, "Added to oscillator 2's wavetable position"),
    ("position3", -1.0, 1.0, "Added to oscillator 3's wavetable position"),
    ("position4", -1.0, 1.0, "Added to oscillator 4's wavetable position"),
    ("level_db", -24.0, 12.0, "Level"),
    ("glide", -1.0, 2.0, "Glide time in seconds (mono instruments); -1 keeps the instrument's own"),
    ("send", -1.0, 1.0, "How much of this layer goes to the instrument's aux effects (0 … 1; `2.send` for one layer); -1 keeps the instrument's own"),
    ("vector_x", -1.0, 1.0, "Moves the point between the corners (`vector`) right (1) or left (-1), added to where the instrument puts it"),
    ("vector_y", -1.0, 1.0, "The same, down (1) or up (-1)"),
    ("vector_depth", -1.0, 1.0, "Added to how far the point travels by itself; -1 stops it, and vector_x / vector_y alone say where it is"),
    ("wheel", 0.0, 1.0, "The modulation wheel, drawn instead of turned (does what the instrument's file wires to `wheel`)"),
    ("pressure", 0.0, 1.0, "Pressing harder into the held keys (aftertouch), drawn: does what the file wires to `pressure`"),
];

impl SynthParams {
    pub(crate) fn slot(&mut self, loaded: &Loaded, name: &str) -> Option<(&mut f64, f64, f64)> {
        if let Some(i) = loaded.patch.macros.iter().position(|m| !m.name.is_empty() && m.name == name) {
            return Some((&mut self.macros[i], 0.0, 1.0));
        }
        if let Some(i) = PLAY.iter().position(|p| p.0 == name) {
            return Some((&mut self.play[i], PLAY[i].1, PLAY[i].2));
        }
        let (_, lo, hi, _) = *PARAMS.iter().find(|p| p.0 == name)?;
        Some((
            match name {
                "macro1" => &mut self.macros[0],
                "macro2" => &mut self.macros[1],
                "macro3" => &mut self.macros[2],
                "macro4" => &mut self.macros[3],
                "cutoff" => &mut self.cutoff,
                "resonance" => &mut self.resonance,
                "position1" => &mut self.position[0],
                "position2" => &mut self.position[1],
                "position3" => &mut self.position[2],
                "position4" => &mut self.position[3],
                "level_db" => &mut self.level_db,
                "send" => &mut self.send,
                "vector_x" => &mut self.vector[0],
                "vector_y" => &mut self.vector[1],
                "vector_depth" => &mut self.vector[2],
                "wheel" => &mut self.touch[0],
                "pressure" => &mut self.touch[1],
                _ => &mut self.glide,
            },
            lo,
            hi,
        ))
    }

    /// 音量包络，算上大旋钮的起音、收尾。
    fn amp_env(&self, p: &SynthPatch) -> Env {
        let e = p.env.amp.clone();
        if self.play[1] == 0.0 && self.play[2] == 0.0 {
            return e;
        }
        let (a, r) = (30f64.powf(self.play[1]), 8f64.powf(self.play[2]));
        // 起音拉长有个头（两秒半，本来就比这长的不动）：不然慢的铺底拧到头要半分钟才响
        Env { attack: (e.attack * a).min(e.attack.max(2.5)), decay: e.decay * r, release: e.release * r, ..e }
    }

    pub fn apply(&mut self, loaded: &Loaded, params: &muser_core::InstrumentParams) -> Result<(), String> {
        for (k, v) in params.iter().filter(|(k, _)| !k.starts_with('@')) {
            // 换波表：`"table1": "yinse:wavetable/…"`（或一个 wav 的路径）
            if let Some(i) = TABLE_PARAMS.iter().position(|n| n == k) {
                let spec = v.as_str().ok_or_else(|| format!("parameter '{k}' is a wavetable: \"yinse:wavetable/<owner>/<name>\" or the path of a wav file"))?;
                if i >= loaded.patch.osc.len() {
                    return Err(format!("parameter '{k}': this instrument has {} oscillator(s)", loaded.patch.osc.len()));
                }
                self.tables[i] = Some(wavetable_of(spec, Path::new(".")).map_err(|e| format!("parameter '{k}': {e}"))?);
                continue;
            }
            let x = v.as_f64().ok_or_else(|| format!("parameter '{k}' must be a number"))?;
            let names = || {
                PLAY.iter()
                    .chain(PARAMS.iter())
                    .map(|p| p.0.to_string())
                    .chain(TABLE_PARAMS.iter().map(|s| (*s).to_string()))
                    .chain(loaded.patch.macros.iter().filter(|m| !m.name.is_empty()).map(|m| m.name.clone()))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let (slot, lo, hi) = self.slot(loaded, k).ok_or_else(|| format!("unknown parameter '{k}' (this instrument takes: {})", names()))?;
            if x < lo || x > hi {
                return Err(format!("parameter '{k}' = {x} is out of range ({lo} – {hi})"));
            }
            *slot = x;
        }
        Ok(())
    }
}

// —— 发声 ——

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Idle,
    Attack,
    Hold,
    Decay,
    Release,
}

#[derive(Clone, Copy)]
struct EnvState {
    stage: Stage,
    level: f64,
    t: f64,
    from: f64,
    /// 松开的那一刻走到哪儿了（紧接着又按下的话接回去）。
    before: (Stage, f64),
}

impl EnvState {
    const OFF: Self = Self { stage: Stage::Idle, level: 0.0, t: 0.0, from: 0.0, before: (Stage::Idle, 0.0) };
    fn gate(&mut self, on: bool) {
        if !on {
            self.before = (self.stage, self.t);
        }
        (self.stage, self.t, self.from) = (if on { Stage::Attack } else { Stage::Release }, 0.0, self.level);
    }
    /// 往前走 dt 秒。
    fn step(&mut self, e: &Env, dt: f64) -> f64 {
        let bow = |x: f64| if e.curve.abs() < 1e-3 { x } else { (1.0 - (-e.curve * x).exp()) / (1.0 - (-e.curve).exp()) };
        self.t += dt;
        match self.stage {
            Stage::Idle => self.level = 0.0,
            Stage::Attack => {
                let x = if e.attack <= 1e-5 { 1.0 } else { (self.t / e.attack).min(1.0) };
                self.level = self.from + (1.0 - self.from) * x;
                if x >= 1.0 {
                    (self.stage, self.t) = (if e.hold > 0.0 { Stage::Hold } else { Stage::Decay }, 0.0);
                }
            }
            Stage::Hold => {
                self.level = 1.0;
                if self.t >= e.hold {
                    (self.stage, self.t) = (Stage::Decay, 0.0);
                }
            }
            Stage::Decay => {
                let x = if e.decay <= 1e-5 { 1.0 } else { (self.t / e.decay).min(1.0) };
                self.level = 1.0 + (e.sustain - 1.0) * bow(x);
            }
            Stage::Release => {
                let x = if e.release <= 1e-5 { 1.0 } else { (self.t / e.release).min(1.0) };
                self.level = self.from * (1.0 - bow(x));
                if x >= 1.0 {
                    (self.stage, self.level) = (Stage::Idle, 0.0);
                }
            }
        }
        self.level
    }
}

/// 零延迟的状态变量滤波器（一节 12 dB）。
#[derive(Clone, Copy, Default)]
struct Svf {
    s1: f64,
    s2: f64,
}

impl Svf {
    /// 返回（低通、带通、高通）。g = tan(π·fc/fs)，k = 1/Q。
    #[inline]
    fn tick(&mut self, x: f64, g: f64, k: f64) -> (f64, f64, f64) {
        let hp = (x - (k + g) * self.s1 - self.s2) / (1.0 + g * (g + k));
        let bp = g * hp + self.s1;
        let lp = g * bp + self.s2;
        self.s1 = g * hp + bp;
        self.s2 = g * bp + lp;
        (lp, bp, hp)
    }
}

#[derive(Clone)]
struct OscState {
    phase: [f64; MAX_UNISON],
    /// 每个齐奏声部：音高偏多少（-1…1 乘 detune）、左右的增益。
    offset: [f64; MAX_UNISON],
    gain: [(f64, f64); MAX_UNISON],
    /// 每个齐奏声部站在哪（-1…1）、多响，和现在的 gain 是照散多开算的。
    seat: [(f64, f64); MAX_UNISON],
    spread: f64,
    /// 相位挪开多少、左右差多少（圈）：这一段从多少走到多少。
    shift: (f64, f64),
    stereo: (f64, f64),
    /// 这一段调制里用的量。
    inc: [f64; MAX_UNISON],
    level_idx: usize,
    position: f64,
    warp: f64,
    level: f64,
    pan: (f64, f64),
    fm: f64,
    ring: f64,
    /// 第一个声部这个样本转完了一圈：过了圈头多少（0…1 个样本）。给同步到它的那个振荡器看。
    wrapped: Option<f64>,
    /// 放录音的时候：每个齐奏声部读到录音的第几个样本了（粒子的时候是"现在走到录音的哪儿"）。
    spos: [f64; MAX_UNISON],
    /// 来回放：现在往前（1）还是往回（-1）。
    sdir: [f64; MAX_UNISON],
    /// 粒子：每个齐奏声部两粒，各自走到一粒的几成、读到哪。
    gph: [[f64; 2]; MAX_UNISON],
    grd: [[f64; 2]; MAX_UNISON],
    grng: u32,
    /// 放混合的时候：现在的周期、噪声，和弹的音（Hz）。
    blend: Option<Box<BlendState>>,
    hz: f64,
    /// 合并走到多深；上一个样本的自己（左、右、单声道）和另一个；去直流的滤波器。
    join: f64,
    join_a: [f64; 3],
    join_b: f64,
    join_dc: [(f64, f64); 3],
    /// 叠着几张波表的时候：飘到哪了。
    drift: Option<Box<DriftState>>,
}

/// 接起来的几段（[`Splice`]）之间的淡入淡出：一个声部一份，等功率。
#[derive(Clone, Copy)]
struct Fade {
    gain: f64,
    from: f64,
    out: bool,
    /// 走到几成（0…1）、一共几秒。
    at: f64,
    seconds: f64,
}

impl Fade {
    const OPEN: Self = Self { gain: 1.0, from: 1.0, out: false, at: 1.0, seconds: 0.0 };
    /// 从现在的音量起，往 1（或者往 0）走。
    fn toward(&mut self, out: bool, seconds: f64) {
        *self = Self { gain: self.gain, from: self.gain, out, at: 0.0, seconds };
    }
    fn step(&mut self, dt: f64) -> f64 {
        if self.at < 1.0 {
            self.at = if self.seconds > dt { (self.at + dt / self.seconds).min(1.0) } else { 1.0 };
            let (rise, fall) = (self.at * PI / 2.0).sin_cos();
            self.gain = if self.at >= 1.0 {
                f64::from(!self.out)
            } else if self.out {
                self.from * fall
            } else {
                self.from + (1.0 - self.from) * rise
            };
        }
        self.gain
    }
    fn done(&self) -> bool {
        self.out && self.at >= 1.0
    }
}

struct Voice {
    key: Option<u8>,
    channel: u8,
    held: bool,
    order: u64,
    fade: Fade,
    /// 现在的音高（MIDI 音，滑音时在走）、要去的音高。
    pitch: f64,
    target: f64,
    velocity: f64,
    random: f64,
    /// 这个键自己的触后：现在按多重，和跟过去的。
    pressed: f64,
    press: f64,
    envs: [EnvState; MAX_ENV],
    lfo_phase: [f64; MAX_LFO],
    lfo_age: f64,
    /// 松开键以后过了几秒（紧接着的下一个音算连着的）。
    since_off: f64,
    osc: Vec<OscState>,
    sub_phase: f64,
    filt: [[Svf; 2]; 2],
    pink: [f64; 3],
    rng: Rng,
    /// 这一段调制里用的量。
    sub_inc: f64,
    sub_level: f64,
    noise_level: f64,
    g: f64,
    k: f64,
    amp: f64,
    amp_prev: f64,
    /// 这个音两边的差放大几倍（`width`）：这一段从多少走到多少。
    width: (f64, f64),
    last: [f64; MAX_OSC],
    /// 这一段的调制、LFO（走到一圈的几成、现在的值）：给编辑页看的（[`Motion`]）。
    add: [f64; A_ALL + 8],
    lfo_now: [(f64, f64); MAX_LFO],
}

impl Voice {
    fn sounding(&self) -> bool {
        self.envs[0].stage != Stage::Idle
    }
}

/// 第 `n` 圈的骰子（0…1）：同一个 `seed` 每次都一样，所以不用记着走到哪了。
fn dice(seed: u64, n: u64) -> f64 {
    let mut x = seed ^ n.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((x ^ (x >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

/// 一圈里 LFO 的值（0…1）。随机的那几种还要知道是第几圈（`round`）、谁的（`seed`）。
fn lfo_value(shape: &Shape, p: f64, round: f64, seed: u64) -> f64 {
    let at = |k: u64| dice(seed, round as u64 + k);
    match shape {
        Shape::Name(n) => match n.as_str() {
            "wander" => at(0) + (at(1) - at(0)) * p * p * (3.0 - 2.0 * p),
            "step" => at(0),
            "chaos" => crate::drift::chaos(round + p + 1000.0 * dice(seed, 0)),
            "triangle" => 1.0 - (2.0 * p - 1.0).abs(),
            "saw_up" => p,
            "saw_down" => 1.0 - p,
            "square" => f64::from(p < 0.5),
            _ => 0.5 - 0.5 * (TAU * p).cos(),
        },
        Shape::Points(pts) => {
            let i = pts.partition_point(|q| q[0] <= p);
            match (i.checked_sub(1).map(|k| pts[k]), pts.get(i)) {
                (Some(a), Some(b)) if b[0] > a[0] => a[1] + (b[1] - a[1]) * (p - a[0]) / (b[0] - a[0]),
                (Some(a), _) => a[1],
                (None, Some(b)) => b[1],
                (None, None) => 0.0,
            }
        }
    }
}

/// 扭曲读表的相位（p 在 0…1）。返回新的相位和这个样本的增益（挤压模式里一圈的后半段没有声音）。
#[inline]
fn warp_phase(mode: u8, amount: f64, p: f64) -> (f64, f64) {
    match mode {
        // 硬同步：一圈里把表读 1…8 遍，圈尾有断口的时候用一个很短的窗压下去（不然断口是一声"咔"）
        1 => {
            let ratio = 1.0 + 7.0 * amount;
            let q = p * ratio;
            // 断口有多大：读的遍数离整数多远（正好整数遍时圈尾接得上，不用压）
            let gap = (20.0 * (ratio - ratio.round()).abs()).min(1.0);
            (q.fract(), if p > 0.97 { 1.0 - gap * (1.0 - (1.0 - p) / 0.03) } else { 1.0 })
        }
        // 弯曲：前半圈读得快、后半圈读得慢（amount 0.5 是不弯；往两边各弯）
        2 => {
            let e = 4f64.powf(2.0 * amount - 1.0);
            (p.powf(e), 1.0)
        }
        // 挤压：整张表挤在一圈的前一段里，后面是静的（像改脉宽）
        3 => {
            let w = 1.0 - 0.9 * amount;
            if p < w {
                (p / w, 1.0)
            } else {
                (0.0, 0.0)
            }
        }
        // 镜像：读到中间往回读
        4 => {
            let q = p * (1.0 + amount);
            (if q > 1.0 { 2.0 - q } else { q }.clamp(0.0, 1.0), 1.0)
        }
        // 量化：相位一格一格走（台阶状，数码味）
        5 => {
            let steps = (256.0 * (1.0 - amount).powi(3)).max(2.0);
            ((p * steps).floor() / steps, 1.0)
        }
        // 不对称：圈的前一段拉长
        6 => {
            let m = 0.5 + 0.45 * amount;
            (if p < m { 0.5 * p / m } else { 0.5 + 0.5 * (p - m) / (1.0 - m) }, 1.0)
        }
        _ => (p, 1.0),
    }
}

/// 半带低通（降一半采样率之前用）：63 个抽头，窗函数法（阻带约 -75 dB）。
fn halfband() -> [f64; 63] {
    let mut h = [0.0; 63];
    let mut sum = 0.0;
    for (i, v) in h.iter_mut().enumerate() {
        let n = i as f64 - 31.0;
        let sinc = if n == 0.0 { 0.5 } else { (PI * n * 0.5).sin() / (PI * n) };
        let w = 0.42 - 0.5 * (TAU * i as f64 / 62.0).cos() + 0.08 * (2.0 * TAU * i as f64 / 62.0).cos();
        *v = sinc * w;
        sum += *v;
    }
    h.iter_mut().for_each(|v| *v /= sum);
    h
}

/// 正在响的一个音现在的样子：编辑页照着它让图和旋钮动。
#[derive(Clone, Debug, Serialize)]
pub struct Motion {
    pub key: Option<u8>,
    /// 每个包络：在哪一截、走了这一截的几成（衰减走完了还会往上数）、现在的高度。
    pub env: Vec<(&'static str, f64, f64)>,
    /// 每个 LFO：在一圈里的哪儿、现在的值。
    pub lfo: Vec<(f64, f64)>,
    /// 每个振荡器：读到波表的几成（`reverse` 已经算进去）；放录音的是读到录音的几成。
    pub osc: Vec<f64>,
    /// 叠着几张波表的（`drift`）：现在飘到第几层（0 第一张、1 最后一张）。
    pub layer: Vec<Option<f64>>,
    /// 滤波器：截止多少 Hz、状态变量滤波器的 k（越小越尖）。
    pub filter: (f64, f64),
    /// 调制的每个去处现在被推了多少（`filter.cutoff` 是八度，`pitch` 是半音）。
    pub mods: std::collections::BTreeMap<String, f64>,
}

/// 一件乐器现在的样子：每层一个（没在响的是空的），和四角之间的点。
#[derive(Clone, Debug, Default, Serialize)]
pub struct Motions {
    pub layers: Vec<Option<Motion>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point: Option<[f64; 2]>,
}

pub struct YinseSynth {
    loaded: &'static Loaded,
    params: SynthParams,
    sr: f64,
    bpm: f64,
    voices: Vec<Voice>,
    order: u64,
    /// 调制轮、触后：手上现在的，和慢几毫秒跟过去的（MIDI 只有 128 格，直接用会一格一格地响）。
    hand: [f64; 2],
    touch: Option<[f64; 2]>,
    bend: [f64; 16],
    /// 不重新起的 LFO：所有音共用的相位。
    free_lfo: [f64; MAX_LFO],
    /// 它们转了几圈（随机的几种要用）。
    free_round: [f64; MAX_LFO],
    warp_mode: Vec<u8>,
    fir: [f64; 63],
    /// 降采样用的历史（左、右）和写到哪了。
    hist: [[f64; 64]; 2],
    hist_at: usize,
    seed: u64,
    /// 大旋钮"宽度"往宽拧的时候用：中间声道晚十一毫秒的一份（去掉低频）加到两边、一正一反——本来是单声道的也拉得开，合成单声道又抵消掉。
    wide: Vec<f64>,
    wide_at: usize,
    wide_low: f64,
}

impl YinseSynth {
    pub fn new(loaded: &'static Loaded, params: SynthParams) -> Self {
        let warp_mode = loaded.patch.osc.iter().map(|o| WARPS.iter().position(|w| *w == o.warp.mode).unwrap_or(0) as u8).collect();
        Self {
            loaded,
            params,
            sr: 48_000.0,
            bpm: 120.0,
            voices: Vec::new(),
            order: 0,
            hand: [0.0; 2],
            touch: None,
            bend: [0.0; 16],
            free_lfo: [0.0; MAX_LFO],
            free_round: [0.0; MAX_LFO],
            warp_mode,
            fir: halfband(),
            hist: [[0.0; 64]; 2],
            hist_at: 0,
            wide: Vec::new(),
            wide_at: 0,
            wide_low: 0.0,
            seed: 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub fn polyphony(loaded: &Loaded) -> usize {
        if loaded.patch.voice.mono {
            1
        } else {
            loaded.patch.voice.polyphony.clamp(1, 32)
        }
    }

    fn new_voice(&self, seed: u64) -> Voice {
        let osc = self
            .loaded
            .patch
            .osc
            .iter()
            .enumerate()
            .map(|(i, o)| OscState {
                phase: [0.0; MAX_UNISON],
                offset: [0.0; MAX_UNISON],
                gain: [(0.0, 0.0); MAX_UNISON],
                seat: [(0.0, 0.0); MAX_UNISON],
                spread: f64::NAN,
                shift: (0.0, 0.0),
                stereo: (0.0, 0.0),
                inc: [0.0; MAX_UNISON],
                level_idx: 0,
                position: 0.0,
                warp: 0.0,
                level: 0.0,
                pan: (0.7, 0.7),
                fm: 0.0,
                ring: 0.0,
                wrapped: None,
                spos: [0.0; MAX_UNISON],
                sdir: [1.0; MAX_UNISON],
                gph: [[0.0, 0.5]; MAX_UNISON],
                grd: [[0.0; 2]; MAX_UNISON],
                grng: 0x9e37_79b9,
                blend: o.blend.as_ref().filter(|b| b.play).map(|_| Box::default()),
                hz: 440.0,
                join: 0.0,
                join_a: [0.0; 3],
                join_b: 0.0,
                join_dc: [(0.0, 0.0); 3],
                drift: (!self.loaded.sheets[i].is_empty()).then(|| Box::new(DriftState::new(&o.drift.mode))),
            })
            .collect();
        Voice {
            key: None,
            channel: 0,
            held: false,
            order: 0,
            fade: Fade::OPEN,
            pitch: 60.0,
            target: 60.0,
            velocity: 0.0,
            random: 0.0,
            pressed: 0.0,
            press: 0.0,
            envs: [EnvState::OFF; MAX_ENV],
            lfo_phase: [0.0; MAX_LFO],
            lfo_age: 0.0,
            since_off: 0.0,
            osc,
            sub_phase: 0.0,
            filt: [[Svf::default(); 2]; 2],
            pink: [0.0; 3],
            rng: Rng(seed | 1),
            sub_inc: 0.0,
            sub_level: 0.0,
            noise_level: 0.0,
            g: 0.0,
            k: 1.0,
            amp: 0.0,
            amp_prev: 0.0,
            width: (1.0, 1.0),
            last: [0.0; MAX_OSC],
            add: [0.0; A_ALL + 8],
            lfo_now: [(0.0, 0.0); MAX_LFO],
        }
    }

    /// 不分哪个音的来源现在的值（宏、不重新起的 LFO、调制轮）：管效果器参数的调制用。
    fn slow(&self, w: &Wire) -> f64 {
        w.value(1.0 + self.params.play[3], |s| match s {
            Source::Macro(i) => self.params.macros[i],
            Source::Wheel => self.touched()[0],
            Source::Pressure => self.touched()[1],
            Source::Lfo(i) => self.loaded.patch.lfo.get(i).map_or(0.0, |l| {
                let ph = self.free_lfo[i] + l.phase;
                let x = lfo_value(&l.shape, ph.fract(), self.free_round[i] + ph.floor(), i as u64);
                if l.bipolar {
                    2.0 * x - 1.0
                } else {
                    x
                }
            }),
            _ => 0.0,
        })
    }

    /// 最近按下的、还在响的那个音，现在每样东西走到哪了。
    fn motion(&self) -> Option<Motion> {
        let v = self.voices.iter().filter(|v| v.sounding()).max_by_key(|v| (v.held, v.order))?;
        let p = &self.loaded.patch;
        let amp = self.params.amp_env(p);
        let env = p.env.list(&amp).into_iter().zip(&v.envs).map(|(e, st)| {
            let Some(e) = e else { return ("idle", 0.0, 0.0) };
            let (stage, long) = match st.stage {
                Stage::Idle => ("idle", 0.0),
                Stage::Attack => ("attack", e.attack),
                Stage::Hold => ("hold", e.hold),
                Stage::Decay => ("decay", e.decay),
                Stage::Release => ("release", e.release),
            };
            (stage, st.t / long.max(1e-5), st.level)
        });
        let osc = v.osc.iter().enumerate().map(|(i, st)| match self.loaded.samples.get(i).copied().flatten() {
            Some(data) if p.osc[i].sample.is_some() => st.spos[0] / data.data.len().max(1) as f64,
            _ => {
                let table = &self.params.tables[i].unwrap_or(self.loaded.tables[self.loaded.osc_table[i]]).table;
                st.position / (table.num_frames().max(2) - 1) as f64
            }
        });
        let mods = p.mods.iter().filter_map(|m| Some((m.target.clone(), v.add[Target::parse(&m.target, p.osc.len())?.slot()])));
        Some(Motion {
            key: v.key,
            env: env.collect(),
            lfo: v.lfo_now[..p.lfo.len()].to_vec(),
            osc: osc.collect(),
            layer: v.osc.iter().map(|o| o.drift.as_ref().map(|d| d.layer_now())).collect(),
            filter: (v.g.atan() * self.sr * 2.0 / PI, v.k),
            mods: mods.collect(),
        })
    }

    /// 调制轮和触后现在的值：手上的加谱子里的。
    fn touched(&self) -> [f64; 2] {
        self.touch.unwrap_or_else(|| self.want())
    }

    fn want(&self) -> [f64; 2] {
        [0, 1].map(|i| (self.hand[i] + self.params.touch[i]).min(1.0))
    }

    /// 这一段（CONTROL 个样本）开头：走包络和 LFO，照调制矩阵算出每样东西的值。
    fn control(&mut self, vi: usize) {
        let (p, loaded) = (&self.loaded.patch, self.loaded);
        let sr2 = self.sr * 2.0;
        let dt = CONTROL as f64 / sr2;
        let touch = self.touched();
        let v = &mut self.voices[vi];
        v.press += (v.pressed - v.press) * (dt / TOUCH).min(1.0);
        // 大旋钮：起音、收尾改的是音量包络的时间
        let (play, amp) = (self.params.play, self.params.amp_env(p));
        let envs = p.env.list(&amp);
        // 这个音的第一段：下面那些慢慢走过去的量直接就位
        let fresh = v.lfo_age == 0.0 && v.amp == 0.0;
        let mut env = [0.0; MAX_ENV];
        for (i, e) in envs.into_iter().enumerate().filter_map(|(i, e)| Some((i, e?))) {
            env[i] = v.envs[i].step(e, dt);
        }
        // 滑音
        let glide = if self.params.glide >= 0.0 { self.params.glide } else { p.voice.glide };
        if glide > 1e-4 && (v.pitch - v.target).abs() > 1e-4 {
            let k = 1.0 - (-dt / (glide * 0.35)).exp();
            v.pitch += (v.target - v.pitch) * k;
        } else {
            v.pitch = v.target;
        }
        // LFO
        let mut lfo = [0.0; MAX_LFO];
        for (i, l) in p.lfo.iter().enumerate() {
            let rate = l.beats.filter(|b| *b > 0.0).map_or(l.rate, |b| self.bpm / 60.0 / b);
            let ph = if l.retrigger { v.lfo_phase[i] } else { self.free_lfo[i] };
            let ph = if l.once { ph.min(0.999_999) } else { ph };
            // 随机的：每个音各走各的，或者（不重新起）大家一条
            let (round, seed) = if l.retrigger { (0.0, v.random.to_bits() ^ i as u64) } else { (self.free_round[i], i as u64) };
            let round = round + ph.floor() + (ph.fract() + l.phase).floor();
            let ph = ph.fract();
            let along = (ph + l.phase).fract().min(if l.once { 0.999_999 } else { 1.0 });
            let mut x = lfo_value(&l.shape, along, round, seed);
            if l.bipolar {
                x = 2.0 * x - 1.0;
            }
            let fade = if v.lfo_age < l.delay {
                0.0
            } else if l.rise > 1e-4 {
                ((v.lfo_age - l.delay) / l.rise).min(1.0)
            } else {
                1.0
            };
            lfo[i] = x * fade;
            v.lfo_now[i] = (along, lfo[i]);
            v.lfo_phase[i] += rate * dt;
        }
        v.lfo_age += dt;
        v.since_off += dt;
        // 调制矩阵
        let mut add = [0.0f64; A_ALL + 8];
        for (wire, t) in &loaded.mods {
            add[t.slot()] += wire.value(1.0 + play[3], |s| match s {
                Source::Env(i) => env[i],
                Source::Lfo(i) => lfo[i],
                Source::Velocity => v.velocity,
                Source::Key => (v.pitch - 60.0) / 12.0,
                Source::Wheel => touch[0],
                // 一般的轮子推到头是两个半音：那就是 1
                Source::Bend => self.bend[usize::from(v.channel.min(15))] / 2.0,
                Source::Pressure => (touch[1] + v.press).min(1.0),
                Source::Random => v.random,
                Source::Macro(i) => self.params.macros[i],
            });
        }
        v.add = add;
        let bend = self.bend[usize::from(v.channel.min(15))] * p.pitch_bend;
        let base = v.pitch + bend + add[A_ALL];
        for (i, o) in p.osc.iter().enumerate() {
            let st = &mut v.osc[i];
            let table = &self.params.tables[i].unwrap_or(loaded.tables[loaded.osc_table[i]]).table;
            let pitch = match &o.snap {
                Some(s) => base + s.near(v.target, 12.0 * o.octave + o.semi + add[A_PITCH + i]) + o.fine / 100.0,
                None => base + 12.0 * o.octave + o.semi + o.fine / 100.0 + add[A_PITCH + i],
            };
            let detune = (o.unison.detune + add[A_DETUNE + i]).max(0.0);
            let n = o.unison.voices;
            let mut top = 0.0f64;
            // 混合：该换周期了就照现在的比例混一次；它的音高曲线（颤音、滑音）加在键的音高上
            let pitch = match (&mut st.blend, &o.blend, loaded.blends[i]) {
                (Some(state), Some(b), Some(parts)) => {
                    st.hz = 440.0 * 2f64.powf((pitch - 69.0) / 12.0);
                    state.turn(b, parts, st.hz, (b.mix + add[A_MIX + i]).clamp(0.0, 1.0), sr2);
                    pitch + state.cents / 100.0
                }
                _ => pitch,
            };
            for u in 0..n {
                let hz = 440.0 * 2f64.powf((pitch + st.offset[u] * detune - 69.0) / 12.0);
                st.inc[u] = (hz / sr2).min(0.45);
                top = top.max(st.inc[u]);
            }
            let at = (o.position + self.params.position[i] + add[A_POS + i]).clamp(0.0, 1.0);
            st.position = (if o.reverse { 1.0 - at } else { at }) * (table.num_frames() - 1) as f64;
            st.warp = (o.warp.amount + add[A_WARP + i]).clamp(0.0, 1.0);
            // 取哪一层表：表里最高的泛音不能过原采样率的一半（所以按两倍的步长查）。扭曲把表读得更快，泛音跟着往上搬，
            // 照最快的地方快了几倍来算——高音上扭得狠的时候声音会暗一些，这是不混叠的代价。
            let a = st.warp;
            let faster = match self.warp_mode[i] {
                1 => 1.0 + 7.0 * a,
                2 => 4f64.powf((2.0 * a - 1.0).abs()),
                3 => 1.0 / (1.0 - 0.9 * a),
                4 => 1.0 + a,
                6 => 0.5 / (0.5 - 0.45 * a),
                _ => 1.0,
            };
            // 被另一个振荡器调相：瞬时的频率最多高出 2π × 深度 ×（对方的频率 / 自己的频率）倍
            let fm = (o.fm + add[A_FM + i]).max(0.0);
            let ratio = self.loaded.from[i].map_or(0.0, |m| 2f64.powf((12.0 * (p.osc[m].octave - o.octave) + p.osc[m].semi - o.semi) / 12.0));
            // 同步到另一个振荡器、而且比它高：和硬同步一样，表读得快了那么多倍
            let synced = if o.sync && ratio > 0.0 && ratio < 1.0 { 1.0 / ratio } else { 1.0 };
            // 和另一个振荡器相乘：每个泛音旁边多出"加上对方的频率"的一个，最高的那些会过界——给它们留出地方
            let room = if o.ring > 0.0 || o.am > 0.0 || add[A_RING + i] > 0.0 { 1.0 / (1.0 - 4.0 * top * ratio).max(0.2) } else { 1.0 };
            let top = 2.0 * top * faster * synced * room * (1.0 + TAU * fm * ratio);
            st.level_idx = table.level_for(top);
            if let Some(d) = &mut st.drift {
                let rate = o.drift.beats.filter(|b| *b > 0.0).map_or(o.drift.rate, |b| self.bpm / 60.0 / b);
                let turn = Turn {
                    voices: n,
                    layer: (o.drift.layer + add[A_LAYER + i]).clamp(0.0, 1.0),
                    depth: (o.drift.depth + add[A_DRIFT + i]).clamp(0.0, 1.0),
                    rate,
                    spread: o.drift.spread,
                    position: if o.reverse { 1.0 - at } else { at },
                    top,
                    dt,
                };
                d.control(&loaded.sheets[i], &turn);
            }
            st.ring = (o.ring + add[A_RING + i]).clamp(0.0, 1.0);
            st.join = (o.join.amount + add[A_JOIN + i]).clamp(0.0, 1.0);
            st.level = (o.level + add[A_LEVEL + i]).max(0.0);
            let pan = (o.pan + add[A_PAN + i]).clamp(-1.0, 1.0);
            st.pan = (((1.0 - pan) * PI / 4.0).sin() * std::f64::consts::SQRT_2, ((1.0 + pan) * PI / 4.0).sin() * std::f64::consts::SQRT_2);
            st.fm = (o.fm + add[A_FM + i]).max(0.0);
            let spread = (o.unison.spread + add[A_SPREAD + i]).max(0.0);
            if spread != st.spread {
                st.spread = spread;
                for u in 0..n {
                    let ((x, g), sq) = (st.seat[u], std::f64::consts::SQRT_2);
                    let pan = (x * spread).clamp(-1.0, 1.0);
                    st.gain[u] = (g * ((1.0 - pan) * PI / 4.0).sin() * sq, g * ((1.0 + pan) * PI / 4.0).sin() * sq);
                }
            }
            let to = [add[A_PHASE + i], (o.stereo + add[A_STEREO + i]).clamp(-0.5, 0.5)];
            st.shift = (if fresh { to[0] } else { st.shift.1 }, to[0]);
            st.stereo = (if fresh { to[1] } else { st.stereo.1 }, to[1]);
        }
        let width = (1.0 + add[A_ALL + 6]).clamp(0.0, 2.0);
        v.width = (if fresh { width } else { v.width.1 }, width);
        v.sub_inc = 440.0 * 2f64.powf((base + 12.0 * p.sub.octave - 69.0) / 12.0) / sr2;
        v.sub_level = (p.sub.level + add[A_ALL + 3]).max(0.0);
        v.noise_level = (p.noise.level + add[A_ALL + 4]).max(0.0);
        // 滤波器
        let cutoff = p.filter.cutoff * self.params.cutoff * 2f64.powf(3.0 * play[0] + add[A_ALL + 1] + p.filter.keytrack * (v.pitch + bend - 60.0) / 12.0);
        v.g = (PI * cutoff.clamp(20.0, sr2 * 0.45) / sr2).tan();
        let res = (p.filter.resonance + self.params.resonance + add[A_ALL + 2]).clamp(0.0, 0.98);
        v.k = 2.0 * (1.0 - res).powf(1.6).max(0.02);
        // 音量：包络 × 力度 × 总量
        let vel = 1.0 - p.velocity + p.velocity * v.velocity * v.velocity * 1.6;
        v.amp_prev = v.amp;
        v.amp = env[0] * vel.max(0.0) * (1.0 + add[A_ALL + 5]).max(0.0) * v.fade.step(dt);
        if v.fade.done() {
            // 这一小段走到零，声部就空出来
            v.envs = [EnvState::OFF; MAX_ENV];
        }
    }

    /// 算一个音的一段（两倍采样率下的 n 个样本），加到 out 里。
    fn render_voice(&mut self, vi: usize, out: &mut [[f64; 2]]) {
        let (p, loaded) = (&self.loaded.patch, self.loaded);
        let mut filter = FILTERS.iter().position(|f| *f == p.filter.model).unwrap_or(0);
        // 大旋钮"亮度"往暗拧、这件音色又没开滤波器：借一个 12 dB 的低通（截止从 20 kHz 往下走）
        if filter == 0 && self.params.play[0] < 0.0 {
            filter = 1;
        }
        let drive = 10f64.powf(p.filter.drive_db / 20.0);
        let sub_wave = match p.sub.wave.as_str() {
            "triangle" => 1,
            "square" => 2,
            "saw" => 3,
            _ => 0,
        };
        let pink = p.noise.color == "pink";
        let modes = self.warp_mode.clone();
        let mut joins = [0usize; MAX_OSC];
        for (j, o) in joins.iter_mut().zip(&p.osc) {
            *j = JOINS.iter().position(|m| *m == o.join.mode).unwrap_or(0);
        }
        let swapped = self.params.tables;
        // 过采样以后每秒多少个样本（粒子的长短、在录音里走多快要用）
        let rate2 = self.sr * 2.0;
        let v = &mut self.voices[vi];
        let n = out.len();
        for (j, frame) in out.iter_mut().enumerate() {
            let (mut l, mut r) = (0.0f64, 0.0f64);
            let along = (j as f64 + 1.0) / n as f64;
            let glide = |(a, b): (f64, f64)| a + (b - a) * along;
            // 振荡器之间互相调：用对方上一个样本的输出
            let prev = v.last;
            for i in 0..p.osc.len() {
                let o = &p.osc[i];
                let st = &mut v.osc[i];
                if st.level <= 0.0 && !loaded.needed[i] {
                    for u in 0..o.unison.voices {
                        st.phase[u] = (st.phase[u] + st.inc[u]).fract();
                    }
                    continue;
                }
                let table = &swapped[i].unwrap_or(loaded.tables[loaded.osc_table[i]]).table;
                let other = loaded.from[i].map_or(0.0, |m| prev[m]);
                let master = loaded.from[i].filter(|_| o.sync).and_then(|m| v.osc[m].wrapped);
                let st = &mut v.osc[i];
                if let Some(past) = master {
                    // 另一个振荡器刚转完一圈：从那一刻起重新读（过了多少个样本，就走了多少相位）
                    for u in 0..o.unison.voices {
                        st.phase[u] = past * st.inc[u];
                    }
                }
                st.wrapped = None;
                let (shift, apart) = (glide(st.shift), glide(st.stereo) * 0.5);
                let pm = st.fm * other;
                let (mut sl, mut sr, mut mono) = (0.0f64, 0.0f64, 0.0f64);
                if let (Some(state), Some(b), Some(parts)) = (&mut st.blend, &o.blend, loaded.blends[i]) {
                    for u in 0..o.unison.voices {
                        let ph = st.phase[u] + shift;
                        let s = state.tone((ph + apart).rem_euclid(1.0));
                        let other_side = if apart == 0.0 { s } else { state.tone((ph - apart).rem_euclid(1.0)) };
                        sl += s * st.gain[u].0;
                        sr += other_side * st.gain[u].1;
                        mono += s;
                        let next = st.phase[u] + st.inc[u];
                        if u == 0 && next >= 1.0 {
                            st.wrapped = Some((next - 1.0) / st.inc[u].max(1e-12));
                        }
                        st.phase[u] = next.fract();
                    }
                    let rest = state.rest(b, parts, st.hz, rate2);
                    let mut mono = mono / (o.unison.voices as f64).sqrt();
                    if joins[i] > 1 {
                        [sl, sr, mono] = joined(st, joins[i], [sl, sr, mono], other);
                    }
                    v.last[i] = mono;
                    let am = if o.am > 0.0 { 1.0 - o.am + o.am * (0.5 + 0.5 * other) } else { 1.0 } * (1.0 - st.ring + st.ring * other * 1.6);
                    l += (sl + rest[0]) * st.level * st.pan.0 * am;
                    r += (sr + rest[1]) * st.level * st.pan.1 * am;
                    continue;
                }
                if let (Some(src), Some(data)) = (&o.sample, loaded.samples[i]) {
                    // 放录音：inc 是"每个样本转几圈"，换成"每个样本走录音的几个样本"（root 那个键上是原速）
                    let d = &data.data;
                    let len = d.len() as f64;
                    let k = data.sr / (440.0 * 2f64.powf((src.root - 69.0) / 12.0));
                    // 用的那一段，和里面绕的那一段（样本）
                    let (s0, e0) = (src.start * len, (src.end * len).min(len - 1.0));
                    let (a, b) = (s0 + src.loop_start * (e0 - s0), s0 + src.loop_end * (e0 - s0));
                    let span = b - a;
                    // 不绕的：放到那一段的尾巴，最后三毫秒收掉（不然截在半个波上"咔"一下）
                    let tail = (0.003 * data.sr).max(1.0);
                    let ending = |pos: f64| if src.looped { 1.0 } else { ((e0 - pos) / tail).clamp(0.0, 1.0) };
                    // 读一个位置（照第 0 层的样本数说），从第 lv 层读、两路各读各的；一路的录音两路一样
                    let stereo = data.levels[0].len() > 1;
                    let read = |pos: f64, lv: usize| -> [f64; 2] {
                        if pos < 0.0 || pos >= len - 1.0 {
                            return [0.0; 2];
                        }
                        let level = &data.levels[lv];
                        let p = pos / (1usize << lv) as f64;
                        let at = p as usize;
                        if at + 1 >= level[0].len() {
                            return [0.0; 2];
                        }
                        let f = (p - at as f64) as f32;
                        let one = |c: &Vec<f32>| f64::from(c[at] * (1.0 - f) + c[at + 1] * f);
                        let l = one(&level[0]);
                        [l, if stereo { one(&level[1]) } else { l }]
                    };
                    let mode = match src.mode.as_str() {
                        "pingpong" => 1,
                        "grain" => 2,
                        _ => 0,
                    };
                    // 绕回去的时候叠着过渡的长度（样本）。过渡用的是绕的那段自己的头：头一遍从 a 放到 b，
                    // 以后绕回 a + fade，快到 b 的那一截里把 a … a + fade 叠进来——到 b 上正好全是它，接上了
                    let fade = if src.looped && span >= 4.0 { (src.loop_fade * span).min(span * 0.5) } else { 0.0 };
                    let (back, round) = (a + fade, span - fade);
                    for u in 0..o.unison.voices {
                        let step = st.inc[u] * k;
                        // 走得比一个样本快（往高处移了）：读粗一层的，每快一倍粗一层
                        let lv = if step > 1.0 { (step.log2().ceil() as usize).min(data.levels.len() - 1) } else { 0 };
                        let s: [f64; 2] = match mode {
                            2 => {
                                // 粒子：两粒各读各的，汉宁窗叠着；一粒放完，从"现在走到的地方"（加一点乱）重新起
                                let grain = (src.grain_ms / 1000.0 * rate2).max(16.0);
                                let mut sum = [0.0; 2];
                                for g in 0..2 {
                                    let ph = st.gph[u][g];
                                    let (x, w) = (read(st.grd[u][g], lv), 0.5 - 0.5 * (TAU * ph).cos());
                                    sum = [sum[0] + x[0] * w, sum[1] + x[1] * w];
                                    st.grd[u][g] += step;
                                    let next = ph + 1.0 / grain;
                                    if next >= 1.0 {
                                        st.grng ^= st.grng << 13;
                                        st.grng ^= st.grng >> 17;
                                        st.grng ^= st.grng << 5;
                                        let r = f64::from(st.grng >> 8) / f64::from(1u32 << 24) - 0.5;
                                        st.grd[u][g] = st.spos[u] + r * src.spray * grain * step.max(0.05);
                                    }
                                    st.gph[u][g] = next.fract();
                                }
                                // 在录音里往前走（和音高没关系）；到头：绕回去，或者停在最后
                                let mut at = st.spos[u] + src.speed * data.sr / rate2;
                                if src.looped && span >= 4.0 {
                                    if at >= b {
                                        at = a + (at - b) % span;
                                    } else if at < a && src.speed < 0.0 {
                                        at = b - (a - at) % span;
                                    }
                                } else {
                                    at = at.clamp(s0, (e0 - 1.0).max(s0));
                                }
                                st.spos[u] = at;
                                sum
                            }
                            1 => {
                                // 来回放：到头掉头
                                let pos = st.spos[u];
                                let (x, e) = (read(pos, lv), ending(pos));
                                let mut next = pos + step * st.sdir[u];
                                if src.looped && span >= 4.0 {
                                    if next >= b {
                                        next = b - (next - b).min(span);
                                        st.sdir[u] = -1.0;
                                    } else if next <= a && st.sdir[u] < 0.0 {
                                        next = a + (a - next).min(span);
                                        st.sdir[u] = 1.0;
                                    }
                                }
                                st.spos[u] = next;
                                [x[0] * e, x[1] * e]
                            }
                            _ => {
                                let pos = st.spos[u];
                                let s = if fade >= 1.0 && pos > b - fade && pos < b {
                                    let x = (pos - (b - fade)) / fade;
                                    let (now, head, c, sn) = (read(pos, lv), read(pos - round, lv), (x * PI / 2.0).cos(), (x * PI / 2.0).sin());
                                    [now[0] * c + head[0] * sn, now[1] * c + head[1] * sn]
                                } else {
                                    let (x, e) = (read(pos, lv), ending(pos));
                                    [x[0] * e, x[1] * e]
                                };
                                let mut next = pos + step;
                                if src.looped && next >= b && round >= 2.0 {
                                    next = back + (next - b) % round;
                                }
                                st.spos[u] = next;
                                s
                            }
                        };
                        sl += s[0] * st.gain[u].0;
                        sr += s[1] * st.gain[u].1;
                        mono += (s[0] + s[1]) * 0.5;
                    }
                    let mut mono = mono / (o.unison.voices as f64).sqrt();
                    if joins[i] > 1 {
                        [sl, sr, mono] = joined(st, joins[i], [sl, sr, mono], other);
                    }
                    v.last[i] = mono;
                    let am = if o.am > 0.0 { 1.0 - o.am + o.am * (0.5 + 0.5 * other) } else { 1.0 } * (1.0 - st.ring + st.ring * other * 1.6);
                    l += sl * st.level * st.pan.0 * am;
                    r += sr * st.level * st.pan.1 * am;
                    continue;
                }
                for u in 0..o.unison.voices {
                    let ph = st.phase[u];
                    let read = |q: f64| match &st.drift {
                        Some(d) => d.read(&loaded.sheets[i], u, ph, q),
                        None => table.read(st.level_idx, st.position, q),
                    };
                    // 从挪开这么多圈的地方读
                    let at = |off: f64| {
                        let (q, gain) = warp_phase(modes[i], st.warp, if off == 0.0 { ph } else { (ph + off).rem_euclid(1.0) });
                        let s = read(q + pm) * gain;
                        if joins[i] == 1 && st.join > 0.0 {
                            s - read(q + pm + 0.5 * st.join) * gain * (8.0 * st.join).min(1.0)
                        } else {
                            s
                        }
                    };
                    let s = at(shift + apart);
                    let other_side = if apart == 0.0 { s } else { at(shift - apart) };
                    sl += s * st.gain[u].0;
                    sr += other_side * st.gain[u].1;
                    mono += s;
                    let next = ph + st.inc[u];
                    if u == 0 && next >= 1.0 {
                        st.wrapped = Some((next - 1.0) / st.inc[u].max(1e-12));
                    }
                    if let Some(d) = st.drift.as_mut().filter(|_| next >= 1.0) {
                        d.wrapped(u);
                    }
                    st.phase[u] = next.fract();
                }
                let mut mono = mono / (o.unison.voices as f64).sqrt();
                if joins[i] > 1 {
                    [sl, sr, mono] = joined(st, joins[i], [sl, sr, mono], other);
                }
                v.last[i] = mono;
                let am = if o.am > 0.0 { 1.0 - o.am + o.am * (0.5 + 0.5 * other) } else { 1.0 } * (1.0 - st.ring + st.ring * other * 1.6);
                l += sl * st.level * st.pan.0 * am;
                r += sr * st.level * st.pan.1 * am;
            }
            if v.sub_level > 0.0 {
                let ph = v.sub_phase;
                let s = match sub_wave {
                    1 => 4.0 * (ph - 0.5).abs() - 1.0,
                    2 => {
                        // 方波的两个跳变各抹一下（不然低音上有混叠的毛刺）
                        let d = v.sub_inc.max(1e-6);
                        let blep = |t: f64| {
                            if t < d {
                                let x = t / d;
                                2.0 * x - x * x - 1.0
                            } else if t > 1.0 - d {
                                let x = (t - 1.0) / d;
                                x * x + 2.0 * x + 1.0
                            } else {
                                0.0
                            }
                        };
                        (if ph < 0.5 { 1.0 } else { -1.0 }) + blep(ph) - blep((ph + 0.5).fract())
                    }
                    3 => {
                        let d = v.sub_inc.max(1e-6);
                        let blep = if ph < d {
                            let x = ph / d;
                            2.0 * x - x * x - 1.0
                        } else if ph > 1.0 - d {
                            let x = (ph - 1.0) / d;
                            x * x + 2.0 * x + 1.0
                        } else {
                            0.0
                        };
                        2.0 * ph - 1.0 - blep
                    }
                    _ => (TAU * ph).sin(),
                } * v.sub_level;
                l += s;
                r += s;
                v.sub_phase = (ph + v.sub_inc).fract();
            }
            if v.noise_level > 0.0 {
                let mut w = 2.0 * v.rng.next() - 1.0;
                if pink {
                    v.pink[0] = 0.997 * v.pink[0] + 0.029 * w;
                    v.pink[1] = 0.985 * v.pink[1] + 0.032 * w;
                    v.pink[2] = 0.950 * v.pink[2] + 0.048 * w;
                    w = (v.pink[0] + v.pink[1] + v.pink[2] + 0.05 * w) * 3.0;
                }
                l += w * v.noise_level;
                r += w * v.noise_level;
            }
            if filter != 0 {
                for (c, x) in [&mut l, &mut r].into_iter().enumerate() {
                    let mut s = *x * drive;
                    if drive > 1.001 {
                        s = s.tanh();
                    }
                    let (lp, bp, hp) = v.filt[c][0].tick(s, v.g, v.k);
                    *x = match filter {
                        1 => lp,
                        2 => v.filt[c][1].tick(lp, v.g, v.k.max(1.0)).0,
                        3 => hp,
                        4 => v.filt[c][1].tick(hp, v.g, v.k.max(1.0)).2,
                        5 => bp * v.k.max(0.5),
                        _ => lp + hp,
                    };
                }
            }
            if v.width != (1.0, 1.0) {
                let (mid, side) = ((l + r) * 0.5, (l - r) * 0.5 * glide(v.width));
                (l, r) = (mid + side, mid - side);
            }
            let a = v.amp_prev + (v.amp - v.amp_prev) * (j as f64 + 1.0) / n as f64;
            frame[0] += l * a;
            frame[1] += r * a;
        }
    }

    fn start(&mut self, vi: usize, note: NoteRef, velocity: f64, legato: bool) {
        let p = &self.loaded.patch;
        self.order += 1;
        let order = self.order;
        let free = self.free_lfo;
        let v = &mut self.voices[vi];
        let key = f64::from(note.key);
        (v.key, v.channel, v.held, v.order, v.velocity, v.target) = (Some(note.key), note.channel, true, order, velocity, key);
        if legato {
            // 上一个音刚松开（紧接着的）：包络回到按着的样子
            for e in &mut v.envs {
                if e.stage == Stage::Release {
                    (e.stage, e.t) = e.before;
                }
            }
            return;
        }
        // 这个声部还在响（单声部接下一个音、同一个键再按、抢来的）：波形接着走，不从头来——从头来就是一声"滋"
        let running = v.sounding();
        if !(p.voice.mono && p.voice.glide > 0.0 && running) {
            v.pitch = key;
        }
        v.random = v.rng.next();
        (v.pressed, v.press) = (0.0, 0.0);
        for e in &mut v.envs {
            e.gate(true);
        }
        v.lfo_age = 0.0;
        for (i, l) in p.lfo.iter().enumerate() {
            v.lfo_phase[i] = if l.retrigger { 0.0 } else { free[i] };
        }
        for (i, o) in p.osc.iter().enumerate() {
            let n = o.unison.voices;
            let seed = v.rng.next();
            if let Some(b) = &mut v.osc[i].blend {
                b.start(!running, seed);
            }
            if let Some(d) = v.osc[i].drift.as_mut().filter(|_| !running) {
                d.start(seed, n);
            }
            // 左右的增益等 control 照散多开算
            v.osc[i].spread = f64::NAN;
            for u in 0..n {
                // 声部在 -1…1 之间匀着排；中间的（一个或两个）算"中间的声部"，别的是散开的
                let x = if n == 1 { 0.0 } else { 2.0 * u as f64 / (n - 1) as f64 - 1.0 };
                // 两个声部的时候没有"中间的"：两个都是散开的，各占一半（blend 管不着——不然 blend 写 1 就没声了）
                let centre = n == 1 || (n > 2 && x.abs() < 1.0 / (n - 1) as f64 + 1e-9);
                let side = n - if n % 2 == 1 { 1 } else { 2 };
                let g = if n == 1 {
                    1.0
                } else if n == 2 {
                    std::f64::consts::FRAC_1_SQRT_2
                } else if centre {
                    (1.0 - o.unison.blend).sqrt() / if n % 2 == 1 { 1.0 } else { std::f64::consts::SQRT_2 }
                } else {
                    o.unison.blend.sqrt() / (side.max(1) as f64).sqrt()
                };
                // 散得不匀一点（正中的不动）：完全匀的话拍频是规则的
                let jitter = if centre { 0.0 } else { o.unison.jitter * (v.rng.next() - 0.5) };
                v.osc[i].offset[u] = x.signum() * x.abs().powf(1.3) + jitter;
                v.osc[i].seat[u] = (x, g);
                if !running {
                    v.osc[i].phase[u] = (o.phase + o.random_phase * v.rng.next()).fract();
                }
                // 录音每个音都从头（从 start）放
                if let (Some(src), Some(data)) = (&o.sample, self.loaded.samples.get(i).copied().flatten()) {
                    let at = src.start * data.data.len() as f64;
                    v.osc[i].spos[u] = at;
                    v.osc[i].sdir[u] = 1.0;
                    // 两粒错开半粒：窗加起来正好是 1
                    v.osc[i].gph[u] = [0.0, 0.5];
                    v.osc[i].grd[u] = [at, at];
                }
            }
        }
        if !running {
            v.fade = Fade::OPEN;
            v.sub_phase = 0.0;
            v.filt = [[Svf::default(); 2]; 2];
            v.amp = 0.0;
            v.amp_prev = 0.0;
            v.last = [0.0; MAX_OSC];
        }
    }
}

impl YinseSynth {
    /// 接起来的一段开始：弹这个音，`seconds` 秒里淡入（0：直接进，起音归包络管）。
    fn splice_in(&mut self, note: NoteRef, velocity: f32, accent: bool, seconds: f64) {
        self.note_on(note, velocity, accent);
        // 刚起的那个声部（连着弹的单声部不改 order 以外的东西，也是它）
        if let Some(v) = self.voices.iter_mut().max_by_key(|v| v.order) {
            if seconds > 0.0 && v.amp == 0.0 {
                v.fade.gain = 0.0;
            }
            v.fade.toward(false, if seconds > 0.0 { seconds } else { DECLICK });
        }
    }

    /// 这一段完了：`seconds` 秒里淡出，声部空出来。
    fn splice_out(&mut self, note: NoteRef, seconds: f64) {
        for v in &mut self.voices {
            if v.held && !v.fade.out && v.key == Some(note.key) && v.channel == note.channel {
                v.fade.toward(true, seconds.max(DECLICK));
            }
        }
    }
}

impl Playable for YinseSynth {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        self.wide = vec![0.0; (0.011 * spec.sample_rate) as usize];
        self.wide_at = 0;
        let n = Self::polyphony(self.loaded);
        self.voices = (0..n).map(|i| self.new_voice(self.seed.wrapping_mul(i as u64 + 1) ^ 0xD1B5_4A32_D192_ED03)).collect();
    }

    fn set_tempo(&mut self, bpm: f64) {
        if bpm > 0.0 {
            self.bpm = bpm;
        }
    }

    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        let velocity = (f64::from(velocity) * if accent { 1.2 } else { 1.0 }).clamp(0.0, 1.0);
        let p = &self.loaded.patch;
        if p.voice.mono {
            // 连着的：上一个音还按着，或者刚松开（一个音紧接一个音写的谱，松开和按下在同一刻）
            let legato = p.voice.legato && self.voices[0].sounding() && (self.voices[0].held || self.voices[0].since_off < 0.012);
            self.start(0, note, velocity, legato);
            return;
        }
        // 同一个键还在响：就地重新起；不然找空的，没有空的抢最早松开（或最早起）的
        // （正在淡出的那个让它淡完：接起来的几段里同一层可以接它自己）
        let same = self.voices.iter().position(|v| v.key == Some(note.key) && v.channel == note.channel && v.sounding() && !v.fade.out);
        let free = self.voices.iter().position(|v| !v.sounding());
        let oldest = || (0..self.voices.len()).min_by_key(|&i| (self.voices[i].held && !self.voices[i].fade.out, self.voices[i].order)).unwrap_or(0);
        let vi = same.or(free).unwrap_or_else(oldest);
        self.start(vi, note, velocity, false);
    }

    fn note_off(&mut self, note: NoteRef, _velocity: f32) {
        for v in &mut self.voices {
            if v.held && v.key == Some(note.key) && v.channel == note.channel {
                v.held = false;
                v.since_off = 0.0;
                for e in &mut v.envs {
                    if e.stage != Stage::Idle {
                        e.gate(false);
                    }
                }
            }
        }
    }

    fn midi(&mut self, message: MidiMessage) {
        match message {
            MidiMessage::PitchBend { channel, value } => self.bend[usize::from(channel.min(15))] = f64::from(value) / 8192.0 * BEND_RANGE,
            MidiMessage::ControlChange { controller: 1, value, .. } => self.hand[0] = f64::from(value) / 127.0,
            MidiMessage::ChannelPressure { pressure, .. } => self.hand[1] = f64::from(pressure) / 127.0,
            // 一个键一个键的触后：只管那个键
            MidiMessage::PolyPressure { channel, note, pressure } => {
                self.voices.iter_mut().filter(|v| v.held && v.key == Some(note) && v.channel == channel).for_each(|v| v.pressed = f64::from(pressure) / 127.0);
            }
            _ => {}
        }
    }

    fn set_param(&mut self, name: &str, value: f64) {
        let loaded = self.loaded;
        if let Some((slot, lo, hi)) = self.params.slot(loaded, name) {
            *slot = value.clamp(lo, hi);
        }
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let frames = buffer.num_frames();
        let gain = 10f64.powf((self.loaded.patch.level_db + self.params.level_db) / 20.0) * 0.35;
        let width = 1.0 + self.params.play[4];
        let wide_k = 1.0 - (-TAU * 200.0 / self.sr).exp();
        let mut over = vec![[0.0f64; 2]; frames * 2];
        let mut at = 0;
        while at < over.len() {
            let n = CONTROL.min(over.len() - at);
            for vi in 0..self.voices.len() {
                if !self.voices[vi].sounding() {
                    continue;
                }
                self.control(vi);
                self.render_voice(vi, &mut over[at..at + n]);
            }
            at += n;
            // 不重新起的 LFO 一直走着（每一小段走一步：一块走一步的话，音量、相位跟着它一格一格地跳）
            let dt = n as f64 / (2.0 * self.sr);
            let (now, want) = (self.touched(), self.want());
            self.touch = Some([0, 1].map(|i| now[i] + (want[i] - now[i]) * (dt / TOUCH).min(1.0)));
            for (i, l) in self.loaded.patch.lfo.iter().enumerate() {
                let rate = l.beats.filter(|b| *b > 0.0).map_or(l.rate, |b| self.bpm / 60.0 / b);
                let next = self.free_lfo[i] + rate * dt;
                self.free_round[i] += next.floor();
                self.free_lfo[i] = next.fract();
            }
        }
        // 降回原来的采样率：半带低通，隔一个取一个
        for f in 0..frames {
            let mut out = [0.0f64; 2];
            for k in 0..2 {
                let s = over[2 * f + k];
                self.hist_at = (self.hist_at + 1) & 63;
                self.hist[0][self.hist_at] = s[0];
                self.hist[1][self.hist_at] = s[1];
                if k == 1 {
                    for (c, o) in out.iter_mut().enumerate() {
                        let h = &self.hist[c];
                        *o = self.fir.iter().enumerate().map(|(t, w)| w * h[(self.hist_at + 64 - t) & 63]).sum();
                    }
                }
            }
            if width != 1.0 {
                let (m, mut sd) = ((out[0] + out[1]) * 0.5, (out[0] - out[1]) * 0.5 * width);
                if width > 1.0 && !self.wide.is_empty() {
                    let n = self.wide.len();
                    let late = self.wide[self.wide_at];
                    self.wide[self.wide_at] = m;
                    self.wide_at = (self.wide_at + 1) % n;
                    // 200 Hz 以下留在中间
                    self.wide_low += (late - self.wide_low) * wide_k;
                    sd += (late - self.wide_low) * 0.7 * (width - 1.0);
                }
                out = [m + sd, m - sd];
            }
            for (c, o) in out.iter().enumerate().take(buffer.num_channels()) {
                buffer.channel_mut(c)[f] = (o * gain) as f32;
            }
        }
    }
}

// —— 层：几个模式叠成一件乐器 ——
//
// 文件里写 `"layers": [ { "base": …, … }, … ]`（最多四层）：每层是一个完整的模式（照 `base`，或者整个写出来），
// 弹同一个音，声音加在一起——"或"。每层另外可以写：`gain_db`、`transpose`（半音）、`keys: [低, 高]`（只在这个音区响）、
// `velocities: [轻, 重]`（只在这个力度范围响）。宏按名字跨层共用：一个名字同时动所有有这个宏的层。
// 不写 `layers` 的文件就是一层。

pub const MAX_LAYERS: usize = 4;

pub struct Layer {
    pub loaded: Loaded,
    /// 这一层自己的效果器（在这一层的音量之前）。
    pub effects: Vec<muser_core::EffectSlot>,
    /// 这一层分多少去辅助效果器（0…1），从哪分：自己的效果器之前（`send_pre`），还是之后（过了效果器和音量）。
    pub send: f64,
    pub send_pre: bool,
    pub gain_db: f64,
    pub transpose: i32,
    pub keys: (u8, u8),
    pub velocities: (f64, f64),
}

/// 调制轮、触后跟着手走，慢这么久（秒）。
const TOUCH: f64 = 0.01;

/// 硬接的时候也淡这么久（秒），不然断口是一声"咔"。
const DECLICK: f64 = 0.002;

/// 把几层按时间接起来：按下键先响第一段，再换第二段……每个音各走各的。没写进 `steps` 的层照旧一直响。
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Splice {
    pub steps: Vec<SpliceStep>,
    /// 走完最后一段回到第一段。
    #[serde(default, rename = "loop")]
    pub looped: bool,
}

/// 一段：第几层（1 起）、响多久（`seconds` 或 `beats`；都不写 = 一直响到松手，只能是最后一段）、
/// 完了以后用多久换到下一段（`fade`，和长度一个单位；下一段在换的开头进来）。
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpliceStep {
    pub layer: usize,
    #[serde(default)]
    pub seconds: Option<f64>,
    #[serde(default)]
    pub beats: Option<f64>,
    #[serde(default)]
    pub fade: f64,
}

impl SpliceStep {
    fn length(&self) -> Option<f64> {
        self.seconds.or(self.beats)
    }
    /// 一秒是几个单位（写秒的是 1，写拍的看速度）。
    fn per_second(&self, bpm: f64) -> f64 {
        if self.beats.is_some() {
            bpm / 60.0
        } else {
            1.0
        }
    }
}

impl Splice {
    fn check(&self, layers: usize) -> Result<(), String> {
        if self.steps.len() < 2 && !self.looped || self.steps.is_empty() || self.steps.len() > 64 {
            return Err("steps: a list of 2 to 64 steps (one is enough with \"loop\": true)".into());
        }
        for (i, s) in self.steps.iter().enumerate() {
            let at = |what: &str| Err(format!("steps[{i}]: {what}"));
            if !(1..=layers).contains(&s.layer) {
                return at(&format!("layer {} (this instrument has {layers}: 1 … {layers})", s.layer));
            }
            if s.seconds.is_some() && s.beats.is_some() {
                return at("write seconds or beats, not both");
            }
            match s.length() {
                None if self.looped || i + 1 < self.steps.len() => {
                    return at("needs a length (seconds or beats); only the last step of a splice that does not loop may go without");
                }
                None if s.fade != 0.0 => return at("the last step has nothing to fade into"),
                Some(l) if !(0.005..=600.0).contains(&l) => return at("seconds / beats: 0.005 … 600"),
                Some(l) if !(0.0..=l).contains(&s.fade) => return at("fade: from 0 to the step's own length"),
                _ => {}
            }
        }
        Ok(())
    }
}

/// 一个按着的音走到接起来的第几段、在这一段里过了多久（这一段的单位）。
struct Walk {
    note: NoteRef,
    velocity: f32,
    accent: bool,
    step: usize,
    at: f64,
}

/// 一件乐器：一层或几层。
pub struct Instrument {
    pub name: String,
    pub description: String,
    /// 做什么用的（[`KINDS`]）；没写是空的。
    pub kind: String,
    pub range: Option<(u8, u8)>,
    pub layers: Vec<Layer>,
    /// 按时间接起来的几层（没写就是几层一起响）。
    pub splice: Option<Splice>,
    /// 几层各占一个角，一个点在中间走（见 [`crate::vector`]）。
    pub vector: Option<Vector>,
    /// 几层加在一起以后过的效果器。
    pub common: Vec<muser_core::EffectSlot>,
    /// 辅助效果器：各层照自己的 `send` 分一路过来，过完加回总的声音里（和公共效果器并排，不串着）。
    pub aux: Vec<muser_core::EffectSlot>,
    /// 琶音器（开着才有）。
    pub arp: Option<crate::arp::ArpSetup>,
    /// 整件的音量（已经加在每层的音量里了；从效果器之前分去辅助的那一路不过层的音量，单独乘它）。
    pub level_db: f64,
    pub path: PathBuf,
    deps: Vec<(PathBuf, String)>,
}

impl Instrument {
    pub fn polyphony(&self) -> usize {
        self.layers.iter().map(|l| YinseSynth::polyphony(&l.loaded)).max().unwrap_or(1)
    }

    /// 各层的宏的名字（同名的只算一次）。
    pub fn macro_names(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for m in self.layers.iter().flat_map(|l| &l.loaded.patch.macros).filter(|m| !m.name.is_empty()) {
            if !out.contains(&m.name.as_str()) {
                out.push(&m.name);
            }
        }
        out
    }

    /// 一句话：几层、几个振荡器、几张表。
    pub fn summary(&self) -> String {
        let p = |f: fn(&SynthPatch) -> usize| self.layers.iter().map(|l| f(&l.loaded.patch)).sum::<usize>();
        format!(
            "{}{} oscillator(s), {} table(s), {} LFO(s), {} modulation(s)",
            if self.layers.len() > 1 { format!("{} layers, ", self.layers.len()) } else { String::new() },
            p(|x| x.osc.len()),
            p(|x| x.tables.len()),
            p(|x| x.lfo.len()),
            p(|x| x.mods.len())
        )
    }
}

fn instrument_from(mut doc: Value, path: &Path, mut deps: Vec<(PathBuf, String)>) -> Result<Instrument, String> {
    let origin = path.display().to_string();
    let whole = (0u8, 127u8);
    let Some(list) = doc.get_mut("layers").map(Value::take) else {
        let loaded = build(doc, path, deps)?;
        let p = &loaded.patch;
        check_effects(&p.effects, &format!("'{origin}': "))?;
        if let Some(a) = &p.arp {
            a.check().map_err(|e| format!("'{origin}': {e}"))?;
        }
        return Ok(Instrument {
            arp: p.arp.clone().filter(|a| a.on),
            splice: None,
            vector: None,
            common: Vec::new(),
            aux: Vec::new(),
            level_db: 0.0,
            name: p.name.clone(),
            description: p.description.clone(),
            kind: p.kind.clone(),
            range: p.range,
            path: path.to_path_buf(),
            deps: loaded.deps.clone(),
            layers: vec![Layer {
                effects: loaded.patch.effects.clone(),
                send: 0.0,
                send_pre: false,
                loaded,
                gain_db: 0.0,
                transpose: 0,
                keys: whole,
                velocities: (0.0, 1.0),
            }],
        });
    };
    let list = list
        .as_array()
        .cloned()
        .filter(|l| (1..=MAX_LAYERS).contains(&l.len()))
        .ok_or_else(|| format!("'{origin}': `layers` is a list of one to {MAX_LAYERS} layers"))?;
    if doc.get("osc").is_some() || doc.get("tables").is_some() {
        return Err(format!("'{origin}': an instrument with `layers` keeps its oscillators and tables inside the layers"));
    }
    if doc["format"] != FORMAT {
        return Err(format!("'{origin}' is not a yinse synth (format {FORMAT})"));
    }
    if let Some(v) = doc["version"].as_u64().filter(|v| *v > u64::from(VERSION)) {
        return Err(format!("'{origin}' was written by a newer muser (version {v}, this muser reads up to {VERSION}): update muser"));
    }
    let name = doc["name"].as_str().ok_or_else(|| format!("'{origin}': needs a name"))?.to_string();
    let pair = |v: &Value| -> Option<(f64, f64)> { Some((v.get(0)?.as_f64()?, v.get(1)?.as_f64()?)) };
    // 整件的音量（`level_db`）加在每一层上
    let overall = doc["level_db"].as_f64().unwrap_or(0.0);
    let mut layers = Vec::new();
    for (i, mut layer) in list.into_iter().enumerate() {
        let o = layer.as_object_mut().ok_or_else(|| format!("'{origin}': layers[{i}] must be an object"))?;
        let take = |o: &mut serde_json::Map<String, Value>, k: &str| o.remove(k).unwrap_or(Value::Null);
        let (gain, transpose, keys, vels) = (take(o, "gain_db"), take(o, "transpose"), take(o, "keys"), take(o, "velocities"));
        let (send, send_pre) = (take(o, "send").as_f64().unwrap_or(0.0).clamp(0.0, 1.0), take(o, "send_pre").as_bool().unwrap_or(false));
        let bad = |what: &str| format!("'{origin}': layers[{i}].{what}");
        let keys = match &keys {
            Value::Null => whole,
            v => pair(v)
                .filter(|(a, b)| a <= b && *b <= 127.0 && *a >= 0.0)
                .map(|(a, b)| (a as u8, b as u8))
                .ok_or_else(|| bad("keys: [lowest, highest] MIDI keys"))?,
        };
        let velocities = match &vels {
            Value::Null => (0.0, 1.0),
            v => pair(v).filter(|(a, b)| a <= b && *b <= 1.0 && *a >= 0.0).ok_or_else(|| bad("velocities: [softest, hardest] between 0 and 1"))?,
        };
        o.entry("format").or_insert_with(|| Value::String(FORMAT.into()));
        o.entry("name").or_insert_with(|| Value::String(format!("{name} #{}", i + 1)));
        let mut own = Vec::new();
        let mut merged = document_value(layer, path, &mut own, 0).map_err(|e| format!("layers[{i}]: {e}"))?;
        // 整件的大旋钮（最外面的 `play`）管每一层
        if let Some(top) = doc.get("play").and_then(Value::as_object) {
            if !merged["play"].is_object() {
                merged["play"] = json_object();
            }
            for (k, v) in top {
                merged["play"][k] = v.clone();
            }
        }
        let loaded = build(merged, path, own).map_err(|e| format!("layers[{i}]: {e}"))?;
        deps.extend(loaded.deps.iter().cloned());
        check_effects(&loaded.patch.effects, &format!("'{origin}': layers[{i}]."))?;
        layers.push(Layer {
            send,
            send_pre,
            effects: loaded.patch.effects.clone(),
            loaded,
            gain_db: (gain.as_f64().unwrap_or(0.0) + overall).clamp(-60.0, 24.0),
            transpose: transpose.as_i64().unwrap_or(0).clamp(-48, 48) as i32,
            keys,
            velocities,
        });
    }
    let splice: Option<Splice> = match doc.get("splice") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| format!("'{origin}': splice: {e}"))?),
    };
    if let Some(s) = &splice {
        s.check(layers.len()).map_err(|e| format!("'{origin}': splice.{e}"))?;
    }
    let vector: Option<Vector> = match doc.get("vector") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| format!("'{origin}': vector: {e}"))?),
    };
    if let Some(v) = &vector {
        v.check(layers.len()).map_err(|e| format!("'{origin}': vector: {e}"))?;
    }
    let common: Vec<muser_core::EffectSlot> = match doc.get("effects") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("'{origin}': effects: {e}"))?,
    };
    check_effects(&common, &format!("'{origin}': "))?;
    let aux: Vec<muser_core::EffectSlot> = match doc.get("aux") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("'{origin}': aux: {e}"))?,
    };
    check_effects(&aux, &format!("'{origin}': aux: "))?;
    let arp: Option<crate::arp::ArpSetup> = match doc.get("arp") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|e| format!("'{origin}': arp: {e}"))?),
    };
    if let Some(a) = &arp {
        a.check().map_err(|e| format!("'{origin}': {e}"))?;
    }
    Ok(Instrument {
        arp: arp.filter(|a| a.on),
        splice,
        vector,
        common,
        aux,
        level_db: overall,
        name,
        description: doc["description"].as_str().unwrap_or("").to_string(),
        kind: doc["kind"].as_str().filter(|k| KINDS.contains(k)).unwrap_or("").to_string(),
        range: doc.get("range").and_then(pair).map(|(a, b)| (a.clamp(0.0, 127.0) as u8, b.clamp(0.0, 127.0) as u8)),
        layers,
        path: path.to_path_buf(),
        deps,
    })
}

/// 整件乐器的参数：每层一份。名字前面写 `2.` 只管第二层（`"2.cutoff"`、`"2.table1"`）；不写就是所有有这个参数的层
///（`table1` / `table2` 不写是第一层）。
#[derive(Clone, Copy)]
pub struct Params {
    pub layers: [SynthParams; MAX_LAYERS],
    /// 不过效果器（`"@dry": true`）：`muser yinse check` 量音色自己的起音和收尾的时候用。
    pub dry: bool,
    /// 音色自己的琶音器先不走（`"@arp": false`：演奏的页面上由那里的开关管）。
    pub no_arp: bool,
}

/// 一个参数名管哪几层、在层里叫什么。
fn layers_of(count: usize, name: &str) -> (std::ops::Range<usize>, &str) {
    if let Some((n, rest)) = name.split_once('.') {
        if let Some(i) = n.parse::<usize>().ok().filter(|i| (1..=count).contains(i)) {
            return (i - 1..i, rest);
        }
    }
    if TABLE_PARAMS.contains(&name) {
        return (0..1, name);
    }
    (0..count, name)
}

impl Params {
    pub fn of(inst: &Instrument) -> Self {
        let mut layers = [SynthParams::of(&inst.layers[0].loaded); MAX_LAYERS];
        for (i, l) in inst.layers.iter().enumerate() {
            layers[i] = SynthParams::of(&l.loaded);
        }
        Self { layers, dry: false, no_arp: false }
    }

    pub fn apply(&mut self, inst: &Instrument, params: &muser_core::InstrumentParams) -> Result<(), String> {
        if params.get("@dry").and_then(serde_json::Value::as_bool) == Some(true) {
            self.dry = true;
        }
        for (k, v) in params.iter().filter(|(k, _)| !k.starts_with('@')) {
            let (which, name) = layers_of(inst.layers.len(), k);
            if name.starts_with("vector_") && (inst.vector.is_none() || k != name) {
                return Err(format!(
                    "parameter '{k}': vector_x, vector_y and vector_depth are for a whole instrument with a point between its layers (`vector` in its file)"
                ));
            }
            let mut one = muser_core::InstrumentParams::new();
            one.insert(name.to_string(), v.clone());
            let mut hit = false;
            for i in which {
                let loaded = &inst.layers[i].loaded;
                if TABLE_PARAMS.contains(&name) || self.layers[i].slot(loaded, name).is_some() {
                    self.layers[i].apply(loaded, &one).map_err(|e| e.replace(&format!("'{name}'"), &format!("'{k}'")))?;
                    hit = true;
                }
            }
            if !hit {
                let mut names: Vec<String> =
                    PLAY.iter().chain(PARAMS.iter()).map(|p| p.0.to_string()).chain(TABLE_PARAMS.iter().map(|s| (*s).to_string())).collect();
                names.extend(inst.macro_names().iter().map(|m| (*m).to_string()));
                return Err(format!(
                    "unknown parameter '{k}' (this instrument takes: {}{})",
                    names.join(", "),
                    if inst.layers.len() > 1 { "; `2.<name>` for one layer only" } else { "" }
                ));
            }
        }
        Ok(())
    }

    /// 一个参数现在的值和范围（几层都有的取头一层的）。
    pub fn value(&self, inst: &Instrument, name: &str) -> Option<(f64, f64, f64)> {
        let (which, short) = layers_of(inst.layers.len(), name);
        if short.starts_with("vector_") && (inst.vector.is_none() || short != name) {
            return None;
        }
        let mut copy = *self;
        which.into_iter().find_map(|i| copy.layers[i].slot(&inst.layers[i].loaded, short).map(|(v, lo, hi)| (*v, lo, hi)))
    }
}

struct FxMod {
    layer: usize,
    wire: Wire,
    chain: u8,
    index: usize,
    param: String,
    base: f64,
    range: (f64, f64),
    last: f64,
}

/// 一小段从多响走到多响。
fn lean(buffer: &mut AudioBuffer<f32>, (from, to): (f32, f32)) {
    if from == 1.0 && to == 1.0 {
        return;
    }
    let step = (to - from) / buffer.num_frames().max(1) as f32;
    for c in 0..buffer.num_channels().min(2) {
        buffer.channel_mut(c).iter_mut().enumerate().for_each(|(i, v)| *v *= from + step * i as f32);
    }
}

/// 演奏一件乐器：每层一台 [`YinseSynth`]，声音加在一起。
pub struct Layered {
    inst: &'static Instrument,
    synths: Vec<YinseSynth>,
    gains: Vec<f32>,
    scratch: AudioBuffer<f32>,
    /// 每层的效果器、几层加起来以后的效果器（prepare 的时候建；换了速度重建——延迟的拍子跟着速度）。
    fx: Vec<Vec<crate::effects::Fx>>,
    common: Vec<crate::effects::Fx>,
    aux: Vec<crate::effects::Fx>,
    aux_buf: AudioBuffer<f32>,
    /// 管效果器参数的调制：（哪一层的来源, 来源, 哪一串, 第几个, 参数, 多少, 文件里写的值, 最小, 最大）和每个参数上回设成多少。
    fx_mods: Vec<FxMod>,
    dry: bool,
    /// 音色自己的琶音器和它一小段一小段算的时候用的缓冲。
    arp: Option<crate::arp::Arp>,
    piece: AudioBuffer<f32>,
    /// 接起来的几段：按着的音各走到哪了。
    walks: Vec<Walk>,
    /// 四角转圈：点走到哪了，每层这一小段从多响走到多响（没有的一直是 1）。
    vector: VectorState,
    lean: [(f32, f32); MAX_LAYERS],
    leaning: bool,
    /// 大旋钮"空间"用的厅（拧起来了才建）和它的那一路。
    hall: Vec<crate::effects::Fx>,
    hall_buf: AudioBuffer<f32>,
    spec: Option<ProcessSpec>,
    bpm: f64,
}

impl Layered {
    pub fn new(inst: &'static Instrument, params: Params) -> Self {
        let synths = inst.layers.iter().enumerate().map(|(i, l)| YinseSynth::new(&l.loaded, params.layers[i])).collect();
        let gains = inst.layers.iter().map(|l| 10f32.powf(l.gain_db as f32 / 20.0)).collect();
        Self {
            inst,
            synths,
            gains,
            scratch: AudioBuffer::new(2, 1),
            fx: Vec::new(),
            common: Vec::new(),
            aux: Vec::new(),
            aux_buf: AudioBuffer::new(2, 1),
            fx_mods: Vec::new(),
            dry: params.dry,
            arp: inst.arp.clone().filter(|_| !params.no_arp).map(crate::arp::Arp::new),
            piece: AudioBuffer::new(2, 64),
            walks: Vec::new(),
            vector: VectorState::default(),
            lean: [(1.0, 1.0); MAX_LAYERS],
            leaning: false,
            hall: Vec::new(),
            hall_buf: AudioBuffer::new(2, 1),
            spec: None,
            bpm: 120.0,
        }
    }

    /// 各层、各层的效果器、公共的和辅助的效果器（没有"空间"那个厅）。
    fn process_dry(&mut self, buffer: &mut AudioBuffer<f32>) {
        let frames = buffer.num_frames();
        let stereo = buffer.num_channels() >= 2;
        if stereo && !self.aux.is_empty() {
            self.process_with_aux(buffer);
            return;
        }
        // 每层：合成 → 这一层的效果器 → 这一层的音量；加在一起 → 公共的效果器
        self.synths[0].process(buffer);
        lean(buffer, self.lean[0]);
        if stereo {
            if let Some(fx) = self.fx.first_mut() {
                fx.iter_mut().for_each(|f| f.process(buffer));
            }
        }
        if self.gains[0] != 1.0 {
            for c in 0..buffer.num_channels().min(2) {
                buffer.channel_mut(c).iter_mut().for_each(|v| *v *= self.gains[0]);
            }
        }
        if self.synths.len() > 1 {
            if self.scratch.num_frames() != frames {
                self.scratch = AudioBuffer::new(2, frames);
            }
            for i in 1..self.synths.len() {
                self.synths[i].process(&mut self.scratch);
                lean(&mut self.scratch, self.lean[i]);
                if let Some(fx) = self.fx.get_mut(i) {
                    fx.iter_mut().for_each(|f| f.process(&mut self.scratch));
                }
                for c in 0..buffer.num_channels().min(2) {
                    for (o, v) in buffer.channel_mut(c).iter_mut().zip(self.scratch.channel(c)) {
                        *o += v * self.gains[i];
                    }
                }
            }
        }
        if stereo {
            self.common.iter_mut().for_each(|f| f.process(buffer));
        }
    }

    /// 有辅助效果器的走法：每层分一路（效果器前或后）到辅助那一串，过完加回总的声音里。
    fn process_with_aux(&mut self, buffer: &mut AudioBuffer<f32>) {
        let frames = buffer.num_frames();
        if self.scratch.num_frames() != frames {
            self.scratch = AudioBuffer::new(2, frames);
        }
        if self.aux_buf.num_frames() != frames {
            self.aux_buf = AudioBuffer::new(2, frames);
        }
        self.aux_buf.clear();
        let overall = 10f32.powf(self.inst.level_db as f32 / 20.0);
        for i in 0..self.synths.len() {
            let asked = self.synths[i].params.send;
            let (send, pre) = (if asked >= 0.0 { asked } else { self.inst.layers[i].send } as f32, self.inst.layers[i].send_pre);
            self.synths[i].process(&mut self.scratch);
            lean(&mut self.scratch, self.lean[i]);
            let tap = |aux: &mut AudioBuffer<f32>, from: &AudioBuffer<f32>, k: f32| {
                for c in 0..2 {
                    for (a, v) in aux.channel_mut(c).iter_mut().zip(from.channel(c)) {
                        *a += v * k;
                    }
                }
            };
            if pre && send > 0.0 {
                tap(&mut self.aux_buf, &self.scratch, send * overall);
            }
            if let Some(fx) = self.fx.get_mut(i) {
                fx.iter_mut().for_each(|f| f.process(&mut self.scratch));
            }
            if !pre && send > 0.0 {
                tap(&mut self.aux_buf, &self.scratch, send * self.gains[i]);
            }
            for c in 0..2 {
                for (o, v) in buffer.channel_mut(c).iter_mut().zip(self.scratch.channel(c)) {
                    *o = if i == 0 { v * self.gains[i] } else { *o + v * self.gains[i] };
                }
            }
        }
        self.common.iter_mut().for_each(|f| f.process(buffer));
        self.aux.iter_mut().for_each(|f| f.process(&mut self.aux_buf));
        for c in 0..2 {
            for (o, v) in buffer.channel_mut(c).iter_mut().zip(self.aux_buf.channel(c)) {
                *o += v;
            }
        }
    }

    fn build_effects(&mut self) {
        let Some(spec) = self.spec else { return };
        if self.dry {
            return;
        }
        let chain = |list: &[muser_core::EffectSlot]| crate::effects::build_chain(list, &spec, self.bpm).unwrap_or_default();
        self.fx = self.inst.layers.iter().map(|l| chain(&l.effects)).collect();
        self.common = chain(&self.inst.common);
        self.aux = chain(&self.inst.aux);
        // 管效果器参数的调制：找到它管的那个效果器，记下文件里写的值和范围
        self.fx_mods.clear();
        for (li, l) in self.inst.layers.iter().enumerate() {
            for (wire, chain, index, param) in &l.loaded.fx_mods {
                let list = match *chain {
                    0 => &l.effects,
                    1 => &self.inst.common,
                    VECTOR => continue,
                    _ => &self.inst.aux,
                };
                let Some(slot) = list.get(*index) else { continue };
                let Some(p) = muser_core::effect_spec(slot.effect.type_name()).and_then(|s| s.params.iter().find(|p| p.name == param)) else { continue };
                let base = serde_json::to_value(slot).ok().and_then(|v| v[param.as_str()].as_f64()).unwrap_or(p.default);
                self.fx_mods.push(FxMod {
                    layer: li,
                    wire: *wire,
                    chain: *chain,
                    index: *index,
                    param: param.clone(),
                    base,
                    range: (p.min, p.max),
                    last: f64::NAN,
                });
            }
        }
    }

    /// 每一块开头：管效果器参数的调制算一遍（同一个参数上的几条加起来），变了才去拧。
    fn move_effects(&mut self) {
        for i in 0..self.fx_mods.len() {
            let m = &self.fx_mods[i];
            let same = |o: &FxMod| o.chain == m.chain && o.index == m.index && o.param == m.param && (m.chain != 0 || o.layer == m.layer);
            if self.fx_mods[..i].iter().any(same) {
                continue;
            }
            let total: f64 = self.fx_mods.iter().filter(|o| same(o)).map(|o| self.synths[o.layer].slow(&o.wire)).sum();
            let value = (m.base + total).clamp(m.range.0, m.range.1);
            if (value - m.last).abs() > 1e-6 || m.last.is_nan() {
                let (chain, layer, index, param) = (m.chain, m.layer, m.index, m.param.clone());
                let fx = match chain {
                    0 => self.fx.get_mut(layer).and_then(|c| c.get_mut(index)),
                    1 => self.common.get_mut(index),
                    _ => self.aux.get_mut(index),
                };
                if let Some(f) = fx {
                    f.set_param(&param, value);
                }
                self.fx_mods[i].last = value;
            }
        }
    }

    /// 这个音在第 i 层弹哪个键（不在这一层的音区里就不弹）。
    fn key_in(&self, i: usize, note: NoteRef) -> Option<NoteRef> {
        let l = &self.inst.layers[i];
        (l.keys.0..=l.keys.1).contains(&note.key).then(|| NoteRef { key: (i32::from(note.key) + l.transpose).clamp(0, 127) as u8, ..note })
    }
}

impl Playable for Layered {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.synths.iter_mut().for_each(|s| s.prepare(spec));
        self.scratch = AudioBuffer::new(2, spec.max_block_size.max(1));
        self.spec = Some(ProcessSpec { num_channels: 2, ..*spec });
        self.build_effects();
    }

    fn set_tempo(&mut self, bpm: f64) {
        self.synths.iter_mut().for_each(|s| s.set_tempo(bpm));
        let any = self.inst.common.len() + self.inst.aux.len() + self.inst.layers.iter().map(|l| l.effects.len()).sum::<usize>() > 0;
        if bpm > 0.0 && (bpm - self.bpm).abs() > 1e-9 {
            self.bpm = bpm;
            if any {
                self.build_effects();
            }
        }
    }

    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        // 有琶音器：键交给它，它到时候再弹
        match &mut self.arp {
            Some(a) => a.note_on(note.key, velocity * if accent { 1.15 } else { 1.0 }),
            None => self.layers_on(note, velocity, accent),
        }
    }

    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        match &mut self.arp {
            Some(a) => a.note_off(note.key),
            None => self.layers_off(note, velocity),
        }
    }

    fn midi(&mut self, message: MidiMessage) {
        self.synths.iter_mut().for_each(|s| s.midi(message));
    }

    fn set_param(&mut self, name: &str, value: f64) {
        let (which, short) = layers_of(self.synths.len(), name);
        for i in which {
            self.synths[i].set_param(short, value);
        }
    }

    fn motion(&self) -> Option<Motions> {
        let mut layers: Vec<_> = self.synths.iter().map(YinseSynth::motion).collect();
        // 效果器的参数被推了多少：不分哪个音，没有音在响的时候不报
        for m in &self.fx_mods {
            if let Some(l) = &mut layers[m.layer] {
                let chain = ["effects", "common", "aux"][usize::from(m.chain.min(2))];
                l.mods.insert(format!("{chain}{}.{}", m.index + 1, m.param), if m.last.is_nan() { 0.0 } else { m.last - m.base });
            }
        }
        Some(Motions { layers, point: self.inst.vector.is_some().then(|| self.vector.point()) })
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        // 有琶音器、有接起来的几段、有四角转圈：64 个样本一小段地算，每段开头把该弹、该放、该换的给各层（一毫秒多一格，够准了）
        if (self.arp.is_some() || self.inst.splice.is_some() || self.inst.vector.is_some()) && buffer.num_channels() >= 2 {
            let (frames, sr) = (buffer.num_frames(), self.spec.map_or(48_000.0, |s| s.sample_rate));
            let mut at = 0;
            while at < frames {
                let n = 64.min(frames - at);
                let mut events = Vec::new();
                if let Some(a) = &mut self.arp {
                    a.advance(n, sr, self.bpm, &mut |e| events.push(e));
                }
                for e in events {
                    match e {
                        crate::arp::Event::On(k, v) => self.layers_on(NoteRef { channel: 0, key: k, id: None }, v, false),
                        crate::arp::Event::Off(k) => self.layers_off(NoteRef { channel: 0, key: k, id: None }, 0.0),
                    }
                }
                self.walk(n as f64 / sr);
                if let Some(v) = &self.inst.vector {
                    // 音色里写的 + 工程里画的 + 调制推的
                    let mut at = [v.x, v.y, v.depth];
                    for (k, axis) in ["x", "y", "depth"].iter().enumerate() {
                        at[k] += self.synths[0].params.vector[k];
                        for (l, s) in self.inst.layers.iter().zip(&self.synths) {
                            at[k] += l.loaded.fx_mods.iter().filter(|m| m.1 == VECTOR && m.3 == *axis).map(|m| s.slow(&m.0)).sum::<f64>();
                        }
                    }
                    let to = self.vector.step(v, at.map(|p| p.clamp(0.0, 1.0)), self.synths.len(), self.bpm, n as f64 / sr);
                    for (l, g) in self.lean.iter_mut().zip(to) {
                        *l = (if !self.leaning { g } else { l.1 }, g);
                    }
                    self.leaning = true;
                }
                if self.piece.num_frames() != n {
                    self.piece = AudioBuffer::new(2, n);
                }
                let mut piece = std::mem::replace(&mut self.piece, AudioBuffer::new(2, 1));
                self.process_whole(&mut piece);
                for c in 0..2 {
                    buffer.channel_mut(c)[at..at + n].copy_from_slice(piece.channel(c));
                }
                self.piece = piece;
                at += n;
            }
            return;
        }
        self.process_whole(buffer);
    }
}

impl Layered {
    /// 这个音、这个力度在第 i 层弹哪个键。
    fn heard_in(&self, i: usize, note: NoteRef, velocity: f32) -> Option<NoteRef> {
        let (lo, hi) = self.inst.layers[i].velocities;
        self.key_in(i, note).filter(|_| (lo..=hi).contains(&f64::from(velocity)))
    }

    fn layers_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        let inst = self.inst;
        let steps = inst.splice.as_ref().map_or(&[][..], |s| &s.steps);
        let spliced = |i: usize| steps.iter().any(|s| s.layer == i + 1);
        for i in (0..self.synths.len()).filter(|i| !spliced(*i)) {
            if let Some(n) = self.heard_in(i, note, velocity) {
                self.synths[i].note_on(n, velocity, accent);
            }
        }
        let Some(first) = steps.first() else { return };
        // 接起来的层里有单声部的：新的音把旧的接过去，旧的不再往下走（同一个键再按也是从头走）
        let mono = steps.iter().any(|s| inst.layers[s.layer - 1].loaded.patch.voice.mono);
        let same = |a: NoteRef| a.key == note.key && a.channel == note.channel;
        for w in self.walks.extract_if(.., |w| mono || same(w.note)).collect::<Vec<_>>() {
            for i in (0..self.synths.len()).filter(|i| spliced(*i)) {
                if let Some(n) = self.key_in(i, w.note) {
                    self.synths[i].note_off(n, 0.0);
                }
            }
        }
        if let Some(n) = self.heard_in(first.layer - 1, note, velocity) {
            self.synths[first.layer - 1].splice_in(n, velocity, accent, 0.0);
        }
        self.walks.push(Walk { note, velocity, accent, step: 0, at: 0.0 });
    }

    /// 按着的音往前走 dt 秒：一段到头了，换下一段。
    fn walk(&mut self, dt: f64) {
        let inst = self.inst;
        let Some(splice) = &inst.splice else { return };
        let mut walks = std::mem::take(&mut self.walks);
        walks.retain_mut(|w| {
            let step = &splice.steps[w.step];
            let rate = step.per_second(self.bpm);
            let end = step.length().unwrap_or(f64::INFINITY);
            if w.at < end {
                w.at += dt * rate;
                return true;
            }
            let fade = step.fade / rate;
            if let Some(n) = self.key_in(step.layer - 1, w.note) {
                self.synths[step.layer - 1].splice_out(n, fade);
            }
            let next = if w.step + 1 < splice.steps.len() { w.step + 1 } else { 0 };
            if next == 0 && !splice.looped {
                return false;
            }
            // 多走的那一点带到下一段里：循环久了不会越走越慢
            let over = (w.at - end) / rate;
            let to = &splice.steps[next];
            (w.step, w.at) = (next, (over + dt) * to.per_second(self.bpm));
            if let Some(n) = self.heard_in(to.layer - 1, w.note, w.velocity) {
                self.synths[to.layer - 1].splice_in(n, w.velocity, w.accent, fade);
            }
            true
        });
        self.walks = walks;
    }

    fn layers_off(&mut self, note: NoteRef, velocity: f32) {
        self.walks.retain(|w| w.note.key != note.key || w.note.channel != note.channel);
        for i in 0..self.synths.len() {
            if let Some(n) = self.key_in(i, note) {
                self.synths[i].note_off(n, velocity);
            }
        }
    }

    /// 一块声音：各层、效果器、"空间"。
    fn process_whole(&mut self, buffer: &mut AudioBuffer<f32>) {
        if !self.fx_mods.is_empty() {
            self.move_effects();
        }
        self.process_dry(buffer);
        if self.dry {
            return;
        }
        // 大旋钮"空间"：整件的声音分一路进一个厅，加回来（各层里拧得最大的那个算数）
        let space = self.synths.iter().map(|s| s.params.play[5]).fold(0.0f64, f64::max) as f32;
        if buffer.num_channels() < 2 || (space <= 0.0 && self.hall.is_empty()) {
            return;
        }
        let Some(spec) = self.spec else { return };
        if self.hall.is_empty() {
            let slot: muser_core::EffectSlot =
                serde_json::from_value(serde_json::json!({ "type": "reverb", "mix": 1.0, "decay_seconds": 2.6, "size": 0.75, "damping": 0.5 }))
                    .expect("a reverb");
            self.hall = crate::effects::build_chain(&[slot], &spec, self.bpm).unwrap_or_default();
        }
        let frames = buffer.num_frames();
        if self.hall_buf.num_frames() != frames {
            self.hall_buf = AudioBuffer::new(2, frames);
        }
        // 进厅的量：0.3 上下是"有一点"，1 是厅和干声差不多响；干声跟着让一点，整件的响度大致不变（量过：拧到头 +1 dB 上下）
        let (k, dry) = (space * space * 0.45, 1.0 - 0.35 * space);
        for c in 0..2 {
            for (h, v) in self.hall_buf.channel_mut(c).iter_mut().zip(buffer.channel_mut(c)) {
                *h = *v * k;
                *v *= dry;
            }
        }
        self.hall.iter_mut().for_each(|f| f.process(&mut self.hall_buf));
        for c in 0..2 {
            for (o, v) in buffer.channel_mut(c).iter_mut().zip(self.hall_buf.channel(c)) {
                *o += v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PATCH: &str = r#"{ "format": "muser-yinse-synth", "version": 1, "name": "test",
      "tables": { "a": { "frames": ["sine", "saw"], "spread": 8 }, "b": "square" },
      "osc": [ { "table": "a", "level": 0.8, "position": 0.2, "unison": { "voices": 5, "detune": 0.2 }, "warp": { "mode": "sync", "amount": 0.1 } },
               { "table": "b", "level": 0.3, "octave": -1 } ],
      "sub": { "level": 0.3 }, "filter": { "model": "lp24", "cutoff": 800, "resonance": 0.3, "keytrack": 0.5 },
      "env": { "amp": { "attack": 0.005, "decay": 0.3, "sustain": 0.6, "release": 0.1 }, "env2": { "decay": 0.2, "sustain": 0 } },
      "lfo": [ { "shape": [[0, 0], [0.25, 1], [1, 0]], "beats": 1 } ],
      "mod": [ { "source": "env2", "target": "filter.cutoff", "amount": 3 }, { "source": "lfo1", "target": "osc1.position", "amount": 0.5 }, { "source": "wob", "target": "osc1.warp", "amount": 0.5 } ],
      "macros": [ { "name": "wob", "value": 0.2 } ] }"#;

    fn play(loaded: &'static Loaded, keys: &[u8], seconds: f64) -> Vec<[f32; 2]> {
        let mut w = YinseSynth::new(loaded, SynthParams::of(loaded));
        w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
        for k in keys {
            w.note_on(NoteRef { channel: 0, key: *k, id: None }, 0.8, false);
        }
        let mut out = Vec::new();
        let blocks = (seconds * 100.0) as usize;
        for b in 0..blocks {
            if b == blocks / 2 {
                for k in keys {
                    w.note_off(NoteRef { channel: 0, key: *k, id: None }, 0.0);
                }
            }
            let mut buf = AudioBuffer::<f32>::new(2, 480);
            w.process(&mut buf);
            out.extend((0..480).map(|i| [buf.channel(0)[i], buf.channel(1)[i]]));
        }
        out
    }

    #[test]
    fn plays_a_patch_and_falls_silent() {
        let inst: &'static Instrument = Box::leak(Box::new(parse(PATCH, Path::new("/tmp/test.yinse.json")).unwrap()));
        let loaded = &inst.layers[0].loaded;
        assert_eq!((loaded.tables.len(), loaded.tables[0].table.num_frames(), loaded.mods.len()), (2, 8, 3));
        let y = play(loaded, &[48, 55], 1.0);
        assert!(y.iter().all(|s| s[0].is_finite() && s[1].is_finite()));
        let rms = |s: &[[f32; 2]]| (s.iter().map(|v| f64::from(v[0]).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
        assert!(rms(&y[2400..20_000]) > 0.01, "sounds while the keys are down");
        assert!(rms(&y[40_000..]) < 1e-4, "silent after the release");
        // 齐奏散开了：左右不一样
        assert!(y[4800..9600].iter().any(|s| (s[0] - s[1]).abs() > 1e-3));
    }

    /// 一个 16 位单声道的 wav：`frames` 帧，每帧 `len` 个样本，第 k 帧是第 k+1 个泛音的正弦，幅度 `amp`。
    fn wav(path: &Path, frames: usize, len: usize, amp: f64) {
        let pcm: Vec<u8> = (0..frames * len)
            .flat_map(|i| ((amp * (TAU * (i / len + 1) as f64 * (i % len) as f64 / len as f64).sin() * 32767.0) as i16).to_le_bytes())
            .collect();
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        for v in [16u32, 0x0001_0001, 48_000, 96_000, 0x0010_0002] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        out.extend_from_slice(&pcm);
        std::fs::write(path, out).unwrap();
    }

    /// 用户的乐器：照库里的一个模式（base），换上自己的 wav，改一个宏的初始值和一样参数；工程里再换一张表。
    #[test]
    fn a_base_another_wavetable_and_a_swap_in_the_project() {
        let dir = std::env::temp_dir().join(format!("muser-synth-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mine")).unwrap();
        std::fs::write(dir.join("base.yinse.json"), PATCH.replace("\"name\": \"test\"", "\"name\": \"test\", \"description\": \"the library's\"")).unwrap();
        wav(&dir.join("mine/mine.wav"), 3, 2048, 0.9);
        wav(&dir.join("quiet.wav"), 2, 600, 0.05);
        std::fs::write(dir.join("quiet.json"), "{}").unwrap();
        let mine = format!(
            r#"{{ "format": "muser-yinse-synth", "name": "mine", "base": "yinse:{}", "tables": {{ "a": {{ "wav": "mine.wav" }} }},
                 "osc": [ {{ "position": 0.5 }} ], "filter": {{ "cutoff": 1200 }}, "macros": {{ "wob": 0.7 }} }}"#,
            dir.join("base.yinse.json").display()
        );
        std::fs::write(dir.join("mine/mine.yinse.json"), &mine).unwrap();
        let inst = load(&dir.join("mine/mine.yinse.json").display().to_string()).unwrap();
        let loaded = &inst.layers[0].loaded;
        let p = &loaded.patch;
        // 自己写的几样换了，别的还是 base 的
        assert_eq!((p.name.as_str(), p.description.as_str(), p.osc.len(), p.osc[0].position, p.osc[0].unison.voices), ("mine", "", 2, 0.5, 5));
        assert_eq!((p.filter.cutoff, p.filter.model.as_str(), p.macros[0].value, p.mods.len()), (1200.0, "lp24", 0.7, 3));
        assert_eq!((loaded.tables[0].table.num_frames(), loaded.tables[0].path.as_deref()), (3, Some(dir.join("mine/mine.wav").as_path())));
        // 它依赖的文件：自己、base、wav（和 wav 旁边的 meta）
        assert!(loaded.deps.iter().any(|d| d.0.ends_with("base.yinse.json")) && loaded.deps.iter().any(|d| d.0.ends_with("mine.wav")));
        // 工程里换表：一张很轻、每帧 600 个样本的表（meta 里没写帧长，默认 2048 就不够一帧——要给对）
        let mut params = SynthParams::of(loaded);
        let swap =
            |file: &str| serde_json::from_value::<muser_core::InstrumentParams>(serde_json::json!({ "table1": dir.join(file).display().to_string() })).unwrap();
        assert!(params.apply(loaded, &swap("quiet.wav")).unwrap_err().contains("shorter than one frame"));
        std::fs::write(dir.join("meta.json"), r#"{ "frame": 600 }"#).unwrap();
        params.apply(loaded, &swap("quiet.wav")).unwrap();
        assert_eq!(params.tables[0].unwrap().table.num_frames(), 2);
        // 响度对齐：幅度 0.9 的表和 0.05 的表读出来一样响
        let rms = |t: &TableData| ((0..512).map(|i| t.table.read(0, 0.0, i as f64 / 512.0).powi(2)).sum::<f64>() / 512.0).sqrt();
        assert!((rms(loaded.tables[0]) - rms(params.tables[0].unwrap())).abs() < 0.01 && (rms(loaded.tables[0]) - 0.5).abs() < 0.01);
        assert!(params
            .apply(loaded, &serde_json::from_value(serde_json::json!({ "table1": "yinse:synth/x/y" })).unwrap())
            .unwrap_err()
            .contains("not a wavetable"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 齐奏不管几个声部、blend 写多少，都得有声音，而且差不多一样响（两个声部、blend 1 的时候曾经是没声的）。
    #[test]
    fn unison_of_any_size_sounds() {
        let rms = |voices: usize, blend: f64| {
            let text = format!(
                r#"{{ "format": "muser-yinse-synth", "name": "u", "tables": {{ "a": "saw" }},
                     "osc": [ {{ "table": "a", "level": 0.8, "unison": {{ "voices": {voices}, "detune": 0.15, "blend": {blend} }} }} ] }}"#
            );
            let inst: &'static Instrument = Box::leak(Box::new(parse(&text, Path::new("/tmp/u.yinse.json")).unwrap()));
            let loaded = &inst.layers[0].loaded;
            let y = play(loaded, &[57], 1.0);
            (y[4800..20_000].iter().map(|v| f64::from(v[0]).powi(2) + f64::from(v[1]).powi(2)).sum::<f64>() / 15_200.0).sqrt()
        };
        let one = rms(1, 0.75);
        for (voices, blend) in [(2, 1.0), (2, 0.0), (3, 1.0), (3, 0.0), (4, 1.0), (4, 0.0), (7, 0.8), (16, 0.5)] {
            let r = rms(voices, blend);
            assert!(r > 0.5 * one && r < 2.0 * one, "{voices} voices, blend {blend}: {r} against {one} for one voice");
        }
    }

    /// 几层叠成一件：各层按自己的音区、移调响；宏按名字跨层共用；`2.` 只管第二层。
    /// 音色自己的琶音器：按着一个和弦，出来的是一个一个的音（响度一起一落）；没有琶音器是一片不断的声音。
    #[test]
    fn an_instrument_with_an_arp_plays_the_chord_note_by_note() {
        let text = |arp: &str| {
            format!(
                r#"{{ "format": "muser-yinse-synth", "name": "a", "tables": {{ "a": "saw" }}, "osc": [ {{ "table": "a", "level": 0.8 }} ],
            "env": {{ "amp": {{ "attack": 0.001, "decay": 0.05, "sustain": 0.6, "release": 0.01 }} }}{arp} }}"#
            )
        };
        let run = |arp: &str| -> Vec<f64> {
            let inst: &'static Instrument = Box::leak(Box::new(parse(&text(arp), Path::new("/tmp/a.yinse.json")).unwrap()));
            let mut w = Layered::new(inst, Params::of(inst));
            w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
            w.set_tempo(120.0);
            for k in [60, 64, 67] {
                w.note_on(NoteRef { channel: 0, key: k, id: None }, 0.8, false);
            }
            // 每 10 毫秒的响度
            (0..100)
                .map(|_| {
                    let mut buf = AudioBuffer::<f32>::new(2, 480);
                    w.process(&mut buf);
                    (buf.channel(0).iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / 480.0).sqrt()
                })
                .collect()
        };
        let (plain, arped) = (run(""), run(r#", "arp": { "mode": "up", "rate": 0.25, "gate": 0.4 }"#));
        let dips = |e: &[f64]| e[5..].windows(2).filter(|w| w[0] > 0.02 && w[1] < 0.005).count();
        assert_eq!(dips(&plain), 0, "held chord: no gaps");
        // 一秒里八个十六分音符，每个后面有一段空的
        assert!((6..=9).contains(&dips(&arped)), "the arp leaves a gap after every note: {}", dips(&arped));
        assert!(parse(&text(r#", "arp": { "mode": "sideways" }"#), Path::new("/tmp/a.yinse.json")).err().unwrap_or_default().contains("arp.mode"));
    }

    /// 六个大旋钮：哪件音色上都是一个意思。
    #[test]
    fn the_six_play_knobs() {
        let text = r#"{ "format": "muser-yinse-synth", "name": "k", "tables": { "a": "saw" },
            "osc": [ { "table": "a", "level": 0.8, "unison": { "voices": 3, "detune": 0.2, "spread": 1.0 } } ],
            "filter": { "model": "lp12", "cutoff": 800 }, "env": { "amp": { "attack": 0.05, "decay": 0.2, "sustain": 0.7, "release": 0.2 } },
            "lfo": [ { "shape": "sine", "rate": 6 } ], "mod": [ { "source": "lfo1", "target": "level", "amount": 0.5 } ] }"#;
        let inst: &'static Instrument = Box::leak(Box::new(parse(text, Path::new("/tmp/k.yinse.json")).unwrap()));
        // 按 0.5 秒、再放 1.5 秒；返回整段的 (左, 右)
        let run = |set: serde_json::Value| -> Vec<[f32; 2]> {
            let mut p = Params::of(inst);
            p.apply(inst, &serde_json::from_value(set).unwrap()).unwrap();
            let mut w = Layered::new(inst, p);
            w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
            w.note_on(NoteRef { channel: 0, key: 57, id: None }, 0.8, false);
            let mut out = Vec::new();
            for block in 0..200 {
                if block == 50 {
                    w.note_off(NoteRef { channel: 0, key: 57, id: None }, 0.0);
                }
                let mut buf = AudioBuffer::<f32>::new(2, 480);
                w.process(&mut buf);
                out.extend(buf.channel(0).iter().zip(buf.channel(1)).map(|(l, r)| [*l, *r]));
            }
            out
        };
        let rms = |y: &[[f32; 2]]| (y.iter().map(|v| f64::from(v[0]).powi(2)).sum::<f64>() / y.len().max(1) as f64).sqrt();
        // 亮度：相邻样本差得多 = 高频多
        let rough = |y: &[[f32; 2]]| (y.windows(2).map(|w| f64::from(w[1][0] - w[0][0]).powi(2)).sum::<f64>() / y.len() as f64).sqrt() / rms(y).max(1e-9);
        let side = |y: &[[f32; 2]]| (y.iter().map(|v| f64::from(v[0] - v[1]).powi(2)).sum::<f64>() / y.len() as f64).sqrt() / rms(y).max(1e-9);
        // 颤动：每 10 毫秒的响度上下差多少
        let wobble = |y: &[[f32; 2]]| {
            let e: Vec<f64> = y.chunks(480).map(rms).collect();
            e.iter().cloned().fold(0.0, f64::max) / e.iter().cloned().fold(f64::MAX, f64::min).max(1e-9)
        };
        let plain = run(json!({}));
        let hold = 9600..21_600;
        assert!(rough(&run(json!({ "bright": 0.6 }))[hold.clone()]) > 1.5 * rough(&plain[hold.clone()]), "bright");
        let dark = rough(&run(json!({ "bright": -0.6 }))[hold.clone()]);
        assert!(dark < 0.9 * rough(&plain[hold.clone()]), "dark: {dark} against {}", rough(&plain[hold.clone()]));
        assert!(rms(&run(json!({ "attack": 1.0 }))[..4800]) < 0.3 * rms(&plain[..4800]), "a slow attack");
        assert!(rms(&run(json!({ "release": 1.0 }))[38_400..48_000]) > 5.0 * rms(&plain[38_400..48_000]).max(1e-6), "a long release");
        // 动静：LFO 管着音量（齐奏自己也有拍，所以只比大小）
        let (still, some, more) =
            (wobble(&run(json!({ "motion": -1.0 }))[hold.clone()]), wobble(&plain[hold.clone()]), wobble(&run(json!({ "motion": 1.0 }))[hold.clone()]));
        assert!(still < 0.8 * some && more > 1.3 * some, "motion: {still} / {some} / {more}");
        let (mono, as_is, wide) =
            (side(&run(json!({ "width": -1.0 }))[hold.clone()]), side(&plain[hold.clone()]), side(&run(json!({ "width": 1.0 }))[hold.clone()]));
        assert!(mono < 1e-3 && wide > 1.2 * as_is, "width: {mono} / {as_is} / {wide}");
        assert!(rms(&run(json!({ "space": 0.6 }))[72_000..96_000]) > 20.0 * rms(&plain[72_000..96_000]).max(1e-7), "space leaves a tail");
        // 写在文件里的是起点；写错的名字说出来
        let brighter = text.replace(r#""name": "k","#, r#""name": "k", "play": { "bright": 0.6 },"#);
        let inst2: &'static Instrument = Box::leak(Box::new(parse(&brighter, Path::new("/tmp/k2.yinse.json")).unwrap()));
        assert!((Params::of(inst2).layers[0].play[0] - 0.6).abs() < 1e-9);
        assert!(parse(&text.replace(r#""name": "k","#, r#""name": "k", "play": { "brite": 0.6 },"#), Path::new("/tmp/k3.yinse.json"))
            .err()
            .unwrap_or_default()
            .contains("play.brite"));
    }

    /// 效果器写在音色文件里：一层自己的、几层加起来以后的；写错了读的时候就说。
    #[test]
    fn effects_in_the_file() {
        let echo = r#"[ { "type": "delay", "time_beats": 0.5, "feedback": 0.4, "mix": 0.5 } ]"#;
        let one = |fx: &str| {
            format!(
                r#"{{ "tables": {{ "a": "saw" }}, "osc": [ {{ "table": "a", "level": 0.8 }} ], "env": {{ "amp": {{ "attack": 0.001, "decay": 0.05, "sustain": 0.0, "release": 0.01 }} }}{fx} }}"#
            )
        };
        let file = |body: String| format!(r#"{{ "format": "muser-yinse-synth", "name": "fx", {} }}"#, &body.trim()[1..body.trim().len() - 1]);
        // 短短的一声以后 0.3–0.6 秒里还有多响（回声在 0.25 秒一下）
        let later = |text: &str| -> f64 {
            let inst: &'static Instrument = Box::leak(Box::new(parse(text, Path::new("/tmp/fx.yinse.json")).unwrap()));
            let mut w = Layered::new(inst, Params::of(inst));
            w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
            w.set_tempo(120.0);
            w.note_on(NoteRef { channel: 0, key: 60, id: None }, 0.8, false);
            let mut sum = 0.0;
            for block in 0..60 {
                let mut buf = AudioBuffer::<f32>::new(2, 480);
                w.process(&mut buf);
                if block >= 20 {
                    sum += buf.channel(0).iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
                }
            }
            (sum / 19_200.0).sqrt()
        };
        let dry = later(&file(one("")));
        let own = later(&file(one(&format!(r#", "effects": {echo}"#))));
        assert!(dry < 1e-4 && own > 0.003, "a layer's own effects: {dry} without, {own} with");
        // 两层：只有第二层带回声；公共的效果器写在最外面
        let stack =
            |second: &str, common: &str| format!(r#"{{ "format": "muser-yinse-synth", "name": "fx", "layers": [ {}, {} ]{common} }}"#, one(""), one(second));
        let (none, on_layer, on_all) =
            (later(&stack("", "")), later(&stack(&format!(r#", "effects": {echo}"#), "")), later(&stack("", &format!(r#", "effects": {echo}"#))));
        assert!(none < 1e-4 && on_layer > 0.003 && on_all > 1.6 * on_layer, "{none} / one layer {on_layer} / both {on_all}");
        // 辅助效果器：只有分了一路过去的那层有回声；不分就没有
        let aux = |send: &str| {
            format!(
                r#"{{ "format": "muser-yinse-synth", "name": "fx", "layers": [ {}, {} ], "aux": [ {{ "type": "delay", "time_beats": 0.5, "feedback": 0.4, "mix": 1.0 }} ] }}"#,
                one(send),
                one("")
            )
        };
        let (unsent, sent, sent_pre) = (later(&aux("")), later(&aux(r#", "send": 0.5"#)), later(&aux(r#", "send": 0.5, "send_pre": true"#)));
        assert!(unsent < 1e-4 && sent > 0.003 && (sent_pre / sent - 1.0).abs() < 0.05, "aux: {unsent} / {sent} / {sent_pre}");
        // 宏管效果器的参数：回声的 mix 本来是 0，宏拧上去才有回声；只有宏、LFO、调制轮管得了
        let by_macro = |v: f64| {
            format!(
                r#"{{ "format": "muser-yinse-synth", "name": "fx", "tables": {{ "a": "saw" }}, "osc": [ {{ "table": "a", "level": 0.8 }} ],
            "env": {{ "amp": {{ "attack": 0.001, "decay": 0.05, "sustain": 0.0, "release": 0.01 }} }}, "macros": [ {{ "name": "echo", "value": {v} }} ],
            "effects": [ {{ "type": "delay", "time_beats": 0.5, "feedback": 0.4, "mix": 0.0 }} ], "mod": [ {{ "source": "echo", "target": "effects1.mix", "amount": 0.5 }} ] }}"#
            )
        };
        assert!(later(&by_macro(0.0)) < 1e-4 && later(&by_macro(1.0)) > 0.003, "a macro opens the echo: {} / {}", later(&by_macro(0.0)), later(&by_macro(1.0)));
        let wrong = parse(&by_macro(0.0).replace(r#""source": "echo""#, r#""source": "velocity""#), Path::new("/tmp/fx.yinse.json"));
        assert!(wrong.err().unwrap_or_default().contains("only a macro"));
        assert!(parse(&by_macro(0.0).replace("effects1.mix", "effects1.mixx"), Path::new("/tmp/fx.yinse.json"))
            .err()
            .unwrap_or_default()
            .contains("has no 'mixx'"));
        // 写错的：读的时候说在哪
        let bad = parse(&file(one(r#", "effects": [ { "type": "delay", "tiem": 1 } ]"#)), Path::new("/tmp/fx.yinse.json"));
        assert!(bad.as_ref().err().is_some_and(|e| e.contains("effects[0]")), "{:?}", bad.err());
    }

    #[test]
    fn layers_sound_together() {
        let layer = |table: &str, more: &str| {
            format!(
                r#"{{ "tables": {{ "a": "{table}" }}, "osc": [ {{ "table": "a", "level": 0.8 }} ], "macros": [ {{ "name": "open", "value": 0 }} ],
            "filter": {{ "model": "lp12", "cutoff": 400 }}, "mod": [ {{ "source": "open", "target": "filter.cutoff", "amount": 4 }} ]{more} }}"#
            )
        };
        let text = format!(
            r#"{{ "format": "muser-yinse-synth", "name": "stack", "description": "two layers", "range": [36, 84],
                 "layers": [ {}, {} ] }}"#,
            layer("saw", ""),
            layer("square", r#", "transpose": 12, "gain_db": -6, "keys": [0, 59]"#)
        );
        let inst: &'static Instrument = Box::leak(Box::new(parse(&text, Path::new("/tmp/stack.yinse.json")).unwrap()));
        assert_eq!((inst.layers.len(), inst.name.as_str(), inst.range, inst.macro_names()), (2, "stack", Some((36, 84)), vec!["open"]));
        assert_eq!((inst.layers[1].transpose, inst.layers[1].keys, inst.layers[1].loaded.patch.name.as_str()), (12, (0, 59), "stack #2"));
        let run = |key: u8, params: serde_json::Value| -> f64 {
            let mut p = Params::of(inst);
            p.apply(inst, &serde_json::from_value(params).unwrap()).unwrap();
            let mut w = Layered::new(inst, p);
            w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
            w.note_on(NoteRef { channel: 0, key, id: None }, 0.8, false);
            let mut sum = 0.0;
            for _ in 0..40 {
                let mut buf = AudioBuffer::<f32>::new(2, 480);
                w.process(&mut buf);
                sum += buf.channel(0).iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
            }
            (sum / 19_200.0).sqrt()
        };
        let (low, high) = (run(48, json!({})), run(72, json!({})));
        // 低音区两层都响，高音区只有第一层（同一个滤波器下，音越高越轻；这里只要"两层的比一层的响"在低音上成立）
        let low_first_only = run(48, json!({ "2.level_db": -24 }));
        assert!(low > 1.08 * low_first_only, "the second layer adds to the first below its top key ({low} against {low_first_only})");
        assert!(high > 0.0);
        // 宏一个名字动两层；`2.open` 只动第二层
        let (both, second) = (run(48, json!({ "open": 1 })), run(48, json!({ "2.open": 1 })));
        assert!(both > second && second > low, "{both} > {second} > {low}");
        let mut p = Params::of(inst);
        assert!(p.apply(inst, &serde_json::from_value(json!({ "nothing": 1 })).unwrap()).unwrap_err().contains("`2.<name>` for one layer only"));
        assert_eq!(p.value(inst, "2.cutoff"), Some((1.0, 0.05, 8.0)));
        // 写错的
        let bad = |from: &str, to: &str| parse(&text.replace(from, to), Path::new("/tmp/stack.yinse.json")).err().unwrap_or_default();
        assert!(bad(r#""keys": [0, 59]"#, r#""keys": [70, 59]"#).contains("layers[1].keys"));
        assert!(bad(r#""layers": ["#, r#""osc": [], "layers": ["#).contains("inside the layers"));
    }

    /// 三层三个音高（原位、高八度、高两个八度的正弦），好认出现在响的是哪一层。
    fn spliced(splice: &str) -> Result<Instrument, String> {
        let layer = |t: i32| {
            format!(
                r#"{{ "transpose": {t}, "tables": {{ "a": "sine" }}, "osc": [ {{ "table": "a", "level": 0.8 }} ],
                     "env": {{ "amp": {{ "attack": 0.002, "decay": 0.1, "sustain": 1, "release": 0.05 }} }} }}"#
            )
        };
        let text = format!(
            r#"{{ "format": "muser-yinse-synth", "version": 3, "name": "s", "layers": [ {}, {}, {} ], "splice": {splice} }}"#,
            layer(0),
            layer(12),
            layer(24)
        );
        parse(&text, Path::new("/tmp/spliced.yinse.json"))
    }

    /// 四角转圈：跳着走的时候一刻只有一层（按拍子换）；转圈的时候几层轮着响、总的响度不变；不咔；写错的说清楚。
    #[test]
    fn a_point_travels_between_the_layers() {
        let made = |vector: &str| spliced(&format!(r#"null, "vector": {vector}"#));
        let play = |vector: &str| perform(made(vector).unwrap(), &[(0, 48, true)], 400);
        let keys = [48u8, 60, 72];
        // 三层、一圈三拍：120 拍的时候半秒一层
        let y = play(r#"{ "path": "step", "beats": 3 }"#);
        for n in 0..6 {
            let at = 0.2 + 0.5 * n as f64;
            let heard = keys.map(|k| heard(&y, k, at));
            for (i, h) in heard.iter().enumerate() {
                assert!(if i == n % 3 { *h > 0.1 } else { *h < 0.01 }, "step {n}: {heard:?}");
            }
        }
        for path in ["circle", "eight", "wander", "chaos"] {
            let y = play(&format!(r#"{{ "path": "{path}", "rate": 0.5 }}"#));
            assert_eq!(y, play(&format!(r#"{{ "path": "{path}", "rate": 0.5 }}"#)), "{path}: the same every time");
            let seen: Vec<[f64; 3]> = (2..38).map(|n| keys.map(|k| heard(&y, k, f64::from(n) * 0.1))).collect();
            let power = |h: &[f64; 3]| h.iter().map(|v| v * v).sum::<f64>().sqrt();
            let (low, high) = seen.iter().map(power).fold((f64::MAX, 0.0f64), |(a, b), v| (a.min(v), b.max(v)));
            assert!(low > 0.85 * high, "{path}: as loud all the way: {low} {high}");
            for i in 0..3 {
                let (a, b) = seen.iter().map(|h| h[i]).fold((f64::MAX, 0.0f64), |(a, b), v| (a.min(v), b.max(v)));
                assert!(b > 2.0 * a, "{path}: layer {} comes and goes: {a} {b}", i + 1);
            }
        }
        // 停在角上：只有那一层
        let y = play(r#"{ "x": 1, "y": 0, "depth": 0 }"#);
        assert!(heard(&y, 60, 1.0) > 0.1 && heard(&y, 48, 1.0) < 0.001 && heard(&y, 72, 1.0) < 0.001);
        let bad = |v: &str| made(v).err().unwrap_or_default();
        assert!(bad(r#"{ "path": "square" }"#).contains("vector: path") && bad(r#"{ "depth": 2 }"#).contains("vector: depth"));
    }

    /// 弹一串（第几个 10 毫秒, 键, 按下还是松开），120 拍；返回左声道。
    fn perform(inst: Instrument, events: &[(usize, u8, bool)], blocks: usize) -> Vec<f32> {
        let inst: &'static Instrument = Box::leak(Box::new(inst));
        let mut w = Layered::new(inst, Params::of(inst));
        w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
        w.set_tempo(120.0);
        let mut out = Vec::new();
        for b in 0..blocks {
            for (_, key, on) in events.iter().filter(|e| e.0 == b) {
                let note = NoteRef { channel: 0, key: *key, id: None };
                if *on {
                    w.note_on(note, 0.8, false);
                } else {
                    w.note_off(note, 0.0);
                }
            }
            let mut buf = AudioBuffer::<f32>::new(2, 480);
            w.process(&mut buf);
            out.extend_from_slice(buf.channel(0));
        }
        out
    }

    /// `key` 这个音在 `at` 秒起的 40 毫秒里有多响（幅度）。
    fn heard(y: &[f32], key: u8, at: f64) -> f64 {
        heard_for(y, key, at, 1920)
    }

    fn heard_for(y: &[f32], key: u8, at: f64, n: usize) -> f64 {
        let from = (at * 48_000.0) as usize;
        let w = TAU * 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0) / 48_000.0;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, v) in y[from..from + n].iter().enumerate() {
            let hann = 1.0 - (TAU * i as f64 / n as f64).cos();
            re += f64::from(*v) * hann * (w * i as f64).cos();
            im += f64::from(*v) * hann * (w * i as f64).sin();
        }
        2.0 * re.hypot(im) / n as f64
    }

    /// 层间飘荡：停在哪层就是哪层的声音；飘的时候音色在变、音量不塌、不咔；每次一样；写错的说清楚。
    #[test]
    fn frames_drift_between_stacked_tables() {
        let sound = |drift: &str, rest: &str, ticks: usize| {
            let text = format!(
                r#"{{ "format": "muser-yinse-synth", "name": "d", "tables": {{ "a": "sine" }}, "osc": [ {{ "table": "a", "level": 0.8, "drift": {{ {drift} }} }} ],
                     "env": {{ "amp": {{ "attack": 0.001, "sustain": 1.0 }} }}{rest} }}"#
            );
            parse(&text, Path::new("d.yinse.json")).map(|i| perform(i, &[(0, 60, true)], ticks))
        };
        // 第二个泛音比基音：正弦没有，锯齿是一半
        let second = |y: &[f32], at: f64| heard(y, 72, at) / heard(y, 60, at);
        let still = |layer: &str| sound(&format!(r#""tables": ["saw"], "mode": "none", "layer": {layer}"#), "", 100).unwrap();
        let (low, mid, high) = (second(&still("0"), 0.5), second(&still("0.5"), 0.5), second(&still("1"), 0.5));
        assert!(low < 0.01 && (high - 0.5).abs() < 0.05 && mid > 0.1 && mid < high, "{low} {mid} {high}");
        let pushed =
            sound(r#""tables": ["saw"], "mode": "none", "layer": 0"#, r#", "mod": [ { "source": "velocity", "target": "osc1.layer", "amount": 2 } ]"#, 100)
                .unwrap();
        assert!(second(&pushed, 0.5) > 0.4, "a modulation moves it");
        let step = |y: &[f32]| y.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0f32, f32::max);
        let plain = step(&still("1")[4800..]);
        for mode in &crate::drift::DRIFTS[1..] {
            let text = format!(r#""tables": ["saw", "square", "sine", "saw"], "mode": "{mode}", "rate": 1.5"#);
            let y = sound(&text, "", 300).unwrap();
            assert_eq!(y, sound(&text, "", 300).unwrap(), "{mode}: the same every time");
            let (seen, loud): (Vec<f64>, Vec<f64>) = (4..58)
                .map(|n| {
                    let at = f64::from(n) * 0.05;
                    let part = &y[(at * 48_000.0) as usize..][..2400];
                    (second(&y, at), (part.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / 2400.0).sqrt())
                })
                .unzip();
            let span = |v: &[f64]| (v.iter().copied().fold(f64::MAX, f64::min), v.iter().copied().fold(0.0, f64::max));
            let ((dull, bright), (soft, hard)) = (span(&seen), span(&loud));
            assert!(bright - dull > 0.08, "{mode}: the tone moves: {dull} {bright}");
            assert!(soft > 0.5 * hard && soft > 0.05, "{mode}: the level holds: {soft} {hard}");
            assert!(step(&y[4800..]) < 1.6 * plain, "{mode}: no clicks: {} {plain}", step(&y[4800..]));
        }
        let bad = |d: &str| sound(d, "", 1).err().unwrap_or_default();
        assert!(bad(r#""tables": ["saw"], "mode": "fly""#).contains("osc[0].drift.mode"));
        assert!(bad(r#""tables": ["nope"]"#).contains("osc[0].drift.tables") && bad(r#""tables": [{ "wav": "a.wav" }]"#).contains("library"));
    }

    /// 接起来的几段：一段接一段、最后一段响到松手；后按的键从头走，不跟着前一个。
    #[test]
    fn a_splice_plays_layers_one_after_another() {
        let s = r#"{ "steps": [ { "layer": 1, "seconds": 0.3, "fade": 0.1 }, { "layer": 2, "beats": 0.6 }, { "layer": 3 } ] }"#;
        let y = perform(spliced(s).unwrap(), &[(0, 60, true), (50, 65, true), (120, 60, false), (120, 65, false)], 160);
        let full = heard(&y, 60, 0.1);
        assert!(full > 0.05, "the first step sounds ({full})");
        let on = |key: u8, at: f64| heard(&y, key, at) > 0.7 * full;
        let off = |key: u8, at: f64| heard(&y, key, at) < 0.03 * full;
        // 第一个音：0–0.3 第一层，0.3–0.6 第二层，以后第三层
        assert!(on(60, 0.1) && off(72, 0.1) && off(84, 0.1));
        assert!(off(60, 0.45) && on(72, 0.45) && off(84, 0.45));
        assert!(off(60, 0.9) && off(72, 0.9) && on(84, 0.9));
        // 第二个音晚半秒，自己从第一层起
        assert!(on(65, 0.6) && off(77, 0.6) && off(89, 0.6));
        assert!(off(65, 0.95) && on(77, 0.95) && off(89, 0.95));
        assert!(y[(1.4 * 48_000.0) as usize..].iter().all(|v| v.abs() < 1e-4), "silent after the keys are up");
    }

    /// 换段的时候不塌下去、不"咔"；循环照着拍子走，久了不跑。
    #[test]
    fn a_splice_joins_smoothly_and_loops_in_time() {
        let rms = |y: &[f32], a: f64, b: f64| {
            let y = &y[(a * 48_000.0) as usize..(b * 48_000.0) as usize];
            (y.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / y.len() as f64).sqrt()
        };
        let s = r#"{ "steps": [ { "layer": 1, "seconds": 0.5, "fade": 0.4 }, { "layer": 2 } ] }"#;
        let y = perform(spliced(s).unwrap(), &[(0, 60, true)], 150);
        let (before, middle, after) = (rms(&y, 0.2, 0.4), rms(&y, 0.65, 0.75), rms(&y, 1.1, 1.3));
        assert!((middle / before - 1.0).abs() < 0.12 && (after / before - 1.0).abs() < 0.12, "{before} {middle} {after}");

        // 硬接、同一层接自己，半拍一段（0.25 秒），走 40 段
        let s = r#"{ "loop": true, "steps": [ { "layer": 1, "beats": 0.5 }, { "layer": 1, "beats": 0.5 }, { "layer": 2, "beats": 1, "fade": 0.1 } ] }"#;
        let y = perform(spliced(s).unwrap(), &[(0, 60, true)], 1050);
        let step = |y: &[f32]| y.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0f32, f32::max);
        assert!(step(&y[4800..]) < 2.0 * step(&y[29_000..40_000]), "a jump of {} at a join", step(&y[4800..]));
        let full = heard(&y, 60, 0.1);
        for bar in [0.0, 5.0, 9.0] {
            assert!(heard(&y, 60, bar + 0.42) > 0.7 * full && heard(&y, 72, bar + 0.42) < 0.03 * full, "bar at {bar} s: still the first layer");
            assert!(heard(&y, 60, bar + 0.6) < 0.03 * full && heard(&y, 72, bar + 0.6) > 0.7 * full, "bar at {bar} s: the second layer");
        }
    }

    #[test]
    fn a_splice_says_what_is_wrong() {
        let bad = |s: &str| spliced(s).err().unwrap_or_default();
        assert!(bad(r#"{ "steps": [ { "layer": 1, "seconds": 1 }, { "layer": 4 } ] }"#).contains("steps[1]: layer 4"));
        assert!(bad(r#"{ "steps": [ { "layer": 1 }, { "layer": 2 } ] }"#).contains("steps[0]: needs a length"));
        assert!(bad(r#"{ "loop": true, "steps": [ { "layer": 1, "beats": 1 }, { "layer": 2 } ] }"#).contains("steps[1]: needs a length"));
        assert!(bad(r#"{ "steps": [ { "layer": 1, "beats": 1, "fade": 2 }, { "layer": 2 } ] }"#).contains("fade"));
        assert!(bad(r#"{ "steps": [ { "layer": 1, "beats": 1, "seconds": 1 }, { "layer": 2 } ] }"#).contains("not both"));
        assert!(bad(r#"{ "steps": [ { "layer": 1, "bars": 1 }, { "layer": 2 } ] }"#).contains("unknown field"));
        let text = r#"{ "format": "muser-yinse-synth", "version": 99, "name": "s", "layers": [ {} ] }"#;
        assert!(parse(text, Path::new("/tmp/x.json")).err().unwrap_or_default().contains("update muser"));
    }

    /// 音色自己会动的那几样：宽度、相位、左右相位差、散多开，和四角的点当旋钮推。
    #[test]
    fn width_phase_and_the_point_can_be_moved() {
        // 左右都要：perform 只留左边
        let both = |inst: Instrument, set: &[(usize, &str, f64)]| -> Vec<[f64; 2]> {
            let inst: &'static Instrument = Box::leak(Box::new(inst));
            let mut w = Layered::new(inst, Params::of(inst));
            w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
            w.set_tempo(120.0);
            w.note_on(NoteRef { channel: 0, key: 57, id: None }, 0.8, false);
            let mut out = Vec::new();
            for b in 0..200 {
                set.iter().filter(|s| s.0 == b).for_each(|s| w.set_param(s.1, s.2));
                let mut buf = AudioBuffer::new(2, 480);
                w.process(&mut buf);
                out.extend((0..480).map(|i| [f64::from(buf.channel(0)[i]), f64::from(buf.channel(1)[i])]));
            }
            out
        };
        let sound = |osc: &str, rest: &str| {
            let text = format!(
                r#"{{ "format": "muser-yinse-synth", "name": "m", "tables": {{ "a": "saw" }}, "osc": [ {{ "table": "a", "level": 0.6, "random_phase": 0{osc} }} ],
                     "env": {{ "amp": {{ "attack": 0.002, "decay": 0.1, "sustain": 1, "release": 0.05 }} }}{rest} }}"#
            );
            both(parse(&text, Path::new("/tmp/m.yinse.json")).unwrap(), &[])
        };
        // 从 a 秒到 b 秒：两边的差占多少，和一共多响
        let look = |y: &[[f64; 2]], a: f64, b: f64| {
            let y = &y[(a * 48_000.0) as usize..(b * 48_000.0) as usize];
            let (side, all) = y.iter().fold((0.0, 0.0), |(s, m), [l, r]| (s + (l - r).powi(2), m + l * l + r * r));
            (side / all, (all / y.len() as f64).sqrt())
        };
        let jump = |y: &[[f64; 2]]| y[4800..].windows(2).map(|p| (p[1][0] - p[0][0]).abs().max((p[1][1] - p[0][1]).abs())).fold(0.0, f64::max);
        let plain = sound("", "");
        assert!(look(&plain, 0.5, 1.5).0 < 1e-9);
        // 左右差一点相位：有宽度，每边还是一样响
        let apart = sound(r#", "stereo": 0.2"#, "");
        assert!(look(&apart, 0.5, 1.5).0 > 0.2 && (look(&apart, 0.5, 1.5).1 / look(&plain, 0.5, 1.5).1 - 1.0).abs() < 0.02);
        // 音高没变：左边的波形就是原来的挪了一点
        let lfo = |target: &str, amount: f64, osc: &str| {
            sound(
                osc,
                &format!(
                    r#", "lfo": [ {{ "shape": "triangle", "rate": 1, "retrigger": false, "bipolar": false }} ], "mod": [ {{ "source": "lfo1", "target": "{target}", "amount": {amount} }} ]"#
                ),
            )
        };
        // LFO（三角，一秒一圈）从 0 走到 1 再回来：在 0、0.5 秒两头听
        let y = lfo("osc1.stereo", 0.3, "");
        assert!(look(&y, 0.98, 1.02).0 < 0.05 && look(&y, 1.48, 1.52).0 > 0.3, "{:?}", (look(&y, 0.98, 1.02), look(&y, 1.48, 1.52)));
        let y = lfo("width", -1.0, r#", "stereo": 0.2"#);
        assert!(look(&y, 0.98, 1.02).0 > 0.2 && look(&y, 1.49, 1.51).0 < 0.01);
        assert!(jump(&y) < 1.1 * jump(&apart), "{} {}", jump(&y), jump(&apart));
        let uni = r#", "unison": { "voices": 5, "detune": 0.1, "spread": 0 }"#;
        let y = lfo("osc1.spread", 1.0, uni);
        assert!(look(&y, 0.99, 1.01).0 < 0.02 && look(&y, 1.4, 1.6).0 > 0.05);
        // 单独一个振荡器的相位听不出来；两个一样的，挪半圈就把基音抵掉
        let y = lfo("osc1.phase", 0.5, "");
        assert!((look(&y, 1.45, 1.55).1 / look(&plain, 1.45, 1.55).1 - 1.0).abs() < 0.02);
        let y = lfo("osc1.phase", 0.5, r#" }, { "table": "a", "level": 0.6, "random_phase": 0"#);
        let left: Vec<f32> = y.iter().map(|f| f[0] as f32).collect();
        assert!(heard(&left, 57, 1.45) < 0.15 * heard(&left, 57, 0.95), "{} {}", heard(&left, 57, 1.45), heard(&left, 57, 0.95));

        // 四角的点：走多远是 0 就是一根操纵杆；工程里画的、宏推的都算
        let made = |extra: &str| spliced(&format!(r#"null, "vector": {{ "path": "circle", "depth": 0, "x": 0, "y": 0 }}{extra}"#)).unwrap();
        let y = both(made(""), &[(100, "vector_x", 1.0)]);
        let left: Vec<f32> = y.iter().map(|f| f[0] as f32).collect();
        assert!(heard(&left, 57, 0.5) > 0.1 && heard(&left, 69, 0.5) < 0.01, "at A");
        assert!(heard(&left, 57, 1.5) < 0.01 && heard(&left, 69, 1.5) > 0.1, "pushed to B");
        let params = |k: &str| serde_json::from_value::<muser_core::InstrumentParams>(serde_json::json!({ k: 0.5 })).unwrap();
        let inst = made("");
        assert!(Params::of(&inst).apply(&inst, &params("vector_x")).is_ok() && Params::of(&inst).value(&inst, "vector_y").is_some());
        assert!(Params::of(&inst).apply(&inst, &params("2.vector_x")).is_err());
        let still = spliced("null").unwrap();
        assert!(Params::of(&still).apply(&still, &params("vector_x")).unwrap_err().contains("between its layers"));
        let bad = |source: &str, target: &str| {
            let text = format!(
                r#"{{ "format": "muser-yinse-synth", "name": "m", "tables": {{ "a": "saw" }}, "osc": [ {{ "table": "a", "level": 1 }} ], "lfo": [ {{}} ], "mod": [ {{ "source": "{source}", "target": "{target}", "amount": 1 }} ] }}"#
            );
            parse(&text, Path::new("/tmp/m.yinse.json")).err().unwrap_or_default()
        };
        assert!(bad("velocity", "vector.x").contains("shared by all the notes") && bad("lfo1", "vector.z").contains("vector.depth"));
        assert_eq!(bad("lfo1", "vector.x"), "");
    }

    /// 页面上看的样子：没在响是空的；按下去包络往上走、LFO 往前走、调制推了多少对得上；松开以后收尾，收完又空了。
    #[test]
    fn the_sounding_note_can_be_watched() {
        let doc = r#"{ "format": "muser-yinse-synth", "name": "w", "tables": { "a": "sine" }, "osc": [ { "table": "a", "level": 0.6 } ], "lfo": [ { "rate": 2, "shape": "saw_up", "bipolar": false } ],
            "filter": { "model": "lp12", "cutoff": 1000 }, "mod": [ { "source": "lfo1", "target": "filter.cutoff", "amount": 2 }, { "source": "env2", "target": "osc1.level", "amount": 0.5 } ],
            "env": { "amp": { "attack": 0.2, "decay": 0.1, "sustain": 0.5, "release": 0.1 }, "env2": { "attack": 0.4 } } }"#;
        let inst: &'static Instrument = Box::leak(Box::new(parse(doc, Path::new("/tmp/w.yinse.json")).unwrap()));
        let mut w = Layered::new(inst, Params::of(inst));
        w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
        let run = |w: &mut Layered, seconds: f64| {
            for _ in 0..(seconds * 100.0).round() as usize {
                w.process(&mut AudioBuffer::new(2, 480));
            }
            w.motion().unwrap().layers.remove(0)
        };
        let note = NoteRef { channel: 0, key: 60, id: None };
        assert!(run(&mut w, 0.05).is_none(), "nothing sounds yet");
        w.note_on(note, 0.8, false);
        let m = run(&mut w, 0.1).unwrap();
        assert_eq!((m.key, m.env[0].0), (Some(60), "attack"));
        assert!((m.env[0].1 - 0.5).abs() < 0.01 && (m.env[0].2 - 0.5).abs() < 0.01, "half way up: {:?}", m.env[0]);
        assert!((m.lfo[0].0 - 0.2).abs() < 0.01 && (m.mods["filter.cutoff"] - 0.4).abs() < 0.02, "{m:?}");
        assert!((m.mods["osc1.level"] - 0.125).abs() < 0.01 && (m.filter.0 / (1000.0 * 2f64.powf(m.mods["filter.cutoff"])) - 1.0).abs() < 0.01, "{m:?}");
        let m = run(&mut w, 0.5).unwrap();
        assert!(m.env[0].0 == "decay" && m.env[0].1 > 1.0 && (m.env[0].2 - 0.5).abs() < 1e-6, "sustaining: {:?}", m.env[0]);
        w.note_off(note, 0.0);
        assert_eq!(run(&mut w, 0.05).unwrap().env[0].0, "release");
        assert!(run(&mut w, 0.1).is_none(), "and it is over");
    }

    /// 随机的 LFO：不重复、每次渲染都一样、每个音各走各的（或者大家一条）；一格一格跳的推着音高、落在音阶上。
    #[test]
    fn an_lfo_can_wander_and_land_on_a_scale() {
        let doc = |lfo: &str, osc: &str, rest: &str| {
            format!(
                r#"{{ "format": "muser-yinse-synth", "name": "r", "tables": {{ "a": "sine" }}, "osc": [ {{ "table": "a", "level": 0.6{osc} }} ], "lfo": [ {{ {lfo} }} ], {rest}
                     "env": {{ "amp": {{ "attack": 0.002, "decay": 0.1, "sustain": 1, "release": 0.05 }} }} }}"#
            )
        };
        let wire = r#""mod": [ { "source": "lfo1", "target": "osc1.pitch", "amount": 12 } ],"#;
        let open = |d: String| -> &'static Instrument { Box::leak(Box::new(parse(&d, Path::new("/tmp/r.yinse.json")).unwrap())) };
        // 按着 `keys`，每 10 毫秒看一眼最后那个音的 LFO
        let watch = |inst: &'static Instrument, keys: &[u8]| -> Vec<f64> {
            let mut w = Layered::new(inst, Params::of(inst));
            w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
            for k in keys {
                w.note_on(NoteRef { channel: 0, key: *k, id: None }, 0.8, false);
            }
            (0..400)
                .map(|_| {
                    w.process(&mut AudioBuffer::new(2, 480));
                    w.motion().unwrap().layers[0].as_ref().unwrap().lfo[0].1
                })
                .collect()
        };
        for shape in ["wander", "step", "chaos"] {
            let inst = open(doc(&format!(r#""shape": "{shape}", "rate": 5"#), "", wire));
            let (a, chord) = (watch(inst, &[60]), watch(inst, &[60, 64]));
            assert_eq!(a, watch(inst, &[60]), "{shape}: the same every time");
            let (lo, hi) = a.iter().fold((1.0f64, -1.0f64), |(l, h), x| (l.min(*x), h.max(*x)));
            assert!(lo >= -1.0 && hi <= 1.0 && hi - lo > 0.8, "{shape}: {lo} … {hi}");
            assert!((0..300).map(|i| (a[i] - a[i + 20]).abs()).sum::<f64>() > 30.0, "{shape}: does not come round again");
            assert!(a.iter().zip(&chord).any(|(x, y)| (x - y).abs() > 0.2), "{shape}: each note its own way");
            let jump = a.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
            assert_eq!(jump > 0.35, shape == "step", "{shape}: {jump}");
            let inst = open(doc(&format!(r#""shape": "{shape}", "rate": 5, "retrigger": false"#), "", wire));
            assert_eq!(watch(inst, &[60]), watch(inst, &[60, 64]), "{shape}: one for all the notes");
        }
        // 一秒跳五次、在 C 小调五声里：弹 D，每一格都是那几个音里的一个
        let scale = [0, 3, 5, 7, 10];
        let tune = |osc: &str| perform(parse(&doc(r#""shape": "step", "rate": 5"#, osc, wire), Path::new("/tmp/r.yinse.json")).unwrap(), &[(0, 62, true)], 400);
        let pitches = |y: &[f32]| -> Vec<u8> {
            (0..19)
                .map(|n| (45..80).max_by(|a, b| heard(y, *a, 0.1 + 0.2 * f64::from(n)).total_cmp(&heard(y, *b, 0.1 + 0.2 * f64::from(n)))).unwrap())
                .collect()
        };
        let got = pitches(&tune(r#", "snap": { "notes": [0, 3, 5, 7, 10], "root": 0 }"#));
        assert!(got.iter().all(|k| scale.contains(&(k % 12))), "{got:?}");
        assert!(got.iter().collect::<std::collections::BTreeSet<_>>().len() >= 4, "it wanders: {got:?}");
        assert!(!pitches(&tune("")).iter().all(|k| scale.contains(&(k % 12))), "without it: anywhere");
        // 不写根音：从弹的那个键数起
        let got = pitches(&tune(r#", "snap": { "notes": [0, 7] }"#));
        assert!(got.iter().all(|k| [2, 9].contains(&(k % 12))), "{got:?}");
        let s = Snap { notes: vec![0, 4, 7], root: None };
        assert_eq!([0.0, 1.9, 2.1, 5.6, -1.0, -6.0, 23.0].map(|x| s.near(61.0, x)), [0.0, 0.0, 4.0, 7.0, 0.0, -5.0, 24.0]);
        // 写错的
        for (lfo, osc) in [(r#""shape": "drunk""#, ""), ("", r#", "snap": { "notes": [] }"#), ("", r#", "snap": { "notes": [12] }"#)] {
            assert!(parse(&doc(lfo, osc, ""), Path::new("/tmp/r.yinse.json")).is_err(), "{lfo}{osc}");
        }
    }

    /// 第四个往后的包络写了才有；弯音轮也能推别的（推到头两个半音是 1），不想要它弯音就把 `pitch_bend` 写成 0。
    #[test]
    fn more_envelopes_and_the_pitch_wheel_are_sources() {
        let doc = |env: &str, m: &str| {
            format!(
                r#"{{ "format": "muser-yinse-synth", "name": "e", "tables": {{ "a": "sine" }}, "osc": [ {{ "table": "a", "level": 0.6 }} ], "pitch_bend": 0, "lfo": [ {lfos} ], "mod": [ {m} ],
                     "env": {{ "amp": {{ "attack": 0.002 }}{env} }} }}"#,
                lfos = ["{}"; MAX_LFO].join(", ")
            )
        };
        let read = |env: &str, m: &str| parse(&doc(env, m), Path::new("/tmp/e.yinse.json"));
        let wire = r#"{ "source": "env6", "target": "pan", "amount": 1 }"#.replace("pan", "osc1.pan");
        assert!(read("", &wire).is_err_and(|e| e.contains("env4 … env6")), "not there yet");
        let mods = format!(r#"{wire}, {{ "source": "bend", "target": "osc1.pitch", "amount": 7 }}, {{ "source": "lfo12", "target": "width", "amount": 0.1 }}"#);
        let inst: &'static Instrument = Box::leak(Box::new(read(r#", "env6": { "attack": 0.4 }"#, &mods).unwrap()));
        let mut w = Layered::new(inst, Params::of(inst));
        w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
        w.note_on(NoteRef { channel: 0, key: 60, id: None }, 0.8, false);
        w.midi(MidiMessage::PitchBend { channel: 0, value: (8192.0 * 2.0 / BEND_RANGE) as i16 });
        for _ in 0..20 {
            w.process(&mut AudioBuffer::new(2, 480));
        }
        let m = w.motion().unwrap().layers.remove(0).unwrap();
        assert!((m.mods["osc1.pan"] - 0.5).abs() < 0.01 && (m.mods["osc1.pitch"] - 7.0).abs() < 0.02, "{m:?}");
        assert_eq!((m.env.len(), m.env[3].0, m.env[5].0, m.lfo.len()), (MAX_ENV, "idle", "attack", MAX_LFO));
        let mut y = vec![];
        for _ in 0..20 {
            let mut b = AudioBuffer::new(2, 480);
            w.process(&mut b);
            y.extend_from_slice(b.channel(0));
        }
        assert!(heard(&y, 67, 0.1) > 20.0 * heard(&y, 62, 0.1), "a fifth up from the wire, and no bend of its own");
    }

    /// 按重一点（触后）、经过另一个来源、弯：揉得多深跟着手走；整个键盘的、一个键的、谱子里画的都行。
    #[test]
    fn pressure_goes_through_and_curves() {
        let doc = |m: &str| {
            format!(
                r#"{{ "format": "muser-yinse-synth", "name": "p", "tables": {{ "a": "sine" }}, "osc": [ {{ "table": "a", "level": 0.6 }} ], "lfo": [ {{ "rate": 5 }} ], "mod": [ {m} ],
                     "env": {{ "amp": {{ "attack": 0.002, "decay": 0.1, "sustain": 1, "release": 0.05 }} }} }}"#
            )
        };
        let open = |m: &str| -> &'static Instrument { Box::leak(Box::new(parse(&doc(m), Path::new("/tmp/p.yinse.json")).unwrap())) };
        // 按着 57、69 两个键一秒，`act` 在起音以后做点什么；返回后半秒的左边
        let hold = |inst: &'static Instrument, act: &dyn Fn(&mut Layered)| -> Vec<f32> {
            let mut w = Layered::new(inst, Params::of(inst));
            w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
            for key in [57, 69] {
                w.note_on(NoteRef { channel: 0, key, id: None }, 0.8, false);
            }
            act(&mut w);
            let mut out = Vec::new();
            for _ in 0..100 {
                let mut buf = AudioBuffer::new(2, 480);
                w.process(&mut buf);
                out.extend_from_slice(buf.channel(0));
            }
            out
        };
        let vibrato = open(r#"{ "source": "lfo1", "target": "pitch", "amount": 3, "via": "pressure" }"#);
        let both = |y: &[f32]| (heard(y, 57, 0.4), heard(y, 69, 0.4));
        let still = both(&hold(vibrato, &|_| ()));
        let all = both(&hold(vibrato, &|w| w.midi(MidiMessage::ChannelPressure { channel: 0, pressure: 127 })));
        let one = both(&hold(vibrato, &|w| w.midi(MidiMessage::PolyPressure { channel: 0, note: 69, pressure: 127 })));
        let drawn = both(&hold(vibrato, &|w| w.set_param("pressure", 1.0)));
        assert!(all.0 < 0.8 * still.0 && all.1 < 0.8 * still.1, "{still:?} {all:?}");
        assert!(one.0 > 0.98 * still.0 && one.1 < 0.8 * still.1, "only the key pressed: {still:?} {one:?}");
        assert!((drawn.0 - all.0).abs() < 1e-6 && (drawn.1 - all.1).abs() < 1e-6);
        // 弯：半按的时候，正的只过去一点，负的几乎全过去
        let level = |curve: f64| {
            let inst = open(&format!(r#"{{ "source": "wheel", "target": "level", "amount": -1, "curve": {curve} }}"#));
            both(&hold(inst, &|w| w.set_param("wheel", 0.5))).0 / still.0
        };
        let (late, straight, early) = (level(1.0), level(0.0), level(-1.0));
        assert!((straight - 0.5).abs() < 0.03 && late > 0.95 && early < 0.12, "{late} {straight} {early}");
        let bad = |m: &str| parse(&doc(m), Path::new("/tmp/p.yinse.json")).err().unwrap_or_default();
        assert!(bad(r#"{ "source": "lfo1", "target": "pitch", "amount": 1, "via": "nose" }"#).contains("via 'nose'"));
        assert!(bad(r#"{ "source": "lfo1", "target": "pitch", "amount": 1, "curve": 3 }"#).contains("curve"));
        assert!(bad(r#"{ "source": "lfo1", "target": "vector.x", "amount": 1, "via": "velocity" }"#).contains("shared by all"));
    }

    /// 现成的动法：每个都接得上、读得回来、声音真的在动、不咔；接第二遍、LFO 满了说清楚。
    #[test]
    fn every_move_can_be_added_and_moves() {
        let base = serde_json::json!({ "format": "muser-yinse-synth", "name": "m", "tables": { "a": "saw" }, "osc": [ { "table": "a", "level": 0.6, "random_phase": 0 } ] });
        let play = |doc: &serde_json::Value| perform(parse(&doc.to_string(), Path::new("/tmp/m.yinse.json")).unwrap(), &[(0, 45, true)], 600);
        let still = play(&base);
        let step = |y: &[f32]| y[4800..].windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0f32, f32::max);
        for (name, _) in crate::moves::MOVES {
            let mut doc = base.clone();
            let said = crate::moves::add(&mut doc, name).unwrap();
            assert!(said.contains("lfo1 > "), "{name}: {said}");
            let y = play(&doc);
            let apart = y.iter().zip(&still).map(|(a, b)| (a - b).powi(2)).sum::<f32>() / still.iter().map(|a| a * a).sum::<f32>();
            assert!(apart > 0.01, "{name} changes the sound: {apart}");
            // 锯齿自己就有一跳；宽度放到 1.7 倍的时候一边的那一跳也跟着大
            assert!(step(&y) < 1.5 * step(&still), "{name}: a jump of {} (still: {})", step(&y), step(&still));
            assert!(crate::moves::add(&mut doc.clone(), name).unwrap_err().contains("already"), "{name}");
            if !["hollow", "open"].contains(name) {
                assert!(crate::moves::add(&mut doc, "open").is_ok(), "{name} + open");
            }
        }
        let mut full = base.clone();
        full["lfo"] = serde_json::json!(vec![serde_json::json!({}); MAX_LFO]);
        let was = full.clone();
        assert!(crate::moves::add(&mut full, "swirl").unwrap_err().contains("all 12"));
        assert_eq!(full, was);
        for junk in [serde_json::json!(5), serde_json::json!({}), serde_json::json!({ "osc": [] })] {
            assert!(crate::moves::add(&mut junk.clone(), "hollow").is_err());
        }
        assert!(crate::moves::add(&mut full, "wobble").unwrap_err().contains("breathe"));
    }

    /// 一个音紧接一个音（松开和按下在同一刻）：波形接着走，接缝上没有一声"滋"。单声部连奏的、单声部不连奏的、多声部同一个键再按，都一样。
    #[test]
    fn no_click_where_notes_join() {
        for voice in [r#""voice": { "mono": true, "legato": true, "glide": 0.05 }"#, r#""voice": { "mono": true }"#, r#""voice": { "polyphony": 4 }"#] {
            let text = format!(
                r#"{{ "format": "muser-yinse-synth", "name": "j", "tables": {{ "a": "saw" }}, "osc": [ {{ "table": "a", "level": 0.8 }} ],
                     "filter": {{ "model": "lp24", "cutoff": 400 }}, "env": {{ "amp": {{ "attack": 0.005, "decay": 0.1, "sustain": 0.9, "release": 0.1 }} }}, {voice} }}"#
            );
            let inst: &'static Instrument = Box::leak(Box::new(parse(&text, Path::new("/tmp/j.yinse.json")).unwrap()));
            let mut w = YinseSynth::new(&inst.layers[0].loaded, SynthParams::of(&inst.layers[0].loaded));
            w.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
            let mut out = Vec::new();
            let same = voice.contains("polyphony");
            for b in 0..60 {
                if b == 0 {
                    w.note_on(NoteRef { channel: 0, key: 40, id: None }, 0.8, false);
                }
                if b == 30 {
                    w.note_off(NoteRef { channel: 0, key: 40, id: None }, 0.0);
                    w.note_on(NoteRef { channel: 0, key: if same { 40 } else { 43 }, id: None }, 0.8, false);
                }
                let mut buf = AudioBuffer::<f32>::new(2, 480);
                w.process(&mut buf);
                out.extend_from_slice(buf.channel(0));
            }
            // 最大的一步（相邻两个样本差多少）：接缝前后和别处一样大
            let step = |y: &[f32]| y.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0f32, f32::max);
            let (usual, join) = (step(&out[4800..14_000]), step(&out[14_300..14_700]));
            assert!(join < 1.5 * usual, "{voice}: a jump of {join} where the notes join, {usual} elsewhere");
        }
    }

    /// 振荡器放一段录音：root 那个键是原速，高八度快一倍；放一遍就没了，写了 loop 就一直响。
    #[test]
    fn an_oscillator_can_play_a_recording() {
        // 0.25 秒的 220 Hz 正弦，存成 wav
        let sr = 44_100u32;
        let pcm: Vec<u8> = (0..sr / 4).flat_map(|i| (((TAU * 220.0 * f64::from(i) / f64::from(sr)).sin() * 20_000.0) as i16).to_le_bytes()).collect();
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        for v in [16u32, 0x0001_0001, sr, sr * 2, 0x0010_0002] {
            wav.extend_from_slice(&v.to_le_bytes());
        }
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm);
        let dir = std::env::temp_dir().join(format!("muser-synth-sample-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.wav"), wav).unwrap();
        let patch = |extra: &str| {
            let text = format!(
                r#"{{ "format": "muser-yinse-synth", "name": "s", "tables": {{}}, "osc": [ {{ "level": 0.8, "sample": {{ "wav": "a.wav", "root": 57{extra} }} }} ],
                     "env": {{ "amp": {{ "attack": 0.001, "decay": 0.1, "sustain": 1.0, "release": 0.02 }} }} }}"#
            );
            let inst: &'static Instrument = Box::leak(Box::new(parse(&text, &dir.join("s.yinse.json")).unwrap()));
            inst
        };
        let crossings =
            |y: &[[f32; 2]], a: usize, b: usize| y[a..b].windows(2).filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0).count() as f64 / ((b - a) as f64 / 48_000.0);
        let rms = |y: &[[f32; 2]]| (y.iter().map(|v| f64::from(v[0]).powi(2)).sum::<f64>() / y.len().max(1) as f64).sqrt();
        let once = patch("");
        // 在 root（A3）上：220 Hz；高八度：440 Hz
        let (at_root, octave_up) = (play(&once.layers[0].loaded, &[57], 1.0), play(&once.layers[0].loaded, &[69], 1.0));
        assert!((crossings(&at_root, 2400, 9600) - 220.0).abs() < 8.0, "{}", crossings(&at_root, 2400, 9600));
        assert!((crossings(&octave_up, 1200, 4800) - 440.0).abs() < 14.0, "{}", crossings(&octave_up, 1200, 4800));
        // 放一遍：四分之一秒以后没声了（键还按着）
        assert!(
            rms(&at_root[2400..9600]) > 0.02 && rms(&at_root[14_400..24_000]) < 1e-4,
            "one shot: {} then {}",
            rms(&at_root[2400..9600]),
            rms(&at_root[14_400..24_000])
        );
        // 只用前一半：八分之一秒以后就没声了；绕的范围是在这一半里量的，照样一直响
        let half = patch(r#", "end": 0.5"#);
        let y = play(&half.layers[0].loaded, &[57], 1.0);
        assert!(rms(&y[1200..5400]) > 0.02 && rms(&y[7200..24_000]) < 1e-4, "trimmed: {} then {}", rms(&y[1200..5400]), rms(&y[7200..24_000]));
        let half_loop = patch(r#", "end": 0.5, "loop": true, "loop_start": 0.2, "loop_end": 0.9"#);
        assert!(rms(&play(&half_loop.layers[0].loaded, &[57], 1.0)[14_400..24_000]) > 0.02);
        // 绕着放：键按着就一直响
        let looped = patch(r#", "loop": true, "loop_start": 0.2, "loop_end": 0.8"#);
        let held = play(&looped.layers[0].loaded, &[57], 1.0);
        assert!(rms(&held[14_400..24_000]) > 0.02, "looped: still sounding ({})", rms(&held[14_400..24_000]));
        // 绕的接口：硬接有一跳，叠着过渡就没有（录音是 220 Hz，绕的那段不是整数个周期）
        let step = |y: &[[f32; 2]]| y[9600..40_000].windows(2).map(|w| (w[1][0] - w[0][0]).abs()).fold(0f32, f32::max);
        let hard = patch(r#", "loop": true, "loop_start": 0.31, "loop_end": 0.77, "loop_fade": 0"#);
        let soft = patch(r#", "loop": true, "loop_start": 0.31, "loop_end": 0.77, "loop_fade": 0.2"#);
        let (h, f) = (step(&play(&hard.layers[0].loaded, &[57], 2.0)), step(&play(&soft.layers[0].loaded, &[57], 2.0)));
        assert!(h > 2.0 * f, "a hard loop jumps ({h}), a faded one does not ({f})");
        // 来回放：也没有跳，一直响
        let pong = patch(r#", "loop": true, "loop_start": 0.31, "loop_end": 0.77, "mode": "pingpong""#);
        let y = play(&pong.layers[0].loaded, &[57], 2.0);
        assert!(step(&y) < 1.3 * f.max(1e-4) && rms(&y[40_000..48_000]) > 0.02, "ping-pong: {} / {}", step(&y), rms(&y[40_000..48_000]));
        // 粒子：停在一处（speed 0）也一直响，音高还是跟着键
        let grain = patch(r#", "mode": "grain", "speed": 0, "start": 0.4, "spray": 0.1"#);
        let (g, g8) = (play(&grain.layers[0].loaded, &[57], 2.0), play(&grain.layers[0].loaded, &[69], 2.0));
        assert!(rms(&g[40_000..48_000]) > 0.02, "grains keep sounding ({})", rms(&g[40_000..48_000]));
        assert!(
            (crossings(&g, 9600, 40_000) - 220.0).abs() < 25.0 && (crossings(&g8, 9600, 40_000) - 440.0).abs() < 50.0,
            "{} / {}",
            crossings(&g, 9600, 40_000),
            crossings(&g8, 9600, 40_000)
        );
        assert!(parse(
            r#"{ "format": "muser-yinse-synth", "name": "s", "tables": {}, "osc": [ { "level": 0.8, "sample": { "wav": "a.wav", "mode": "sideways" } } ] }"#,
            &dir.join("s.yinse.json")
        )
        .is_err());
        // 往高处移三个八度：录音里 220 Hz 的正弦还是一条线（1760 Hz），没有折回来的杂音——每 10 毫秒的过零数都一样
        let high = play(&once.layers[0].loaded, &[93], 0.04);
        let per: Vec<usize> = high[240..1440].chunks(240).map(|c| c.windows(2).filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0).count()).collect();
        assert!(per.iter().all(|n| (8..=10).contains(n)), "three octaves up it is still one clean tone: {per:?}");
        // 文件不在：说清楚
        let missing = parse(
            r#"{ "format": "muser-yinse-synth", "name": "s", "tables": {}, "osc": [ { "level": 0.8, "sample": { "wav": "nope.wav" } } ] }"#,
            &dir.join("s.yinse.json"),
        );
        assert!(missing.err().unwrap_or_default().contains("osc[0]"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 单声道 16 位的 wav，一个样本一个样本地算。
    fn write_wav(path: &Path, seconds: f64, f: impl Fn(f64) -> f64) {
        let n = (seconds * 48_000.0) as usize;
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(36 + 2 * n as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        for v in [16u32, 0x0001_0001, 48_000, 96_000, 0x0010_0002] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(2 * n as u32).to_le_bytes());
        out.extend((0..n).flat_map(|i| ((f(i as f64 / 48_000.0) * 32_767.0) as i16).to_le_bytes()));
        std::fs::write(path, out).unwrap();
    }

    /// 混合：两段录音（音高不同、泛音不同）出来只有一组泛音，在弹的那个键上；比例从头到尾、随时间、随力度都能变。
    #[test]
    fn a_blend_is_one_sound_made_of_two() {
        let dir = std::env::temp_dir().join(format!("muser-synth-blend-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tone = |hz: f64, parts: [f64; 5]| {
            move |t: f64| 0.4 * parts.iter().enumerate().map(|(k, a)| a * (TAU * hz * (k + 1) as f64 * t).sin()).sum::<f64>() * (t / 0.01).min(1.0)
        };
        // a：220 Hz，第三个泛音很弱；b：165 Hz，第三个泛音和基音一样响；c：和 a 一样，自己落下去
        let (dull, bright) = (tone(220.0, [1.0, 0.3, 0.01, 0.01, 0.01]), tone(165.0, [0.6, 0.3, 0.6, 0.01, 0.01]));
        write_wav(&dir.join("a.wav"), 1.0, dull);
        write_wav(&dir.join("b.wav"), 1.2, bright);
        write_wav(&dir.join("c.wav"), 1.0, move |t| dull(t) * (-t * 6.0).exp());
        let patch = |a: &str, blend: &str, rest: &str| {
            let text = format!(
                r#"{{ "format": "muser-yinse-synth", "name": "s", "tables": {{}}, "osc": [ {{ "level": 0.8, "blend": {{ "a": {{ "wav": "{a}.wav" }}, "b": {{ "wav": "b.wav" }}{blend} }} }} ],
                     "env": {{ "amp": {{ "attack": 0.001, "decay": 0.1, "sustain": 1.0, "release": 0.02 }}, "env2": {{ "attack": 1.0, "decay": 1, "sustain": 1 }} }}{rest} }}"#
            );
            parse(&text, &dir.join("s.yinse.json"))
        };
        let sound = |blend: &str, rest: &str| perform(patch("a", blend, rest).unwrap(), &[(0, 60, true)], 300);
        // 第三个泛音（高一个八度加五度）比基音
        let third = |y: &[f32], at: f64| heard(y, 79, at) / heard(y, 60, at);
        let (all_a, half, all_b) = (sound(r#", "mix": 0"#, ""), sound("", ""), sound(r#", "mix": 1"#, ""));
        for at in [0.3, 1.5, 2.8] {
            let (a, m, b) = (third(&all_a, at), third(&half, at), third(&all_b, at));
            assert!(a < 0.02 && (b - 1.0).abs() < 0.1, "the ends are the two recordings: {a} {b}");
            assert!((m - 0.1).abs() < 0.03, "half way in decibels: {m}");
        }
        // 只有弹的那个键的泛音：两段录音原来的音高都听不到
        let long = |key: u8| heard_for(&half, key, 1.0, 24_000);
        assert!(long(57) < 0.01 * long(60) && long(52) < 0.01 * long(60), "{} {} {}", long(52), long(57), long(60));
        let level = heard(&half, 60, 1.5);
        assert!((0.03..0.6).contains(&level), "as loud as other oscillators: {level}");
        // 哪边有就有
        assert!(third(&sound(r#", "keep": "either""#, ""), 1.5) > 0.35);
        // 随时间：env2 一秒从 a 走到 b；随力度：0.8 的力度乘 1
        let moving = sound(r#", "mix": 0"#, r#", "mod": [ { "source": "env2", "target": "osc1.mix", "amount": 1 } ]"#);
        assert!(third(&moving, 0.05) < 0.03 && third(&moving, 1.5) > 0.9, "{} {}", third(&moving, 0.05), third(&moving, 1.5));
        let hard = sound(r#", "mix": 0"#, r#", "mod": [ { "source": "velocity", "target": "osc1.mix", "amount": 1 } ]"#);
        assert!((0.25..0.6).contains(&third(&hard, 1.0)), "{}", third(&hard, 1.0));
        // 没有跳：换周期、来回走、换比例，一步都不比平常大
        let step = |y: &[f32]| y.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0f32, f32::max);
        assert!(step(&half[480..]) < 1.3 * step(&half[60_000..70_000]));
        // 音量照谁的：照自己落下去的那一边就没了，照平稳的那一边一直在
        let dies = perform(patch("c", r#", "level": "a""#, "").unwrap(), &[(0, 60, true)], 150);
        let stays = perform(patch("c", r#", "level": "b""#, "").unwrap(), &[(0, 60, true)], 150);
        assert!(heard(&dies, 60, 0.9) < 0.05 * heard(&dies, 60, 0.05) && heard(&stays, 60, 0.9) > 0.7 * heard(&stays, 60, 0.05));
        // 毛病说清楚：没有录音、量不出音高、写错的选项
        let bad = |b: &str| patch("a", b, "").err().unwrap_or_default();
        assert!(bad(r#", "keep": "all""#).contains("osc[0].blend.keep") && bad(r#", "mix": 2"#).contains("blend.mix"));
        assert!(patch("nope", "", "").err().unwrap_or_default().contains("nope.wav"));
        write_wav(&dir.join("hiss.wav"), 0.5, |t| {
            let i = ((t * 48_000.0).round() as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let i = (i ^ (i >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            ((i ^ (i >> 27)) % 65_536) as f64 / 65_536.0 - 0.5
        });
        assert!(patch("hiss", "", "").err().unwrap_or_default().contains("no steady pitch"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 合并：深度 0 和没写一样；往上走长出原来没有的泛音，音高不变、没有直流、混叠听不见；深度能被调制。
    #[test]
    fn oscillators_join_into_new_waves() {
        let sound = |join: &str, key: u8, rest: &str| {
            let text = format!(
                r#"{{ "format": "muser-yinse-synth", "name": "j", "tables": {{ "a": "saw", "b": "sine" }},
                     "osc": [ {{ "table": "a", "level": 0.8, "random_phase": 0{join} }}, {{ "table": "b", "level": 0, "random_phase": 0 }} ],
                     "env": {{ "amp": {{ "attack": 0.002, "decay": 0.1, "sustain": 1, "release": 0.05 }} }}{rest} }}"#
            );
            perform(parse(&text, Path::new("/tmp/j.yinse.json")).unwrap(), &[(0, key, true)], 100)
        };
        // 每个泛音多大（基音是第 0 个）；和不在泛音上的能量占多少
        let bins = |y: &[f32], key: u8| -> (Vec<f64>, f64) {
            let part = &y[14_400..14_400 + 32_768];
            let (mut re, mut im): (Vec<f64>, Vec<f64>) =
                (part.iter().enumerate().map(|(i, v)| f64::from(*v) * (0.5 - 0.5 * (TAU * i as f64 / 32_768.0).cos())).collect(), vec![0.0; 32_768]);
            crate::yssinger::fft(&mut re, &mut im, false);
            let f0 = 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0) * 32_768.0 / 48_000.0;
            let (mut h, mut off, mut all) = (vec![0.0; 12], 0.0, 0.0);
            for k in 8..13_000 {
                let e = re[k] * re[k] + im[k] * im[k];
                let n = (k as f64 / f0).round();
                all += e;
                if (k as f64 - n * f0).abs() > 4.0 || n < 1.0 {
                    off += e;
                } else if n <= 12.0 {
                    h[n as usize - 1] += e;
                }
            }
            (h.iter().map(|e| (e / all).sqrt()).collect(), off / all)
        };
        let plain = sound("", 57, "");
        for mode in &JOINS[1..] {
            let with = |m: f64, key: u8| sound(&format!(r#", "join": {{ "mode": "{mode}", "amount": {m} }}"#), key, "");
            assert!(with(0.0, 57).iter().zip(&plain).all(|(a, b)| (a - b).abs() < 2e-3), "{mode} 0 is the plain oscillator");
            for m in [0.3, 0.7] {
                let y = with(m, 57);
                let ((h, off), (h0, _)) = (bins(&y, 57), bins(&plain, 57));
                let new = h.iter().zip(&h0).map(|(a, b)| (a - b).abs()).sum::<f64>();
                assert!(new > 0.15 && off < 1e-3, "{mode} {m}: colour changed {new}, off the harmonics {off}");
                assert!(y.iter().all(|v| v.abs() < 1.0) && (y[14_400..].iter().sum::<f32>() / 33_600.0).abs() < 2e-3, "{mode} {m}");
                let high = bins(&with(m, 84), 84).1;
                assert!(high < 0.01, "{mode} {m} on a high key: aliasing {high}");
            }
        }
        let moved = sound(r#", "join": { "mode": "fold" }"#, 57, r#", "mod": [ { "source": "velocity", "target": "osc1.join", "amount": 0.8 } ]"#);
        assert!(bins(&moved, 57).0.iter().zip(&bins(&plain, 57).0).map(|(a, b)| (a - b).abs()).sum::<f64>() > 0.15);
        let bad = parse(
            r#"{ "format": "muser-yinse-synth", "name": "j", "tables": { "a": "saw" }, "osc": [ { "table": "a", "join": { "mode": "glue" } } ] }"#,
            Path::new("/tmp/j.yinse.json"),
        );
        assert!(bad.err().unwrap_or_default().contains("osc[0].join"));
    }

    /// 环形调制和振荡器同步：出来的是另一种声音，而且同步以后音高跟着另一个振荡器。
    #[test]
    fn ring_and_oscillator_sync() {
        let patch = |extra: &str| {
            let text = format!(
                r#"{{ "format": "muser-yinse-synth", "name": "r", "tables": {{ "a": "sine" }},
                     "osc": [ {{ "table": "a", "level": 0.8, "random_phase": 0, "semi": 7{extra} }}, {{ "table": "a", "level": 0.0, "random_phase": 0 }} ] }}"#
            );
            let inst: &'static Instrument = Box::leak(Box::new(parse(&text, Path::new("/tmp/r.yinse.json")).unwrap()));
            play(&inst.layers[0].loaded, &[57], 0.6)
        };
        // 一秒里过几次零（往上）：大致就是听到的最低的那个频率
        let crossings = |y: &[[f32; 2]]| y[4800..14_400].windows(2).filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0).count() as f64 / 0.2;
        let (plain, ring, sync) = (patch(""), patch(r#", "ring": 1.0"#), patch(r#", "sync": true"#));
        // 原样：A3 上五度 = 329.6 Hz
        assert!((crossings(&plain) - 329.6).abs() < 12.0, "{}", crossings(&plain));
        // 同步到 220 Hz 的那个：每 1/220 秒从头来一遍，周期是 220 Hz
        let period = (48_000.0f64 / 220.0).round() as usize;
        let repeats = |y: &[[f32; 2]]| y[9600..14_400].iter().zip(&y[9600 + period..]).map(|(a, b)| f64::from((a[0] - b[0]).abs())).sum::<f64>() / 4800.0;
        assert!(repeats(&sync) < 0.25 * repeats(&plain), "synced: repeats every 1/220 s ({} against {})", repeats(&sync), repeats(&plain));
        // 环形调制：和原样不是一个波形，也有声音
        let diff = plain.iter().zip(&ring).map(|(a, b)| f64::from((a[0] - b[0]).abs())).sum::<f64>() / plain.len() as f64;
        assert!(diff > 0.01 && ring.iter().any(|v| v[0].abs() > 0.02));
    }

    /// 三四个振荡器：各出各的声；"另一个"不写就是下一个（一串：1 ← 2 ← 3），也能写明是谁、是自己；多了、指到没有的那个会说。
    #[test]
    fn up_to_four_oscillators() {
        let make = |oscs: &str, more: &str| {
            let text = format!(r#"{{ "format": "muser-yinse-synth", "name": "q", "tables": {{ "a": "sine" }}, "osc": [{oscs}]{more} }}"#);
            parse(&text, Path::new("/tmp/q.yinse.json"))
        };
        let sound = |oscs: &str| {
            let inst: &'static Instrument = Box::leak(Box::new(make(oscs, "").unwrap()));
            play(&inst.layers[0].loaded, &[57], 0.6)
        };
        let o = |rest: &str| format!(r#"{{ "table": "a", "random_phase": 0{rest} }}"#);
        // 一秒里过几次零（往上）、和另一段差多少
        let crossings = |y: &[[f32; 2]]| y[4800..14_400].windows(2).filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0).count() as f64 / 0.2;
        let differs = |a: &[[f32; 2]], b: &[[f32; 2]]| a.iter().zip(b).map(|(x, y)| f64::from((x[0] - y[0]).abs())).sum::<f64>() / a.len() as f64;
        let rms = |y: &[[f32; 2]]| (y[4800..14_400].iter().map(|v| f64::from(v[0]).powi(2)).sum::<f64>() / 9600.0).sqrt();
        // 第三、第四个各出各的声：只开第三个（高一个八度）听到的是 440 Hz，只开第四个（高两个八度）是 880 Hz
        let third = sound(&[o(r#", "level": 0"#), o(r#", "level": 0"#), o(r#", "level": 0.8, "octave": 1"#)].join(","));
        assert!((crossings(&third) - 440.0).abs() < 12.0, "{}", crossings(&third));
        let fourth = sound(&[o(r#", "level": 0"#), o(r#", "level": 0"#), o(r#", "level": 0"#), o(r#", "level": 0.8, "octave": 2"#)].join(","));
        assert!((crossings(&fourth) - 880.0).abs() < 20.0, "{}", crossings(&fourth));
        // 一串调频：1 被 2 调，2 被 3 调。第三个自己不出声，可它一动，第二个变了，第一个跟着变
        let chain = |fm2: &str, by: &str| {
            sound(
                &[
                    o(&format!(r#", "level": 0.8, "fm": 0.3{by}"#)),
                    o(&format!(r#", "level": 0, "semi": 7{fm2}"#)),
                    o(r#", "level": 0, "octave": 1, "fine": 31"#),
                ]
                .join(","),
            )
        };
        let (two_deep, three_deep) = (chain("", ""), chain(r#", "fm": 0.5"#, ""));
        assert!(differs(&two_deep, &three_deep) > 0.01, "the third oscillator reaches the first through the second: {}", differs(&two_deep, &three_deep));
        // 写明"被第 3 个调"：和不写（被第 2 个调）不是一个声音；写第 2 个就和不写一样
        assert!(differs(&two_deep, &chain("", r#", "by": 3"#)) > 0.01);
        assert!(differs(&two_deep, &chain("", r#", "by": 2"#)) < 1e-9);
        // 自己调自己（反馈）：一个振荡器也行，和不调的不一样，也没有炸
        let (plain, fed) = (sound(&o(r#", "level": 0.8"#)), sound(&o(r#", "level": 0.8, "fm": 0.4, "by": 1"#)));
        assert!(differs(&plain, &fed) > 0.005 && rms(&fed) < 2.0 * rms(&plain) && fed.iter().all(|v| v[0].is_finite()));
        // 两个振荡器、不写 by：和以前一样是对方（第二个被第一个调）
        let pair = |by: &str| sound(&[o(r#", "level": 0, "semi": 7"#), o(&format!(r#", "level": 0.8, "fm": 0.3{by}"#))].join(","));
        assert!(differs(&pair(""), &pair(r#", "by": 1"#)) < 1e-9);
        // 调制矩阵认 osc3、osc4；工程里能给它们换表、挪位置
        let inst = make(
            &[o(r#", "level": 0.5"#), o(""), o(""), o("")].join(","),
            r#", "mod": [{ "source": "velocity", "target": "osc4.level", "amount": 0.5 }, { "source": "key", "target": "osc3.fm", "amount": 0.2 }]"#,
        )
        .unwrap();
        let mut params = SynthParams::of(&inst.layers[0].loaded);
        params.apply(&inst.layers[0].loaded, &serde_json::from_value(serde_json::json!({ "position3": 0.5, "position4": -0.2 })).unwrap()).unwrap();
        assert_eq!((params.position[2], params.position[3]), (0.5, -0.2));
        // 多了、指错了
        let err = |oscs: &str, more: &str| make(oscs, more).err().unwrap_or_default();
        assert!(err(&[o(""), o(""), o(""), o(""), o("")].join(","), "").contains("one to 4 oscillators"));
        assert!(err(&[o(""), o(r#", "by": 3"#)].join(","), "").contains("osc[1].by = 3"));
        assert!(err(&[o(""), o("")].join(","), r#", "mod": [{ "source": "velocity", "target": "osc3.level", "amount": 0.5 }]"#).contains("mod[0].target"));
        let two: &'static Instrument = Box::leak(Box::new(make(&[o(""), o("")].join(","), "").unwrap()));
        let mut params = SynthParams::of(&two.layers[0].loaded);
        let e = params
            .apply(&two.layers[0].loaded, &serde_json::from_value(serde_json::json!({ "table3": "yinse:wavetable/x/y" })).unwrap())
            .err()
            .unwrap_or_default();
        assert!(e.contains("has 2 oscillator(s)"), "{e}");
    }

    #[test]
    fn rejects_what_it_does_not_know() {
        let bad = |from: &str, to: &str| parse(&PATCH.replace(from, to), Path::new("/tmp/x.yinse.json")).err().unwrap_or_default();
        assert!(bad("\"table\": \"a\"", "\"table\": \"zz\"").contains("is not in `tables`"));
        assert!(bad("\"sync\"", "\"twist\"").contains("warp.mode"));
        assert!(bad("\"lp24\"", "\"lp48\"").contains("filter.model"));
        assert!(bad("\"source\": \"wob\"", "\"source\": \"nobody\"").contains("mod[2].source"));
        assert!(bad("\"target\": \"filter.cutoff\"", "\"target\": \"filter.color\"").contains("mod[0].target"));
        assert!(bad("\"muser-yinse-synth\"", "\"muser-yinse-held\"").contains("not a yinse synth"));
    }

    #[test]
    fn frames_and_warps() {
        let saw = crate::wavetable_make::frame(&serde_json::json!("saw")).unwrap();
        assert!(saw.len() == crate::wavetable_make::FRAME && saw.iter().fold(0.0f32, |m, v| m.max(v.abs())) > 0.99);
        let tri = crate::wavetable_make::frame(&serde_json::json!({ "points": [[0, -1], [0.5, 1], [1, -1]] })).unwrap();
        assert!((tri[crate::wavetable_make::FRAME / 2] - 1.0).abs() < 1e-3 && (tri[0] + 1.0).abs() < 1e-3);
        let h = crate::wavetable_make::frame(&serde_json::json!({ "harmonics": [1, 0, 0.5] })).unwrap();
        assert!(h.iter().all(|v| v.abs() <= 1.0001));
        for mode in 1..=6u8 {
            for i in 0..100 {
                let (q, g) = warp_phase(mode, 0.7, i as f64 / 100.0);
                assert!((0.0..=1.0).contains(&q) && (0.0..=1.0).contains(&g), "mode {mode}");
            }
        }
        assert_eq!(warp_phase(0, 0.7, 0.3), (0.3, 1.0));
        let shape = Shape::Points(vec![[0.0, 0.0], [0.5, 1.0], [1.0, 0.0]]);
        assert!((lfo_value(&shape, 0.25, 0.0, 0) - 0.5).abs() < 1e-9 && (lfo_value(&Shape::Name("saw_up".into()), 0.3, 0.0, 0) - 0.3).abs() < 1e-9);
    }
}
