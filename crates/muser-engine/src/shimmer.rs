//! 镲的发声（开镲、吊镲、中国镲）：按三分之一倍频程分频带，每个频带的强弱照录音里那一下的起伏走。
//!
//! 只用"衰减的正弦 + 衰减的噪声"做出来的镲不像：真镲敲下去先是一片噪声，高处要过几十到一百多毫秒才涌到最响；
//! 开镲的两片还一直在互相碰，余音一阵强一阵弱。所以这里每个频带记一条量出来的音量曲线，
//! 里面装噪声和几十个分音：起音几乎全是噪声，分音随后浮出来（[`Shimmer::rise`]），占多少也是量的（[`Band::share`]）。
//!
//! 由 [`crate::percussion::Kit`] 带着（一个部分的 `shimmer`），掐断、力度、`instrument_params` 都和别的件一样。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use core::f32::consts::TAU;

use manguebyte::dsp::fft::{Complex, RealFft};
use manguebyte::prelude::AudioBuffer;
use serde::{Deserialize, Serialize};

use crate::percussion::PieceSet;

/// 一下镲（`muser-yinse-kit` 第 2 版）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shimmer {
    /// 左右声道有多相关（1 两边一样，0 各响各的）。
    pub correlation: f64,
    /// 分音浮出来的时间常数（秒）。
    pub rise: f64,
    pub bands: Vec<Band>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Band {
    pub lo: f64,
    pub hi: f64,
    /// 分音浮出来以后占这个频带多少能量（0 … 1），其余是噪声。
    pub share: f64,
    /// `db` 是在哪些时刻量的：几段 [间隔秒数, 点数]，头一点在 0 秒。
    pub steps: Vec<[f64; 2]>,
    /// 音量曲线（每声道的均方根，dBFS）；比 `steps` 的点数少的，后面没有声音。
    pub db: Vec<f64>,
    /// 分音：[Hz, 相对的振幅, 衰减到 -60 dB 的秒数]。只定彼此的比例，合起来多响由 `db` 定。
    pub modes: Vec<[f64; 3]>,
}

impl Band {
    /// 量音量曲线的时刻。
    pub fn times(&self) -> Vec<f64> {
        let mut out = vec![0.0];
        for &[step, count] in &self.steps {
            for _ in 0..count as usize {
                out.push(out[out.len() - 1] + step);
            }
        }
        out
    }
}

impl Shimmer {
    pub fn check(&self) -> Result<(), &'static str> {
        if !(0.0..=1.0).contains(&self.correlation) || !(self.rise > 0.0 && self.rise.is_finite()) {
            return Err("`correlation` must be 0 … 1 and `rise` above 0");
        }
        if self.bands.is_empty() {
            return Err("`bands` is empty");
        }
        for b in &self.bands {
            if b.steps.is_empty() || b.steps.iter().any(|s| !(s[0] >= 0.0005 && s[0] <= 10.0 && s[1] >= 1.0 && s[1] <= 10_000.0)) {
                return Err("`steps` needs [seconds, count] pairs");
            }
            let points = 1 + b.steps.iter().map(|s| s[1] as usize).sum::<usize>();
            if !(b.lo >= 20.0 && b.hi > b.lo && b.hi.is_finite()) || !(0.0..=1.0).contains(&b.share) {
                return Err("a band needs 20 <= lo < hi and a share of 0 … 1");
            }
            if b.db.len() > points || b.db.iter().any(|v| !v.is_finite() || *v > 40.0) {
                return Err("a band's `db` has more points than `steps`, or a bad value");
            }
            if b.modes.iter().any(|m| !(m[0] > 0.0 && m[0].is_finite() && m[1] >= 0.0 && m[1].is_finite() && m[2] > 0.0 && m[2].is_finite())) {
                return Err("a band has a bad mode");
            }
        }
        Ok(())
    }
}

/// 分音几个一组算（自动向量化）。
const LANES: usize = 8;
/// 曲线多少个样本取一次值，中间连直线。
const CONTROL: usize = 32;
/// 同时最多几下（再多的，最早的一下收掉；真镲也就是一片镲）。
const MAX_VOICES: usize = 8;
/// 噪声表的长度（48 kHz 下 2.7 秒，循环着读；各频带、各声道从不同的地方读起）。
const TABLE: usize = 1 << 17;
/// 掐断用多久（秒）。
const CHOKE: f32 = 0.015;

