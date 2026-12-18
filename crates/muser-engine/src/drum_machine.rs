//! 鼓机：每个鼓件是一小段合成的配方，一台鼓机是一个文件（`yinse:drum/<作者>/<名字>`，`format: "muser-yinse-drum"`）。
//!
//! 606、808、909 这类鼓机本来就是电路合成的：每个鼓件是一个很小的发声电路。这里照那个思路，一个鼓件由几样东西加起来：
//! - `tones`：一个个衰减的音（正弦 / 三角），可以带一小段音高下滑——底鼓、通鼓、军鼓的鼓皮；
//! - `metal`：几个不成倍数关系的方波（脉冲）加在一起，分几路各过一个滤波器（带通 / 高通 / 低通 / 不滤），各有各的衰减，最后再过一个高通——镲、牛铃的金属声；
//! - `noise`：白噪声过一个滤波器——军鼓的沙沙声、拍手（`bursts` 几下连着）、沙锤。
//!
//! 每一样有自己的衰减（到 −60 dB 的秒数；`decay2` / `mix2` 是后面拖着的更慢的一截），`gate` 秒以后开始收，`gate_release` 是淡完用的秒数。
//! `choke`：同一组里新的一下掐掉旧的（闭镲掐开镲）。工程里每个鼓件能调 `<鼓件>.tune`（半音）、`<鼓件>.decay`（倍数）、`<鼓件>.level_db`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use manguebyte::prelude::{AudioBuffer, NoteRef, ProcessSpec};
use muser_core::InstrumentParams;
use serde::{Deserialize, Serialize};

use crate::instrument::Playable;