/// 算好了的曲线，均匀的时间格。
#[derive(Debug, PartialEq)]
struct Curves {
    /// 噪声的能量（每声道的均方）与分音的增益，每格一个。
    noise: Vec<f32>,
    tones: Vec<f32>,
}

/// 发声用的设计表（读文件时算一次）。
#[derive(Debug, PartialEq)]
pub struct ShimmerDef {
    file: Shimmer,
    curves: Vec<Curves>,
    /// 最后一格的时刻（秒）。
    seconds: f64,
}

/// 曲线每格多少秒。
const GRID: f64 = 0.001;

impl ShimmerDef {
    pub fn new(file: &Shimmer) -> Self {
        let end = |b: &Band| {
            let times = b.times();
            times[b.db.len().min(times.len() - 1)]
        };
        let seconds = file.bands.iter().map(end).fold(0.0, f64::max);
        let cells = (seconds / GRID).ceil() as usize + 2;
        let curves = file
            .bands
            .iter()
            .map(|b| {
                let (mut noise, mut tones) = (Vec::with_capacity(cells), Vec::with_capacity(cells));
                let times = b.times();
                let mut i = 0;
                // 曲线之外没有声音。
                let power = |k: usize| b.db.get(k).map_or(0.0, |d| 10f64.powf(d / 10.0));
                for cell in 0..cells {
                    let t = cell as f64 * GRID;
                    while i + 2 < times.len() && times[i + 1] <= t {
                        i += 1;
                    }
                    let x = ((t - times[i]) / (times[i + 1] - times[i])).clamp(0.0, 1.0);
                    let p = if t > times[times.len() - 1] { 0.0 } else { power(i) * (1.0 - x) + power(i + 1) * x };
                    let share = if b.modes.is_empty() { 0.0 } else { b.share * (1.0 - 0.92 * (-t / file.rise).exp()) };
                    // 分音自己衰减到这一刻合起来的能量：除掉它，剩下的只是彼此的消长。
                    let own: f64 = b.modes.iter().map(|m| 0.5 * m[1] * m[1] * 10f64.powf(-6.0 * t / m[2])).sum();
                    noise.push((p * (1.0 - share)) as f32);
                    tones.push(if own > 0.0 { (p * share / own).sqrt().min(1e12) as f32 } else { 0.0 });
                }
                Curves { noise, tones }
            })
            .collect();
        Self { file: file.clone(), curves, seconds }
    }
}

/// 频带的边有多陡（12 阶）：缓了的话，一个很响的音会漏进隔壁安静的频带，被当成那里的噪声补出来。
const EDGE: i32 = 24;

/// 把一段声音切成频带：没有相位差，相邻的频带在边上各拿一半能量，全加起来的能量就是原来的。
pub(crate) struct Splitter {
    fft: RealFft<f64>,
    spectrum: Vec<Complex<f64>>,
    bin: f64,
    len: usize,
}

impl Splitter {
    /// `size`：FFT 的长度（至少和声音一样长；长出来的补零）。
    pub(crate) fn new(x: &[f64], size: usize, sr: f64) -> Self {
        let mut fft = RealFft::<f64>::new(size);
        let mut spectrum = vec![Complex::ZERO; fft.spectrum_len()];
        let mut input = x.to_vec();
        input.resize(size, 0.0);
        fft.forward(&input, &mut spectrum);
        Self { fft, spectrum, bin: sr / size as f64, len: x.len() }
    }

    pub(crate) fn band(&mut self, lo: f64, hi: f64) -> Vec<f64> {
        let part: Vec<Complex<f64>> = self
            .spectrum
            .iter()
            .enumerate()
            .map(|(k, c)| {
                let f = (k as f64 * self.bin).max(1e-3);
                c.scale(1.0 / ((1.0 + (lo / f).powi(EDGE)) * (1.0 + (f / hi).powi(EDGE))).sqrt())
            })
            .collect();
        let mut out = vec![0.0; self.fft.len()];
        self.fft.inverse(&part, &mut out);
        out.truncate(self.len);
        out
    }
}

type Tables = HashMap<(u64, u64, u64), Arc<[f32]>>;
static TABLES: Mutex<Option<Tables>> = Mutex::new(None);

/// 一个频带的噪声（均方根 1，首尾相接）。各件的频带都一样，整个程序只算一次。
fn table(lo: f64, hi: f64, sr: f64) -> Arc<[f32]> {
    let key = (lo.to_bits(), hi.to_bits(), sr.to_bits());
    let mut tables = TABLES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let tables = tables.get_or_insert_with(HashMap::new);
    if let Some(t) = tables.get(&key) {
        return t.clone();
    }
    let mut rng = 0x9E37_79B9_7F4A_7C15u64 ^ key.0.rotate_left(17) ^ key.1;
    let white: Vec<f64> = (0..TABLE)
        .map(|_| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        })
        .collect();
    // 在频域里滤：和量的时候一样的边，首尾自然接得上。
    let out = Splitter::new(&white, TABLE, sr).band(lo, hi);
    let rms = (out.iter().map(|v| v * v).sum::<f64>() / TABLE as f64).sqrt().max(1e-30);
    let t: Arc<[f32]> = out.iter().map(|v| (v / rms) as f32).collect();
    tables.insert(key, t.clone());
    t
}

#[derive(Clone, Copy)]
struct Bank {
    re: [f32; LANES],
    im: [f32; LANES],
    rot_re: [f32; LANES],
    rot_im: [f32; LANES],
    /// 左、右各取 im、re 的多少（= 各自的相位）。
    mix: [[f32; LANES]; 4],
}

struct Voice {
    /// 各频带的分音，[`LANES`] 个一组；`ends[b]` 是第 b 个频带到哪一组为止。
    banks: Vec<Bank>,
    ends: Vec<usize>,
    /// 各频带的音量（力度、`level`、`tone`）。
    gains: Vec<f32>,
    /// 每个样本走多少格。
    speed: f64,
    age: usize,
    life: usize,
    /// 掐断：还剩多少（1 没掐）。
    left: f32,
    choked: bool,
}

impl Voice {
    /// 第 `age` 个样本在曲线上的值。
    fn at(curve: &[f32], age: usize, speed: f64) -> f32 {
        let x = age as f64 * speed;
        let i = x as usize;
        if i + 1 >= curve.len() {
            return 0.0;
        }
        let f = (x - i as f64) as f32;
        curve[i] + (curve[i + 1] - curve[i]) * f
    }
}

/// 一个部分的镲。
pub(crate) struct Cymbal {
    def: &'static ShimmerDef,
    voices: Vec<Voice>,
    noise: Vec<Arc<[f32]>>,
    /// 噪声读到哪儿了。
    clock: usize,
    /// 各路噪声从哪儿读起。
    offset: usize,
    sr: f64,
    pan: [f32; 2],
    power: Vec<f32>,
    out: [Vec<f32>; 2],
}

fn unit(mut z: u64) -> f32 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
}

impl Cymbal {
    pub(crate) fn new(def: &'static ShimmerDef, seed: usize) -> Self {
        Self {
            def,
            voices: Vec::with_capacity(MAX_VOICES + 2),
            noise: Vec::new(),
            clock: 0,
            offset: seed.wrapping_mul(7_919),
            sr: 48_000.0,
            pan: [1.0; 2],
            power: Vec::new(),
            out: [Vec::new(), Vec::new()],
        }
    }

    pub(crate) fn prepare(&mut self, sr: f64, max_block: usize) {
        self.sr = sr;
        self.clock = 0;
        self.voices.clear();
        self.noise = self.def.file.bands.iter().map(|b| table(b.lo, b.hi.min(0.42 * sr), sr)).collect();
        self.power = vec![0.0; max_block];
        self.out = [vec![0.0; max_block], vec![0.0; max_block]];
    }