pub const FORMAT: &str = "muser-yinse-drum";
const TAU: f64 = std::f64::consts::TAU;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DrumFile {
    pub format: String,
    #[serde(default)]
    pub version: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub zh: String,
    #[serde(default)]
    pub description: String,
    pub pieces: Vec<Piece>,
    #[serde(default)]
    pub level_db: f64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Piece {
    pub name: String,
    pub zh: String,
    /// 哪几个键敲它（GM 的鼓键：36 底鼓、38 军鼓、42 闭镲、46 开镲……）。
    pub keys: Vec<u8>,
    pub tones: Vec<Tone>,
    pub metal: Option<Metal>,
    pub noise: Vec<Noise>,
    /// 这一件的声音借别的乐器的一个键（比如库里一套真鼓的镲），再套上这里的衰减、gate、音量——
    /// 909 的镲原机就是这么来的：一段录下来的真镲，过一个包络。
    pub borrow: Option<Borrow>,
    /// 同一组里新的一下掐掉旧的。
    pub choke: String,
    /// 这么多秒以后收掉（0 = 不收）。
    pub gate: f64,
    /// 到了 gate 后淡出多少秒，随鼓件的 decay 一起伸缩（0 = 用默认的短淡出）。
    pub gate_release: f64,
    pub level_db: f64,
    pub pan: f64,
    /// 力度管多少音量（0…1）。
    pub velocity: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Borrow {
    /// 借谁的（`instrument` 的写法，比如 `yinse:kit/<作者>/<名字>`）和它的参数。
    pub instrument: String,
    pub params: InstrumentParams,
    /// 它的哪个键。
    pub key: u8,
    /// 套在它上面的衰减（到 −60 dB 的秒数；0 = 不另外套，照它自己的）。
    pub decay: f64,
    pub decay2: f64,
    pub mix2: f64,
    /// 量化到几位（0 = 不动）：老机器的采样是低位数的。
    pub bits: u32,
    /// 过一个高通（0 = 不过）：真鼓的镲底下有一层低的，老机器的采样里没有。
    pub highpass: f64,
    pub level: f64,
}

impl Default for Borrow {
    fn default() -> Self {
        Self { instrument: String::new(), params: InstrumentParams::new(), key: 42, decay: 0.0, decay2: 0.0, mix2: 0.0, bits: 0, highpass: 0.0, level: 1.0 }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tone {
    pub wave: String,
    pub hz: f64,
    /// 起头比 `hz` 高几个半音，`bend_s` 秒里落回来（每过这么久差距剩三分之一）。
    pub bend: f64,
    pub bend_s: f64,
    /// 落到 −60 dB 要几秒。
    pub decay: f64,
    pub decay2: f64,
    pub mix2: f64,
    pub level: f64,
}

impl Default for Tone {
    fn default() -> Self {
        Self { wave: "sine".into(), hz: 100.0, bend: 0.0, bend_s: 0.02, decay: 0.3, decay2: 0.0, mix2: 0.0, level: 1.0 }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Band {
    /// bandpass（默认）、highpass、lowpass，或者 flat（不滤）。
    pub filter: String,
    pub hz: f64,
    pub q: f64,
    /// 滤波器串几节（1…3）：一节每个倍频程落 12 dB，两节 24 dB。
    pub order: usize,
    pub decay: f64,
    pub decay2: f64,
    pub mix2: f64,
    pub level: f64,
}

impl Default for Band {
    fn default() -> Self {
        Self { filter: "bandpass".into(), hz: 7000.0, q: 1.0, order: 1, decay: 0.1, decay2: 0.0, mix2: 0.0, level: 1.0 }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Metal {
    /// 各个脉冲振荡器的频率。
    pub hz: Vec<f64>,
    /// 脉冲的占空比（0.5 是方波）。
    pub duty: f64,
    /// 每个振荡器各自的占空比（写了就用它，没写的那几个用 `duty`）。
    pub duties: Vec<f64>,
    /// 过几个带通，各有各的衰减（镲的"叮"和"嘶"）。
    pub bands: Vec<Band>,
    pub highpass: f64,
    /// 最后再过一个低通（0 = 不过）：把最顶上压一点。
    pub lowpass: f64,
    pub level: f64,
    /// 振荡器的频率抖多少（比例，0.003 = 千分之三）：真的电路不是一条条纯的线，是抖着的——不抖就是钟声。
    pub jitter: f64,
    /// 混进去多少白噪声（和振荡器走同样的滤波器、同样的衰减）：线和线之间的"沙"。
    pub hiss: f64,
    /// 那点噪声在多少赫兹以上慢慢落下去（它是填中低频的"沙"，不是往上加亮）。
    pub hiss_hz: f64,
}

impl Default for Metal {
    fn default() -> Self {
        Self {
            hz: Vec::new(),
            duty: 0.5,
            duties: Vec::new(),
            bands: Vec::new(),
            highpass: 0.0,
            lowpass: 0.0,
            level: 1.0,
            jitter: 0.0,
            hiss: 0.0,
            hiss_hz: 2500.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Noise {
    /// lowpass / highpass / bandpass。
    pub filter: String,
    pub hz: f64,
    pub q: f64,
    pub decay: f64,
    pub decay2: f64,
    pub mix2: f64,
    pub level: f64,
    /// 拍手：前面先来几下短的，每下隔 `burst_ms` 毫秒。
    pub bursts: usize,
    pub burst_ms: f64,
}

impl Default for Noise {
    fn default() -> Self {
        Self { filter: "bandpass".into(), hz: 3000.0, q: 0.7, decay: 0.15, decay2: 0.0, mix2: 0.0, level: 1.0, bursts: 0, burst_ms: 10.0 }
    }
}

pub struct Loaded {
    pub file: DrumFile,
    pub path: PathBuf,
    /// 键 → 第几个鼓件。
    by_key: [Option<u8>; 128],
    stamp: String,
}

fn stamp(path: &Path) -> String {
    std::fs::metadata(path).ok().map_or_else(|| "missing".into(), |m| format!("{}:{:?}", m.len(), m.modified().ok()))
}

pub fn is_drum(path: &str) -> bool {
    use std::io::Read;
    let mut head = [0u8; 256];
    let n = std::fs::File::open(crate::modal::resolve(path)).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    String::from_utf8_lossy(&head[..n]).contains(FORMAT)
}

static CACHE: Mutex<Option<HashMap<PathBuf, &'static Loaded>>> = Mutex::new(None);

pub fn load(path: &str) -> Result<&'static Loaded, String> {
    let path = crate::modal::resolve(path);
    {
        let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(l) = cache.get_or_insert_with(HashMap::new).get(&path).filter(|l| l.stamp == stamp(&path)) {
            return Ok(l);
        }
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read yinse drum machine '{}': {e}", path.display()))?;
    let loaded: &'static Loaded = Box::leak(Box::new(parse(&text, &path)?));
    CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(path, loaded);
    Ok(loaded)
}

pub fn version(path: &str) -> String {
    // 自己的文件，加上借来的那些乐器的文件：哪个变了都算
    load(path).map_or_else(
        |e| e,
        |l| {
            let mut v = l.stamp.clone();
            for b in l.file.pieces.iter().filter_map(|p| p.borrow.as_ref()) {
                if let Some(rel) = b.instrument.trim().strip_prefix("yinse:") {
                    v.push(';');
                    v.push_str(&stamp(&crate::modal::resolve(rel)));
                }
            }
            v
        },
    )
}

pub fn parse(text: &str, path: &Path) -> Result<Loaded, String> {
    let origin = path.display().to_string();
    let file: DrumFile = serde_json::from_str(text).map_err(|e| format!("'{origin}' is not a yinse drum machine: {e}"))?;
    if file.format != FORMAT {
        return Err(format!("'{origin}' is not a yinse drum machine (format {FORMAT})"));
    }
    if file.pieces.is_empty() || file.pieces.len() > 64 {
        return Err(format!("'{origin}': a drum machine has 1 to 64 pieces"));
    }
    let mut by_key = [None; 128];
    for (i, p) in file.pieces.iter().enumerate() {
        let at = format!("'{origin}': piece '{}'", p.name);
        if p.name.is_empty() || !p.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') || file.pieces[..i].iter().any(|o| o.name == p.name)
        {
            return Err(format!("{at}: a name of its own (letters, digits, _ and -)"));
        }
        if p.keys.is_empty() || p.keys.iter().any(|k| *k > 127) {
            return Err(format!("{at}: needs keys (GM drum keys: 36 kick, 38 snare, 42 closed hat, 46 open hat …)"));
        }
        if p.gate_release < 0.0 {
            return Err(format!("{at}: gate_release must be zero or a positive duration in seconds"));
        }
        if p.tones.is_empty() && p.metal.is_none() && p.noise.is_empty() && p.borrow.is_none() {
            return Err(format!("{at}: needs tones, metal, noise or borrow"));
        }
        if let Some(b) = &p.borrow {
            if b.instrument.trim().is_empty() || b.key > 127 || b.bits > 24 || b.decay < 0.0 {
                return Err(format!("{at}: borrow needs an instrument and a key (bits 0 … 24, decay 0 or more)"));
            }
            // 借的不能又是一台借别人的鼓机（免得绕圈）
            if b.instrument.trim().strip_prefix("yinse:").is_some_and(is_drum) {
                return Err(format!("{at}: borrow from a kit or another instrument, not from a drum machine"));
            }
            crate::instrument::check(&b.instrument, &b.params).map_err(|e| format!("{at}: borrow: {e}"))?;
        }
        for t in &p.tones {
            if !["sine", "triangle"].contains(&t.wave.as_str()) || !(t.hz > 10.0 && t.hz < 20_000.0) || !(t.decay > 0.0) {
                return Err(format!("{at}: a tone needs wave sine / triangle, hz and decay"));
            }
        }
        if let Some(m) = &p.metal {
            if m.bands.iter().any(|b| !["bandpass", "highpass", "lowpass", "flat"].contains(&b.filter.as_str())) {
                return Err(format!("{at}: a band's filter is bandpass, highpass, lowpass or flat"));
            }
            if m.hz.is_empty() || m.hz.len() > 12 || m.bands.is_empty() || m.bands.len() > 4 || !(0.05..=0.95).contains(&m.duty) {
                return Err(format!("{at}: metal needs 1 to 12 frequencies (hz), 1 to 4 bands and a duty between 0.05 and 0.95"));
            }
        }
        for n in &p.noise {
            if !["lowpass", "highpass", "bandpass"].contains(&n.filter.as_str()) || !(n.decay > 0.0) {
                return Err(format!("{at}: noise needs filter lowpass / highpass / bandpass and decay"));
            }
        }
        for k in &p.keys {
            if by_key[usize::from(*k)].is_some() {
                return Err(format!("{at}: key {k} is already another piece's"));
            }
            by_key[usize::from(*k)] = Some(i as u8);
        }
    }
    Ok(Loaded { file, path: path.to_path_buf(), by_key, stamp: stamp(path) })
}

impl Loaded {
    pub fn keys(&self) -> Vec<u8> {
        let mut k: Vec<u8> = self.file.pieces.iter().flat_map(|p| p.keys.iter().copied()).collect();
        k.sort_unstable();
        k
    }
    pub fn pieces_text(&self) -> String {
        self.file
            .pieces
            .iter()
            .map(|p| format!("{} ({})", p.name, p.keys.iter().map(u8::to_string).collect::<Vec<_>>().join("/")))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// 每个鼓件在工程里能调的三样。
#[derive(Clone, Default)]
pub struct Params {
    /// （鼓件、哪一样、值）。
    pub values: Vec<(usize, u8, f64)>,
}

pub const KNOBS: &[(&str, f64, f64, f64, &str)] = &[
    ("tune", -24.0, 24.0, 0.0, "Semitones up or down"),
    ("decay", 0.1, 8.0, 1.0, "How long it rings, as a multiple of the piece's own"),
    ("level_db", -36.0, 12.0, 0.0, "Level"),
    // 机器上的两个旋钮：Tone（噪声和金属声过的滤波器上下挪，音高不动）、Snappy（噪声那一部分多少：军鼓的响弦、拍手的沙沙）
    ("tone", -1.0, 1.0, 0.0, "Tone: moves the filters of the noise and the metal an octave and a half down (-1) or up (1); the pitch stays"),
    ("snap", 0.0, 2.0, 1.0, "Snappy: how much of the noise part there is (the snares of a snare drum, the hiss of a clap); 0 none, 1 as designed"),
];

impl Params {
    fn find(l: &Loaded, name: &str) -> Option<(usize, u8)> {
        let (piece, knob) = name.rsplit_once('.')?;
        Some((l.file.pieces.iter().position(|p| p.name == piece)?, KNOBS.iter().position(|k| k.0 == knob)? as u8))
    }
    pub fn apply(&mut self, l: &Loaded, params: &InstrumentParams) -> Result<(), String> {
        for (k, v) in params {
            if k.starts_with('@') {
                continue;
            }
            let (piece, knob) = Self::find(l, k).ok_or_else(|| {
                format!(
                    "unknown parameter '{k}' of this drum machine: write <piece>.tune, .decay, .level_db, .tone or .snap (pieces: {})",
                    l.file.pieces.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
                )
            })?;
            let x = v.as_f64().ok_or_else(|| format!("{k}: a number"))?;
            let (_, lo, hi, _, _) = KNOBS[usize::from(knob)];
            if !(lo..=hi).contains(&x) {
                return Err(format!("{k}: {x} is outside {lo} … {hi}"));
            }
            self.values.retain(|x| !(x.0 == piece && x.1 == knob));
            self.values.push((piece, knob, x));
        }
        Ok(())
    }
    pub fn value(&self, l: &Loaded, name: &str) -> Option<(f64, f64, f64)> {
        let (piece, knob) = Self::find(l, name)?;
        let (_, lo, hi, def, _) = KNOBS[usize::from(knob)];
        Some((self.values.iter().find(|x| x.0 == piece && x.1 == knob).map_or(def, |x| x.2), lo, hi))
    }
    fn get(&self, piece: usize, knob: u8) -> f64 {
        self.values.iter().find(|x| x.0 == piece && x.1 == knob).map_or(KNOBS[usize::from(knob)].3, |x| x.2)
    }
}

#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn new(kind: u8, hz: f64, q: f64, sr: f64) -> Self {
        let w = TAU * (hz.clamp(10.0, sr * 0.45)) / sr;
        let (c, s) = (w.cos(), w.sin());
        let alpha = s / (2.0 * q.max(0.05));
        let (b0, b1, b2) = match kind {
            0 => ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0),
            1 => ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0),
            _ => (alpha, 0.0, -alpha),
        };
        let a0 = 1.0 + alpha;
        Self { b: [b0 / a0, b1 / a0, b2 / a0], a: [-2.0 * c / a0, (1.0 - alpha) / a0], z: [0.0; 2] }
    }
    #[inline]
    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// 一截衰减：到 −60 dB 要 `decay` 秒；后面可以拖着更慢的一截。
#[derive(Clone, Copy)]
struct Fall {
    k1: f64,
    k2: f64,
    mix2: f64,
    e1: f64,
    e2: f64,
}

impl Fall {
    fn new(decay: f64, decay2: f64, mix2: f64, scale: f64, sr: f64) -> Self {
        // 每个样本乘多少，decay 秒后是 −60 dB
        let k = |d: f64| (-6.907_755 / (d.max(0.001) * scale * sr)).exp();
        let mix2 = if decay2 > 0.0 { mix2.clamp(0.0, 1.0) } else { 0.0 };
        Self { k1: k(decay), k2: k(decay2.max(decay)), mix2, e1: 1.0, e2: 1.0 }
    }
    #[inline]
    fn tick(&mut self) -> f64 {
        let v = (1.0 - self.mix2) * self.e1 + self.mix2 * self.e2;
        self.e1 *= self.k1;
        self.e2 *= self.k2;
        v
    }
    fn done(&self) -> bool {
        self.e1.max(if self.mix2 > 0.0 { self.e2 } else { 0.0 }) < 1e-4
    }
}

struct ToneV {
    phase: f64,
    hz: f64,
    /// 现在比 hz 高多少倍（往 1 落）。
    up: f64,
    up_k: f64,
    triangle: bool,
    fall: Fall,
    level: f64,
}

struct MetalV {
    phases: Vec<f64>,
    steps: Vec<f64>,
    duty: Vec<f64>,
    bands: Vec<(Vec<Biquad>, Fall, f64)>,
    hp: Option<Biquad>,
    lp: Option<Biquad>,
    level: f64,
    jitter: f64,
    hiss: f64,
    hiss_k: f64,
    hiss_z: f64,
    /// 每个振荡器现在偏了多少（慢慢乱走）。
    drift: Vec<f64>,
}

impl MetalV {
    /// 走一个样本。`sounding` 关着的时候只让振荡器和滤波器走（衰减不动）：起音前先空走一小段，滤波器就是稳住的——
    /// 真的电路里振荡器一直在响，是后面的放大器把门打开；滤波器从零起的话，头一两毫秒会多出一下"啪"。
    fn tick(&mut self, seed: &mut u32, sounding: bool) -> f64 {
        let m = self;
        let mut sum = 0.0;
        // 一个乱数给振荡器抖、给噪声用
        let mut rnd = || {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            f64::from(*seed >> 8) / f64::from(1u32 << 23) - 1.0
        };
        for (((ph, st), dr), duty) in m.phases.iter_mut().zip(&m.steps).zip(m.drift.iter_mut()).zip(&m.duty) {
            if m.jitter > 0.0 {
                // 乱走：每个样本挪一点，又慢慢被拉回来（带宽几百赫兹）
                *dr += 0.04 * (rnd() - *dr);
            }
            *ph = (*ph + st * (1.0 + m.jitter * *dr * 5.0)).fract();
            let mut s = if *ph < *duty { 1.0 } else { -1.0 };
            s += blep(*ph, *st) - blep((*ph + 1.0 - *duty).fract(), *st);
            sum += s;
        }
        sum /= m.phases.len() as f64;
        if m.hiss > 0.0 {
            m.hiss_z += m.hiss_k * (rnd() - m.hiss_z);
            sum += m.hiss * m.hiss_z * 0.25;
        }
        let mut y = 0.0;
        for (f, fall, level) in &mut m.bands {
            y += f.iter_mut().fold(sum, |x, st| st.tick(x)) * if sounding { fall.tick() } else { 1.0 } * *level;
        }
        if let Some(hp) = &mut m.hp {
            y = hp.tick(y);
        }
        if let Some(lp) = &mut m.lp {
            y = lp.tick(y);
        }
        y * m.level
    }
}

struct NoiseV {
    filter: Biquad,
    fall: Fall,
    level: f64,
    /// 拍手：前面那几下还剩几下、每下多少帧、这一下走到哪了。
    bursts: usize,
    burst_len: usize,
    at: usize,
}

struct Voice {
    piece: usize,
    tones: Vec<ToneV>,
    metal: Option<MetalV>,
    noise: Vec<NoiseV>,
    gain: (f32, f32),
    age: usize,
    gate: usize,
    /// 被掐、到了 gate：还剩多少帧淡完。
    /// 借来的那件：它自己的衰减、音量、位数（声音在 Machine 的 guests 里，照鼓件的号取）。
    guest: Option<(Fall, f64, u32, Vec<Biquad>)>,
    closing: Option<usize>,
    /// 这次收是在多少帧里淡完的。
    close_len: usize,
    seed: u32,
}

const CLOSE: usize = 240;

/// 脉冲在跳变的地方抹平一点（PolyBLEP），不然高处的泛音折回来变成杂音。
#[inline]
fn blep(t: f64, dt: f64) -> f64 {
    if t < dt {
        let x = t / dt;
        2.0 * x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + 2.0 * x + 1.0
    } else {
        0.0
    }
}

pub struct Machine {
    loaded: &'static Loaded,
    params: Params,
    sr: f64,
    voices: Vec<Voice>,
    seed: u32,
    /// 每个借别人声音的鼓件各有一件乐器（照鼓件的号放）和它这一块的声音。
    guests: Vec<Option<(crate::instrument::TrackInstrument, AudioBuffer<f32>)>>,
}

impl Machine {
    pub fn new(loaded: &'static Loaded, params: Params) -> Self {
        Self { loaded, params, sr: 48_000.0, voices: Vec::new(), seed: 0x2468_ace1, guests: Vec::new() }
    }
}

impl Playable for Machine {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        self.voices.clear();
        self.guests = self
            .loaded
            .file
            .pieces
            .iter()
            .map(|p| {
                let b = p.borrow.as_ref()?;
                let mut inst = crate::instrument::resolve_for(&b.instrument, &b.params, spec).ok()?;
                inst.prepare(spec);
                Some((inst, AudioBuffer::new(2, spec.max_block_size.max(1))))
            })
            .collect();
    }

    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        let Some(pi) = self.loaded.by_key[usize::from(note.key.min(127))].map(usize::from) else { return };
        let p = &self.loaded.file.pieces[pi];
        let sr = self.sr;
        // 同一个鼓件再敲、同一组里的别的：旧的很快收掉
        for v in &mut self.voices {
            let other = &self.loaded.file.pieces[v.piece];
            if v.piece != pi && (p.choke.is_empty() || other.choke != p.choke) {
                continue;
            }
            if let Some(remaining) = v.closing {
                if other.gate_release == 0.0 || remaining <= CLOSE {
                    continue;
                }
                // 自然的长尾中途被踩住：从此刻的音量继续收。
                let gain = (remaining as f64 / v.close_len as f64) as f32;
                v.gain.0 *= gain;
                v.gain.1 *= gain;
            }
            v.closing = Some(CLOSE);
            v.close_len = CLOSE;
        }
        let tune = 2f64.powf(self.params.get(pi, 0) / 12.0);
        let scale = self.params.get(pi, 1);
        // Tone：只挪噪声和金属声的滤波器；Snappy：噪声那一部分的量
        let (tone, snap) = (tune * 2f64.powf(1.5 * self.params.get(pi, 3)), self.params.get(pi, 4));
        let vel = f64::from(velocity.clamp(0.0, 1.0)) * if accent { 1.15 } else { 1.0 };
        let depth = p.velocity.unwrap_or(0.7).clamp(0.0, 1.0);
        let level = 10f64.powf((self.loaded.file.level_db + p.level_db + self.params.get(pi, 2)) / 20.0) * (1.0 - depth + depth * vel * vel) * 0.5;
        let pan = p.pan.clamp(-1.0, 1.0);
        let gain = (
            (level * ((1.0 - pan) * std::f64::consts::FRAC_PI_4).sin() * std::f64::consts::SQRT_2) as f32,
            (level * ((1.0 + pan) * std::f64::consts::FRAC_PI_4).sin() * std::f64::consts::SQRT_2) as f32,
        );
        self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let tones = p
            .tones
            .iter()
            .map(|t| ToneV {
                phase: 0.0,
                hz: t.hz * tune,
                up: 2f64.powf(t.bend / 12.0),
                // 每过 bend_s 秒，离 1 的差距剩三分之一
                up_k: (-(3f64.ln()) / (t.bend_s.max(0.001) * sr)).exp(),
                triangle: t.wave == "triangle",
                fall: Fall::new(t.decay, t.decay2, t.mix2, scale, sr),
                level: t.level,
            })
            .collect();
        let metal = p.metal.as_ref().map(|m| MetalV {
            // 每个振荡器从不同的地方起：每一下都不完全一样，像真的电路一直在跑
            phases: m.hz.iter().enumerate().map(|(i, _)| f64::from(self.seed.rotate_left(i as u32 * 5) >> 8) / f64::from(1u32 << 24)).collect(),
            steps: m.hz.iter().map(|f| f * tune / sr).collect(),
            duty: (0..m.hz.len()).map(|i| m.duties.get(i).copied().unwrap_or(m.duty).clamp(0.05, 0.95)).collect(),
            bands: m
                .bands
                .iter()
                .map(|b| {
                    let kind = match b.filter.as_str() {
                        "lowpass" => Some(0),
                        "highpass" => Some(1),
                        "flat" => None,
                        _ => Some(2),
                    };
                    // 串几节的时候，后面几节不带共鸣（只有第一节用写的 q）
                    let stages: Vec<Biquad> = kind
                        .map(|k| (0..b.order.clamp(1, 3)).map(|i| Biquad::new(k, (b.hz * tone).min(sr * 0.45), if i == 0 { b.q } else { 0.707 }, sr)).collect())
                        .unwrap_or_default();
                    (stages, Fall::new(b.decay, b.decay2, b.mix2, scale, sr), b.level)
                })
                .collect(),
            hp: (m.highpass > 0.0).then(|| Biquad::new(1, (m.highpass * tone).min(sr * 0.45), 0.707, sr)),
            lp: (m.lowpass > 0.0).then(|| Biquad::new(0, (m.lowpass * tone).min(sr * 0.45), 0.707, sr)),
            level: m.level,
            jitter: m.jitter.clamp(0.0, 0.2),
            hiss: m.hiss.clamp(0.0, 20.0),
            hiss_k: 1.0 - (-TAU * m.hiss_hz.clamp(100.0, 20_000.0) / sr).exp(),
            hiss_z: 0.0,
            drift: vec![0.0; m.hz.len()],
        });
        // 起音前空走 20 毫秒：滤波器稳住了再开门
        let mut metal = metal;
        let mut warm = self.seed | 1;
        if let Some(m) = &mut metal {
            for _ in 0..(0.02 * sr) as usize {
                m.tick(&mut warm, false);
            }
        }
        let noise = p
            .noise
            .iter()
            .map(|n| NoiseV {
                filter: Biquad::new(
                    match n.filter.as_str() {
                        "lowpass" => 0,
                        "highpass" => 1,
                        _ => 2,
                    },
                    (n.hz * tone).min(sr * 0.45),
                    n.q,
                    sr,
                ),
                fall: Fall::new(n.decay, n.decay2, n.mix2, scale, sr),
                level: n.level * snap,
                bursts: n.bursts,
                burst_len: ((n.burst_ms / 1000.0 * sr) as usize).max(8),
                at: 0,
            })
            .collect();
        let gate = if p.gate > 0.0 { (p.gate * scale * sr) as usize } else { usize::MAX };
        let close_len = if p.gate_release > 0.0 {
            ((p.gate_release * scale * sr).round() as usize).max(1)
        } else if gate < (0.05 * sr) as usize {
            ((0.01 * sr) as usize).max(64)
        } else {
            ((0.03 * sr) as usize).max(CLOSE)
        };
        // 借来的那件：在它自己的乐器上敲那个键，这里只管套衰减
        let guest = p.borrow.as_ref().and_then(|b| {
            let (inst, _) = self.guests.get_mut(pi)?.as_mut()?;
            inst.set_param("tune", self.params.get(pi, 0));
            inst.note_on(NoteRef { channel: 9, key: b.key, id: None }, velocity, accent);
            let fall = if b.decay > 0.0 { Fall::new(b.decay, b.decay2, b.mix2, scale, sr) } else { Fall::new(60.0, 0.0, 0.0, 1.0, sr) };
            // 两节高通（每个倍频程 24 dB）
            let hp = if b.highpass > 0.0 { vec![Biquad::new(1, b.highpass, 0.707, sr); 2] } else { Vec::new() };
            Some((fall, b.level, b.bits, hp))
        });
        self.voices.push(Voice { piece: pi, tones, metal, noise, guest, gain, age: 0, gate, closing: None, close_len, seed: self.seed | 1 });
        if self.voices.len() > 48 {
            self.voices.remove(0);
        }
    }

    fn note_off(&mut self, _note: NoteRef, _velocity: f32) {}

    fn set_param(&mut self, name: &str, value: f64) {
        if let Some((piece, knob)) = Params::find(self.loaded, name) {
            self.params.values.retain(|x| !(x.0 == piece && x.1 == knob));
            self.params.values.push((piece, knob, value));
        }
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let frames = buffer.num_frames();
        for c in 0..buffer.num_channels() {
            buffer.channel_mut(c).iter_mut().for_each(|v| *v = 0.0);
        }
        let stereo = buffer.num_channels() > 1;
        let sr = self.sr;
        // 借来的那几件：有声部在用的先各算一块
        for (pi, g) in self.guests.iter_mut().enumerate() {
            if let Some((inst, buf)) = g {
                if self.voices.iter().any(|v| v.piece == pi && v.guest.is_some()) {
                    if buf.num_frames() != frames {
                        *buf = AudioBuffer::new(2, frames);
                    }
                    inst.process(buf);
                }
            }
        }
        let guests = &self.guests;
        for v in &mut self.voices {
            let borrowed = if v.guest.is_some() { guests.get(v.piece).and_then(Option::as_ref).map(|g| &g.1) } else { None };
            for j in 0..frames {
                let mut x = 0.0f64;
                if let (Some((fall, level, bits, hp)), Some(buf)) = (&mut v.guest, borrowed) {
                    let mut s = hp.iter_mut().fold(0.5 * f64::from(buf.channel(0)[j] + buf.channel(1)[j]), |x, f| f.tick(x));
                    if *bits > 0 {
                        // 低位数的采样：四舍五入到那么多级
                        let steps = f64::from(1u32 << (*bits - 1));
                        s = (s * steps).round() / steps;
                    }
                    x += s * fall.tick() * *level * 2.0;
                }
                for t in &mut v.tones {
                    t.phase = (t.phase + t.hz * t.up / sr).fract();
                    t.up = 1.0 + (t.up - 1.0) * t.up_k;
                    let w = if t.triangle { 1.0 - 4.0 * (t.phase - 0.5).abs() } else { (TAU * t.phase).sin() };
                    x += w * t.fall.tick() * t.level;
                }
                if let Some(m) = &mut v.metal {
                    x += m.tick(&mut v.seed, true);
                }
                for n in &mut v.noise {
                    v.seed ^= v.seed << 13;
                    v.seed ^= v.seed >> 17;
                    v.seed ^= v.seed << 5;
                    let white = f64::from(v.seed >> 8) / f64::from(1u32 << 23) - 1.0;
                    // 拍手：前面的几下各是一个很短的衰减，最后一下才是长的
                    let e = if n.bursts > 0 {
                        // 每一下在它那一小段里落 26 dB 左右（量 808 的拍手：每下 10 毫秒里落 25 dB）
                        let e = (-3.0 * n.at as f64 / n.burst_len as f64).exp() * 0.9;
                        n.at += 1;
                        if n.at >= n.burst_len {
                            n.at = 0;
                            n.bursts -= 1;
                        }
                        e
                    } else {
                        n.fall.tick()
                    };
                    x += n.filter.tick(white) * e * n.level;
                }
                // 头上 16 个样本淡入（去掉咔哒声）；被掐、到了 gate 就淡出
                let mut g = (v.age as f64 / 16.0).min(1.0);
                if v.closing.is_none() && v.age >= v.gate {
                    v.closing = Some(v.close_len);
                }
                if let Some(c) = &mut v.closing {
                    g *= (*c as f64 / v.close_len as f64).min(1.0);
                    if *c == 0 {
                        break;
                    }
                    *c -= 1;
                }
                v.age += 1;
                let s = (x * g) as f32;
                buffer.channel_mut(0)[j] += s * v.gain.0;
                if stereo {
                    buffer.channel_mut(1)[j] += s * v.gain.1;
                }
            }
        }
        self.voices.retain(|v| {
            v.closing != Some(0)
                && !(v.tones.iter().all(|t| t.fall.done())
                    && v.metal.as_ref().is_none_or(|m| m.bands.iter().all(|b| b.1.done()))
                    && v.noise.iter().all(|n| n.bursts == 0 && n.fall.done())
                    && v.guest.as_ref().is_none_or(|g| g.0.done()))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIT: &str = r#"{ "format": "muser-yinse-drum", "name": "t", "pieces": [
        { "name": "kick", "keys": [36], "tones": [{ "hz": 60, "bend": 12, "bend_s": 0.01, "decay": 0.3 }] },
        { "name": "hat", "keys": [42], "choke": "hat", "metal": { "hz": [387, 476, 600, 691, 790, 1258], "bands": [{ "hz": 7000, "q": 1.5, "decay": 0.05 }], "highpass": 5000 } },
        { "name": "open_hat", "keys": [46], "choke": "hat", "gate": 0.5, "metal": { "hz": [387, 476, 600, 691, 790, 1258], "bands": [{ "hz": 7000, "q": 1.5, "decay": 1.5 }], "highpass": 5000 } },
        { "name": "clap", "keys": [39], "noise": [{ "filter": "bandpass", "hz": 1200, "q": 1.5, "decay": 0.2, "bursts": 3, "burst_ms": 10 }] } ] }"#;

    fn hit(l: &'static Loaded, params: &Params, keys: &[(u8, usize)], blocks: usize) -> Vec<f32> {
        let mut m = Machine::new(l, params.clone());
        m.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
        let mut out = Vec::new();
        for b in 0..blocks {
            for (k, at) in keys {
                if *at == b {
                    m.note_on(NoteRef { channel: 9, key: *k, id: None }, 0.9, false);
                }
            }
            let mut buf = AudioBuffer::<f32>::new(2, 480);
            m.process(&mut buf);
            out.extend_from_slice(buf.channel(0));
        }
        out
    }

    #[test]
    fn natural_gate_release_scales_and_can_be_choked_mid_fade() {
        let recipe = r#"{"format":"muser-yinse-drum","name":"test","pieces":[
            {"name":"open_hat","keys":[46],"choke":"hat","gate":0.1,"tones":[{"hz":437,"decay":1}]},
            {"name":"hat","keys":[42],"choke":"hat","tones":[{"hz":437,"level":0}]}
        ]}"#;
        let kit = |text: &str| -> &'static Loaded { Box::leak(Box::new(parse(text, Path::new("/tmp/release.yinse.json")).unwrap())) };
        let original = kit(recipe);
        let extended = kit(&recipe.replace("\"gate\":0.1", "\"gate\":0.1,\"gate_release\":0.1"));
        let settings = Params::default();
        let old = hit(original, &settings, &[(46, 0)], 25);
        let natural = hit(extended, &settings, &[(46, 0)], 25);
        let choked = hit(extended, &settings, &[(46, 0), (42, 16)], 25);
        let choke_frame = 16 * 480;
        assert!(old[13 * 480..].iter().all(|v| *v == 0.0));
        assert!(natural[choke_frame].abs() > 0.005 && natural[20 * 480..].iter().all(|v| *v == 0.0));
        assert_eq!(&choked[..choke_frame], &natural[..choke_frame]);
        assert!((choked[choke_frame] - natural[choke_frame]).abs() < 1e-6);
        assert!(choked[choke_frame + CLOSE..].iter().all(|v| *v == 0.0));

        let mut slower = Params::default();
        slower.apply(extended, &[("open_hat.decay".into(), serde_json::json!(2.0))].into_iter().collect()).unwrap();
        let stretched = hit(extended, &slower, &[(46, 0)], 42);
        assert!(stretched[38 * 480..39 * 480].iter().any(|v| v.abs() > 0.001));
        assert!(stretched[40 * 480..].iter().all(|v| *v == 0.0));
    }

    /// 借别的乐器的一个键：有声，套上的衰减管着它多长；借鼓机的不行。
    #[test]
    fn a_piece_can_borrow_a_key_of_another_instrument() {
        let kit = |decay: &str| {
            format!(
                r#"{{ "format": "muser-yinse-drum", "name": "b", "pieces": [
                {{ "name": "ride", "keys": [51], "borrow": {{ "instrument": "drums.acoustic", "key": 51{decay} }} }} ] }}"#
            )
        };
        let rms = |y: &[f32]| (y.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / y.len().max(1) as f64).sqrt();
        let long: &'static Loaded = Box::leak(Box::new(parse(&kit(""), Path::new("/tmp/b.yinse.json")).unwrap()));
        let short: &'static Loaded = Box::leak(Box::new(parse(&kit(r#", "decay": 0.08"#), Path::new("/tmp/b.yinse.json")).unwrap()));
        let (a, b) = (hit(long, &Params::default(), &[(51, 0)], 60), hit(short, &Params::default(), &[(51, 0)], 60));
        assert!(rms(&a[..4800]) > 0.003, "the borrowed ride sounds ({})", rms(&a[..4800]));
        assert!(rms(&a[9600..14_400]) > 10.0 * rms(&b[9600..14_400]).max(1e-9), "the envelope shortens it");
        assert!(parse(&kit("").replace("drums.acoustic", "no.such.instrument"), Path::new("/tmp/b.yinse.json")).is_err());
    }

    #[test]
    fn pieces_sound_decay_and_choke() {
        let l: &'static Loaded = Box::leak(Box::new(parse(KIT, Path::new("/tmp/t.yinse.json")).unwrap()));
        assert_eq!(l.keys(), [36, 39, 42, 46]);
        let rms = |y: &[f32]| (y.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / y.len().max(1) as f64).sqrt();
        let none = Params::default();
        // 底鼓：起头响，0.3 秒以后没什么了；过零的次数说明它在 60 Hz 上下
        let kick = hit(l, &none, &[(36, 0)], 60);
        assert!(rms(&kick[..4800]) > 0.05 && rms(&kick[19_200..]) < 0.002);
        let crossings = kick[2400..9600].windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f64 / 0.15;
        assert!((crossings - 60.0).abs() < 12.0, "{crossings}");
        // 镲：能量在高处（相邻样本差得多）；开镲比闭镲长；半秒以后被 gate 收掉
        let (closed, open) = (hit(l, &none, &[(42, 0)], 100), hit(l, &none, &[(46, 0)], 100));
        let bright =
            |y: &[f32]| y.windows(2).map(|w| f64::from((w[1] - w[0]).abs())).sum::<f64>() / y.iter().map(|v| f64::from(v.abs())).sum::<f64>().max(1e-9);
        assert!(bright(&closed[..2400]) > 0.5 && bright(&kick[..2400]) < 0.1);
        assert!(rms(&open[9600..14_400]) > 20.0 * rms(&closed[9600..14_400]).max(1e-7));
        assert!(rms(&open[28_800..]) < 1e-4, "gated after half a second");
        // 闭镲掐掉开镲
        let choked = hit(l, &none, &[(46, 0), (42, 10)], 100);
        assert!(rms(&choked[9600..14_400]) < 0.2 * rms(&open[9600..14_400]));
        // 拍手：头 30 毫秒里有三下（包络起落三次），不是一下
        let clap = hit(l, &none, &[(39, 0)], 40);
        let env: Vec<f64> = clap[..1920].chunks(48).map(rms).collect();
        let rises = env.windows(2).filter(|w| w[1] > 1.5 * w[0] && w[1] > 0.01).count();
        assert!(rises >= 3, "{rises} bursts: {env:?}");
        // 调：tune 高一个八度，底鼓过零翻倍；decay 2 倍，拖得更长
        let mut p = Params::default();
        p.apply(l, &[("kick.tune".to_string(), serde_json::json!(12.0)), ("kick.decay".to_string(), serde_json::json!(2.0))].into_iter().collect()).unwrap();
        let high = hit(l, &p, &[(36, 0)], 60);
        let c2 = high[2400..9600].windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f64 / 0.15;
        assert!((c2 - 120.0).abs() < 20.0 && rms(&high[14_400..19_200]) > 3.0 * rms(&kick[14_400..19_200]), "{c2}");
        assert!(p.apply(l, &[("nope.tune".to_string(), serde_json::json!(1.0))].into_iter().collect()).is_err());
        assert!(p
            .apply(l, &[("kick.snap".to_string(), serde_json::json!(0.5)), ("kick.tone".to_string(), serde_json::json!(-0.5))].into_iter().collect())
            .is_ok());
        assert!(parse(&KIT.replace("\"keys\": [42]", "\"keys\": [36]"), Path::new("/tmp/t.yinse.json")).is_err());
    }
}