    /// 敲一下。`level` 是这一下的音量（1 = 录音那么响）；`seed` 每下不同。
    pub(crate) fn strike(&mut self, level: f64, set: PieceSet, seed: u64) {
        let playing = self.voices.iter().filter(|v| !v.choked).count();
        if playing >= MAX_VOICES {
            if let Some(v) = self.voices.iter_mut().find(|v| !v.choked) {
                v.choked = true;
            }
        }
        let decay = set.decay.clamp(0.1, 10.0);
        let tune = (set.tune / 12.0).exp2();
        let correlation = self.def.file.correlation as f32;
        let sr = self.sr;
        let (mut banks, mut ends, mut gains) = (Vec::new(), Vec::new(), Vec::new());
        let mut n = 0u64;
        for b in &self.def.file.bands {
            for group in b.modes.chunks(LANES) {
                let mut k = Bank { re: [0.0; LANES], im: [0.0; LANES], rot_re: [0.0; LANES], rot_im: [0.0; LANES], mix: [[0.0; LANES]; 4] };
                for (i, m) in group.iter().enumerate() {
                    n += 1;
                    let hz = m[0] * tune;
                    if hz >= 0.45 * sr {
                        continue;
                    }
                    let w = core::f64::consts::TAU * hz / sr;
                    let loss = 10f64.powf(-3.0 / (m[2] * decay * sr));
                    (k.rot_re[i], k.rot_im[i]) = ((loss * w.cos()) as f32, (loss * w.sin()) as f32);
                    k.re[i] = m[1] as f32;
                    // 起始的相位每下随机；左右差多少每个分音固定（话筒不动）。
                    let start = TAU * unit(seed ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    let apart = TAU * (1.0 - correlation) * (unit(n.wrapping_mul(0xD1B5_4A32_D192_ED03)) - 0.5);
                    (k.mix[0][i], k.mix[1][i]) = (start.cos(), start.sin());
                    (k.mix[2][i], k.mix[3][i]) = ((start + apart).cos(), (start + apart).sin());
                }
                banks.push(k);
            }
            ends.push(banks.len());
            // `tone`：绕着 3 kHz 倾斜，两头各 ±3 dB 一个八度。
            let tilt = 6.0 * (set.tone - 0.5) * ((b.lo * b.hi).sqrt() / 3_000.0).log2();
            gains.push((level * 10f64.powf(tilt / 20.0)) as f32);
        }
        let a = (set.pan.clamp(-1.0, 1.0) + 1.0) * core::f64::consts::FRAC_PI_4;
        self.pan = [(a.cos() * core::f64::consts::SQRT_2) as f32, (a.sin() * core::f64::consts::SQRT_2) as f32];
        self.voices.push(Voice {
            banks,
            ends,
            gains,
            speed: 1.0 / (GRID * decay * sr),
            age: 0,
            life: (self.def.seconds * decay * sr) as usize,
            left: 1.0,
            choked: false,
        });
    }

    pub(crate) fn choke(&mut self) {
        self.voices.iter_mut().for_each(|v| v.choked = true);
    }

    pub(crate) fn idle(&self) -> bool {
        self.voices.is_empty()
    }

    /// 加进 `buffer`。
    pub(crate) fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let frames = buffer.num_frames();
        if self.voices.is_empty() {
            self.clock = self.clock.wrapping_add(frames);
            return;
        }
        if self.power.len() < frames {
            self.power.resize(frames, 0.0);
            self.out.iter_mut().for_each(|o| o.resize(frames, 0.0));
        }
        self.out.iter_mut().for_each(|o| o[..frames].fill(0.0));
        let step = 1.0 / (CHOKE * self.sr as f32);
        // 噪声：各下的能量加起来，一个频带只出一路。
        let correlation = self.def.file.correlation as f32;
        let (shared, apart) = (correlation.sqrt(), (1.0 - correlation).sqrt());
        for (b, curves) in self.def.curves.iter().enumerate() {
            self.power[..frames].fill(0.0);
            for v in &self.voices {
                let gain = v.gains[b] * v.gains[b];
                let mut left = v.left;
                each_cell(v.age, frames.min(v.life - v.age), |from, len, start, age| {
                    let (a, z) = (Voice::at(&curves.noise, start, v.speed), Voice::at(&curves.noise, start + CONTROL, v.speed));
                    let slope = (z - a) / CONTROL as f32;
                    for (i, p) in self.power[from..from + len].iter_mut().enumerate() {
                        *p += gain * left * left * (a + slope * (age - start + i) as f32);
                        if v.choked {
                            left = (left - step).max(0.0);
                        }
                    }
                });
            }
            let t = &self.noise[b];
            let read = |k: usize| self.clock.wrapping_add(self.offset + b * 5_003 + k * (TABLE / 3 + 1_013));
            let (c, l, r) = (read(0), read(1), read(2));
            for i in 0..frames {
                let g = self.power[i].max(0.0).sqrt();
                if g > 0.0 {
                    let s = shared * t[(c + i) & (TABLE - 1)];
                    self.out[0][i] += g * (s + apart * t[(l + i) & (TABLE - 1)]);
                    self.out[1][i] += g * (s + apart * t[(r + i) & (TABLE - 1)]);
                }
            }
        }
        // 分音：每下各算各的。
        for v in &mut self.voices {
            let mut left = v.left;
            let [out_l, out_r] = &mut self.out;
            let (banks, ends, gains, speed, choked) = (&mut v.banks, &v.ends, &v.gains, v.speed, v.choked);
            each_cell(v.age, frames.min(v.life - v.age), |from, len, start, age| {
                let (mut sum_l, mut sum_r) = ([0.0f32; CONTROL], [0.0f32; CONTROL]);
                let mut first = 0;
                for (b, &end) in ends.iter().enumerate() {
                    let group = first..end;
                    first = end;
                    if group.is_empty() {
                        continue;
                    }
                    let tones = &self.def.curves[b].tones;
                    let (a, z) = (gains[b] * Voice::at(tones, start, speed), gains[b] * Voice::at(tones, start + CONTROL, speed));
                    if a == 0.0 && z == 0.0 {
                        continue;
                    }
                    let (mut band_l, mut band_r) = ([0.0f32; CONTROL], [0.0f32; CONTROL]);
                    for k in &mut banks[group] {
                        k.run(&mut band_l[..len], &mut band_r[..len]);
                    }
                    let slope = (z - a) / CONTROL as f32;
                    for i in 0..len {
                        let g = a + slope * (age - start + i) as f32;
                        sum_l[i] += g * band_l[i];
                        sum_r[i] += g * band_r[i];
                    }
                }
                for i in 0..len {
                    out_l[from + i] += left * sum_l[i];
                    out_r[from + i] += left * sum_r[i];
                    if choked {
                        left = (left - step).max(0.0);
                    }
                }
            });
            v.left = left;
            v.age += frames.min(v.life - v.age);
        }
        self.voices.retain(|v| v.age < v.life && v.left > 0.0);
        self.clock = self.clock.wrapping_add(frames);
        let channels = buffer.num_channels();
        if channels >= 2 {
            for c in 0..2 {
                for (y, x) in buffer.channel_mut(c).iter_mut().zip(&self.out[c][..frames]) {
                    *y += self.pan[c] * x;
                }
            }
        } else if channels == 1 {
            for (i, y) in buffer.channel_mut(0).iter_mut().enumerate() {
                *y += 0.5 * (self.pan[0] * self.out[0][i] + self.pan[1] * self.out[1][i]);
            }
        }
    }
}

/// 把从 `age` 起的 `frames` 个样本照 [`CONTROL`] 的格子切开（和一次要多少个样本无关，渲染的分块不影响声音）：
/// `f(在这一块里的位置, 多长, 这一格从哪个样本起, 现在是哪个样本)`。
fn each_cell(age: usize, frames: usize, mut f: impl FnMut(usize, usize, usize, usize)) {
    let mut done = 0;
    while done < frames {
        let now = age + done;
        let start = now - now % CONTROL;
        let len = (start + CONTROL - now).min(frames - done);
        f(done, len, start, now);
        done += len;
    }
}

impl Bank {
    #[inline]
    fn run(&mut self, l: &mut [f32], r: &mut [f32]) {
        let (mut re, mut im) = (self.re, self.im);
        for (l, r) in l.iter_mut().zip(r) {
            let (mut a, mut b) = ([0.0f32; LANES], [0.0f32; LANES]);
            for i in 0..LANES {
                let x = re[i] * self.rot_re[i] - im[i] * self.rot_im[i];
                im[i] = re[i] * self.rot_im[i] + im[i] * self.rot_re[i];
                re[i] = x;
                a[i] = im[i] * self.mix[0][i] + re[i] * self.mix[1][i];
                b[i] = im[i] * self.mix[2][i] + re[i] * self.mix[3][i];
            }
            *l += a.iter().sum::<f32>();
            *r += b.iter().sum::<f32>();
        }
        (self.re, self.im) = (re, im);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def() -> &'static ShimmerDef {
        // 一个频带：先弱，40 ms 涌到最响（-20 dB），再落；一半噪声一半分音。
        let mut db = vec![-40.0, -30.0, -24.0, -21.0, -20.0];
        db.extend((1..=60).map(|i| -20.0 - f64::from(i)));
        let file = Shimmer {
            correlation: 0.0,
            rise: 0.05,
            bands: vec![Band {
                lo: 3_000.0,
                hi: 6_000.0,
                share: 0.5,
                steps: vec![[0.01, 100.0]],
                db,
                modes: (0..20).map(|i| [3_100.0 + 137.3 * f64::from(i), 1.0, 0.6]).collect(),
            }],
        };
        file.check().unwrap();
        Box::leak(Box::new(ShimmerDef::new(&file)))
    }

    const SET: PieceSet = PieceSet { level: 1.0, tune: 0.0, decay: 1.0, tone: 0.5, pan: 0.0 };

    fn play(blocks: &[usize], hits: &[usize], choke: Option<usize>) -> [Vec<f32>; 2] {
        let mut c = Cymbal::new(def(), 1);
        c.prepare(48_000.0, 512);
        let mut out = [Vec::new(), Vec::new()];
        let mut at = 0;
        for &n in blocks.iter().cycle() {
            if at >= 48_000 {
                break;
            }
            // 敲在块的边上。
            for (k, h) in hits.iter().enumerate() {
                if *h == at {
                    c.strike(1.0, SET, k as u64 + 1);
                }
            }
            if choke == Some(at) {
                c.choke();
            }
            let mut b = AudioBuffer::<f32>::new(2, n);
            c.process(&mut b);
            (0..2).for_each(|i| out[i].extend_from_slice(b.channel(i)));
            at += n;
        }
        out
    }

    fn db(x: &[f32]) -> f64 {
        10.0 * (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64).max(1e-20).log10()
    }

    #[test]
    fn follows_the_measured_curve() {
        let [l, r] = play(&[480], &[0], None);
        // 多取几十毫秒平均，噪声自己的起伏有 1 dB 左右。
        for (from, want) in [(1_440, -20.6), (9_600, -37.0), (19_200, -57.0)] {
            for x in [&l, &r] {
                let got = db(&x[from..from + 960]);
                assert!((got - want).abs() < 2.5, "at sample {from}: {got:.1} dB, want {want}");
            }
        }
        assert!(db(&l[..240]) < -28.0, "starts soft: {:.1}", db(&l[..240]));
        assert!(l[35_000..].iter().all(|v| *v == 0.0), "ends with the curve");
        let (a, b) = (&l[..9_600], &r[..9_600]);
        let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
        let norm = (a.iter().map(|v| v * v).sum::<f32>() * b.iter().map(|v| v * v).sum::<f32>()).sqrt();
        assert!((dot / norm).abs() < 0.2, "the sides are apart: {}", dot / norm);
    }

    #[test]
    fn the_block_size_does_not_change_the_sound() {
        let (a, b) = (play(&[480], &[0, 4_800], None), play(&[96, 32, 160, 192], &[0, 4_800], None));
        assert!(a[0].iter().zip(&b[0]).all(|(x, y)| (x - y).abs() < 1e-5));
    }

    #[test]
    fn struck_again_it_adds_and_a_choke_stops_it() {
        let (one, two) = (play(&[480], &[0], None), play(&[480], &[0, 480], None));
        let more = db(&two[0][1_920..3_840]) - db(&one[0][1_920..3_840]);
        assert!((1.5..5.0).contains(&more), "two strokes are about 3 dB louder: {more:.1}");
        let c = play(&[480], &[0], Some(2_400));
        assert!(c[0][2_400 + 721..].iter().all(|v| *v == 0.0) && db(&c[0][1_920..2_400]) > -30.0);
    }
}
