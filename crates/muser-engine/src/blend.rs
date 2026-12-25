//! 混合（blend）：把两段录音各自拆成"每一刻的泛音、音高曲线、音量曲线、噪声"，按比例混，再重新生成一个声音。
//! 和两个声音一起放不一样：出来的只有一组泛音、一条音高、一条音量——是一件乐器，不是两件。
//!
//! 拆（[`of`]，读音色的时候做一次）：每 5 毫秒取几个周期，量基频和各个泛音的响度；原声减去这些泛音，剩下的按 14 个频带量噪声。
//! 放（[`BlendState`]，每个声部一份）：每 5 毫秒把两边的泛音混一次、画出一个新的周期，和上一个周期叠着过渡；噪声用现成的各频带噪声按量加。
//! 混合比例由振荡器给（`mix` 加调制），所以随时间、力度、音高、调制轮怎么变都行。

use crate::yssinger::fft;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// 一步多少秒。
const HOP: f64 = 0.005;
/// 最多几个泛音。
const K: usize = 200;
/// 噪声分几个频带，和它们的边（Hz）。
const BANDS: usize = 14;
/// 最多用多长（秒）。
const LONGEST: f64 = 8.0;
/// 没有的泛音当成多小（自然对数）：-70 dB。
const NONE: f32 = -8.06;
const NOISE_LEN: usize = 1 << 16;
const NOISE_SR: f64 = 48_000.0;
/// 出来的响度和读波表的振荡器差不多。
const LEVEL: f64 = 0.6;

fn edge(b: usize) -> f64 {
    match b {
        0 => 0.0,
        BANDS => 24_000.0,
        _ => 200.0 * 1.42f64.powi(b as i32 - 1),
    }
}

/// 混合的一边：一段有音高的录音。
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct BlendSrc {
    /// 录音（相对音色的文件，或者完整的路径）。
    pub wav: String,
    /// 录的是哪个键（MIDI）。不写：自己量。量错了（高低八度）、或者太低太糊量不出的时候写。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<f64>,
    /// 用录音的哪一段（0…1）。
    pub start: f64,
    pub end: f64,
    /// 键按着就一直响：走到 `hold_end` 掉头，在 `hold_start`…`hold_end`（用的那一段里的 0…1）来回走。
    /// 不写：自己看——录音自己会落下去的（拨、敲）不停留，平稳的停留。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold: Option<bool>,
    pub hold_start: f64,
    pub hold_end: f64,
    /// 共振峰留在原来的频率上，不跟着键走（人声：弹高了还是这个人，不变成小人国）。
    pub formant: bool,
    /// 一次取几个周期：4 平稳；2 留得住低吼、沙哑里一个个周期的不一样。
    pub cycles: f64,
    /// 真的起音：原录音里泛音以外的那一下（拨弦的"啪"、气声）放多少秒。0：不要。
    pub attack: f64,
}

impl Default for BlendSrc {
    fn default() -> Self {
        Self { wav: String::new(), root: None, start: 0.0, end: 1.0, hold: None, hold_start: 0.3, hold_end: 0.8, formant: false, cycles: 4.0, attack: 0.0 }
    }
}

/// 振荡器放的一个混合。
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Blend {
    pub a: BlendSrc,
    pub b: BlendSrc,
    /// b 占多少（0 全是 a，1 全是 b）。调制的目标是 `osc1.mix`。
    pub mix: f64,
    /// 泛音怎么混：`both` 按分贝（两边都有的才留得住，最像一件新乐器）；`either` 按幅度（哪边有就有：一边几乎是正弦的时候用它，
    /// 不然另一边的泛音会被压没）。
    pub keep: String,
    /// 音高曲线（颤音、滑音）、音量曲线照谁的：`mix` 按比例，`a`、`b` 只照一边。
    pub pitch: String,
    pub level: String,
    /// 写 false：这个振荡器读波表 / 放录音，混合只是记着。
    pub play: bool,
}

impl Default for Blend {
    fn default() -> Self {
        Self { a: BlendSrc::default(), b: BlendSrc::default(), mix: 0.5, keep: "both".into(), pitch: "mix".into(), level: "mix".into(), play: true }
    }
}

impl Blend {
    pub fn check(&self) -> Result<(), String> {
        for (n, s) in [("a", &self.a), ("b", &self.b)] {
            if s.wav.trim().is_empty() {
                return Err(format!("{n}.wav: a recording of one pitched note"));
            }
            if !(0.0..=1.0).contains(&s.start) || !(0.0..=1.0).contains(&s.end) || s.end <= s.start {
                return Err(format!("{n}: start and end are places 0 … 1 in the recording, end after start"));
            }
            if !(0.0..=1.0).contains(&s.hold_start) || !(0.0..=1.0).contains(&s.hold_end) || s.hold_end <= s.hold_start {
                return Err(format!("{n}: hold_start and hold_end are places 0 … 1 inside start … end, the end after the start"));
            }
            if !(2.0..=8.0).contains(&s.cycles) || !(0.0..=0.3).contains(&s.attack) || s.root.is_some_and(|r| !(12.0..=108.0).contains(&r)) {
                return Err(format!("{n}: cycles 2 … 8, attack 0 … 0.3 seconds, root 12 … 108"));
            }
        }
        if !(0.0..=1.0).contains(&self.mix) {
            return Err("mix: 0 (all a) … 1 (all b)".into());
        }
        if !["both", "either"].contains(&self.keep.as_str()) {
            return Err("keep: both or either".into());
        }
        if [&self.pitch, &self.level].iter().any(|v| !["mix", "a", "b"].contains(&v.as_str())) {
            return Err("pitch and level: mix, a or b".into());
        }
        Ok(())
    }
}

/// 拆好的一段录音。
pub struct Parts {
    /// 量到的音高（Hz）。
    pub pitch_hz: f64,
    pub seconds: f64,
    /// 自己会落下去（拨、敲）。
    pub decays: bool,
    stamp: String,
    sr: f64,
    n: usize,
    /// 平稳的到哪一步为止（后面是收尾）。
    steady: usize,
    /// 每步 K 个泛音各占多少（自然对数，平方和是 1）、音量（自然对数，最响是 0）、音高偏多少音分、各频带的噪声（对音量，自然对数）。
    shape: Vec<f32>,
    env: Vec<f32>,
    cents: Vec<f32>,
    noise: Vec<f32>,
    /// 各泛音的相位（基音转到 0）。
    phase: Vec<f32>,
    /// 泛音以外剩下的头 0.3 秒。
    rest: Vec<f32>,
}

/// 分给几个线程各算一截，按顺序接回来。
fn spread<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, 8);
    let part = n.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        let jobs: Vec<_> = (0..n)
            .step_by(part)
            .map(|a| {
                s.spawn({
                    let f = &f;
                    move || (a..(a + part).min(n)).map(f).collect::<Vec<T>>()
                })
            })
            .collect();
        jobs.into_iter().flat_map(|j| j.join().expect("analysis thread")).collect()
    })
}

/// 四点插值读一个位置（出了两头是 0）。
fn at4(x: &[f64], p: f64) -> f64 {
    let i = p.floor();
    let f = p - i;
    let g = |d: i64| usize::try_from(i as i64 + d).ok().and_then(|j| x.get(j)).copied().unwrap_or(0.0);
    let (a, b, c, d) = (g(-1), g(0), g(1), g(2));
    b + 0.5 * f * (c - a + f * (2.0 * a - 5.0 * b + 4.0 * c - d + f * (3.0 * (b - c) + d - a)))
}

/// 同上，一圈接一圈的波形，p 是 0…1。
pub(crate) fn around(x: &[f32], p: f64) -> f64 {
    let n = x.len();
    let q = p * n as f64;
    let i = q as usize;
    let f = q - i as f64;
    let g = |d: usize| f64::from(x[(i + n + d - 1) & (n - 1)]);
    let (a, b, c, d) = (g(0), g(1), g(2), g(3));
    b + 0.5 * f * (c - a + f * (2.0 * a - 5.0 * b + 4.0 * c - d + f * (3.0 * (b - c) + d - a)))
}

/// 大概是哪个音：最响的那一秒半里，自相关量到的中位数。
fn guess(x: &[f64], sr: f64) -> Option<f64> {
    let w = ((0.05 * sr) as usize).max(1);
    let loud = x.chunks(w).map(|c| c.iter().map(|v| v * v).sum::<f64>()).enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?.0 * w;
    let part = &x[loud..(loud + (1.5 * sr) as usize).min(x.len())];
    let mut buf = manguebyte::prelude::AudioBuffer::<f32>::new(1, part.len());
    buf.channel_mut(0).iter_mut().zip(part).for_each(|(o, v)| *o = *v as f32);
    let low: Vec<f64> = manguebyte::dsp::resample(&buf, sr, crate::yssinger_align::SR).channel(0).iter().map(|v| f64::from(*v)).collect();
    let (f, c) = crate::yssinger_align::f0_track(&low, 30.0, 2000.0);
    let mut good: Vec<f64> = f.iter().zip(&c).filter(|(f, c)| **f > 0.0 && **c > 0.6).map(|(f, _)| *f).collect();
    good.sort_by(f64::total_cmp);
    (good.len() >= 4).then(|| good[good.len() / 2])
}

/// 每一步的音高（Hz）：在 `f0` 上下十个半音里找最像的周期，离得远的要像得多才算；量不准的地方照两边连过去。
fn track(x: &[f64], sr: f64, f0: f64, n: usize) -> (Vec<f64>, f64) {
    let (p, hop) = (sr / f0, HOP * sr);
    let (lo, hi) = ((p * 2f64.powf(-10.0 / 12.0)) as usize - 1, (p * 2f64.powf(10.0 / 12.0)) as usize + 2);
    let w = ((3.0 * p) as usize).max(1024);
    let size = (2 * w + hi).next_power_of_two();
    let raw = spread(n, |i| {
        let from = (i as f64 * hop) as i64 - w as i64 / 2;
        let y: Vec<f64> = (0..w + hi + 1).map(|j| usize::try_from(from + j as i64).ok().and_then(|q| x.get(q)).copied().unwrap_or(0.0)).collect();
        let part = |len: usize| {
            let (mut re, mut im) = (vec![0.0; size], vec![0.0; size]);
            re[..len].copy_from_slice(&y[..len]);
            fft(&mut re, &mut im, false);
            (re, im)
        };
        let ((ar, ai), (br, bi)) = (part(w), part(w + hi + 1));
        let mut re: Vec<f64> = (0..size).map(|k| ar[k] * br[k] + ai[k] * bi[k]).collect();
        let mut im: Vec<f64> = (0..size).map(|k| ar[k] * bi[k] - ai[k] * br[k]).collect();
        fft(&mut re, &mut im, true);
        let mut sum = vec![0.0; y.len() + 1];
        for (j, v) in y.iter().enumerate() {
            sum[j + 1] = sum[j] + v * v;
        }
        let zero: f64 = sum[w].max(1e-12);
        let c = |l: usize| re[l] / size as f64 / (zero * (sum[l + w] - sum[l]).max(1e-12)).sqrt();
        let score = |l: usize| c(l) * (1.0 - 0.015 * (12.0 * (l as f64 / p).log2()).abs());
        let best = (lo + 1..hi).max_by(|a, b| score(*a).total_cmp(&score(*b))).unwrap_or(p as usize);
        let (a, b, d) = (c(best - 1), c(best), c(best + 1));
        let bow = a - 2.0 * b + d;
        (sr / (best as f64 + if bow < -1e-9 { (0.5 * (a - d) / bow).clamp(-0.5, 0.5) } else { 0.0 }), b)
    });
    let good: Vec<usize> = (0..n).filter(|i| raw[*i].1 > 0.6 && raw[*i].1.is_finite()).collect();
    if good.len() < 4 {
        return (vec![f0; n], f0);
    }
    let mut sorted: Vec<f64> = good.iter().map(|i| raw[*i].0).collect();
    sorted.sort_by(f64::total_cmp);
    let base = sorted[sorted.len() / 2];
    let mut j = 0;
    let filled: Vec<f64> = (0..n)
        .map(|i| {
            while j + 1 < good.len() && good[j + 1] <= i {
                j += 1;
            }
            let (l, r) = (good[j], good[(j + 1).min(good.len() - 1)]);
            if i <= l || r == l {
                raw[l].0
            } else {
                raw[l].0 + (raw[r].0 - raw[l].0) * (i - l) as f64 / (r - l) as f64
            }
        })
        .collect();
    // 九步的中位数：去掉跳八度的那些
    let smooth = (0..n)
        .map(|i| {
            let mut w: Vec<f64> = (0..9).map(|d| filled[(i + d).saturating_sub(4).min(n - 1)]).collect();
            w.sort_by(f64::total_cmp);
            w[4]
        })
        .collect();
    (smooth, base)
}

type Cache = HashMap<(PathBuf, String), &'static Parts>;
static PARTS: Mutex<Option<Cache>> = Mutex::new(None);

/// 拆一段录音。文件和取的范围没变过就不再拆。
pub fn of(path: &Path, src: &BlendSrc, stamp: &str) -> Result<&'static Parts, String> {
    let key = (path.to_path_buf(), format!("{:?}|{}|{}|{}", src.root, src.start, src.end, src.cycles));
    if let Some(p) = PARTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).get(&key).filter(|p| p.stamp == stamp) {
        return Ok(p);
    }
    let parts: &'static Parts = Box::leak(Box::new(take_apart(path, src, stamp)?));
    hiss(); // 现在就备好，别等到第一个音响的时候
    PARTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(key, parts);
    Ok(parts)
}

fn take_apart(path: &Path, src: &BlendSrc, stamp: &str) -> Result<Parts, String> {
    let (x, sr) = crate::voice_record::read(path)?;
    let sr = f64::from(sr);
    let whole = x.len() as f64;
    let mut x: Vec<f64> = x[(src.start * whole) as usize..((src.end * whole) as usize).min(x.len())].iter().map(|v| f64::from(*v)).collect();
    let mean = x.iter().sum::<f64>() / x.len().max(1) as f64;
    x.iter_mut().for_each(|v| *v -= mean);
    // 从声音开始的地方起：不然两边的起音对不齐
    let w = ((HOP * sr) as usize).max(1);
    let loud: Vec<f64> = x.chunks(w).map(|c| (c.iter().map(|v| v * v).sum::<f64>() / c.len() as f64).sqrt()).collect();
    let top = loud.iter().copied().fold(0.0, f64::max);
    if top < 1e-5 {
        return Err(format!("{}: silent there", path.display()));
    }
    let first = loud.iter().position(|v| *v > 0.06 * top).unwrap_or(0).saturating_sub(1) * w;
    x.drain(..first);
    x.truncate((LONGEST * sr) as usize);
    if (x.len() as f64) < 0.15 * sr {
        return Err(format!("{}: needs 0.15 s of sound or more", path.display()));
    }
    let n = (x.len() as f64 / (HOP * sr)) as usize;
    let f0 = match src.root {
        Some(r) => 440.0 * 2f64.powf((r - 69.0) / 12.0),
        None => {
            guess(&x, sr).ok_or_else(|| format!("{}: no steady pitch found - take a note that is held, or say which key it is (\"root\")", path.display()))?
        }
    };
    let (f, base) = track(&x, sr, f0, n);
    let hop = HOP * sr;
    // 每一步：取几个周期，拉成 2 的幂那么长，变换以后每隔 `cycles` 格就是一个泛音
    let cycles = src.cycles.round();
    let size = ((cycles * sr / base) as usize).next_power_of_two().clamp(1024, 8192);
    let parts: Vec<Vec<(f64, f64)>> = spread(n, |i| {
        let len = cycles * sr / f[i];
        let from = i as f64 * hop - len / 2.0;
        let (mut re, mut im) = (vec![0.0; size], vec![0.0; size]);
        for (j, r) in re.iter_mut().enumerate() {
            let t = j as f64 / size as f64;
            *r = (0.5 - 0.5 * (TAU * t).cos()) * at4(&x, from + t * len);
        }
        fft(&mut re, &mut im, false);
        let most = K.min((0.45 * sr / f[i]) as usize).min(size / 2 / cycles as usize - 1);
        (1..=K)
            .map(|k| {
                if k > most {
                    return (0.0, 0.0);
                }
                // 相位量在窗的正中：每个泛音往前转半个窗，正好是 cycles × k / 2 圈
                let b = k * cycles as usize;
                let turn = if b % 2 == 1 { -1.0 } else { 1.0 };
                (4.0 * re[b] * turn / size as f64, 4.0 * im[b] * turn / size as f64)
            })
            .collect()
    });
    let amp: Vec<f64> = parts.iter().map(|p| p.iter().map(|c| c.0 * c.0 + c.1 * c.1).sum::<f64>().sqrt()).collect();
    let env: Vec<f64> = (0..n).map(|i| (0..5).map(|d| amp[(i + d).saturating_sub(2).min(n - 1)]).sum::<f64>() / 5.0).collect();
    // 平常最响的样子；拨、敲的头一下比它响得多，最多让它响一倍
    let mut sorted = env.clone();
    sorted.sort_by(f64::total_cmp);
    let top = sorted[(n * 97 / 100).min(n - 1)].max(0.5 * sorted[n - 1]).max(1e-9);
    // 泛音以外剩下的：把每一步的泛音画回去，叠着减掉
    let cycle: Vec<Vec<f32>> = spread(n, |i| {
        let (mut re, mut im) = (vec![0.0; 1024], vec![0.0; 1024]);
        for (k, c) in parts[i].iter().enumerate() {
            (re[k + 1], im[k + 1]) = *c;
        }
        // Σ c·e^{ikφ} 的实部
        fft(&mut re, &mut im, true);
        re.iter().map(|v| *v as f32).collect()
    });
    let mut rest = vec![0.0; x.len()];
    let half = hop.max(1.0);
    for (t, r) in rest.iter_mut().enumerate() {
        let q = t as f64 / half;
        let i = (q as usize).min(n - 1);
        let mut y = 0.0;
        for (j, w) in [(i, 1.0 - (q - i as f64).min(1.0)), ((i + 1).min(n - 1), (q - i as f64).min(1.0))] {
            let ph = (t as f64 - j as f64 * hop) * f[j] / sr;
            y += w * around(&cycle[j], ph.rem_euclid(1.0) % 1.0);
        }
        *r = x[t] - y;
    }
    // 噪声：剩下的每一段变换，各频带的平均
    const NW: usize = 1024;
    let power: Vec<Vec<f64>> = spread(n, |i| {
        let from = (i as f64 * hop) as i64 - NW as i64 / 2;
        let (mut re, mut im) = (vec![0.0; NW], vec![0.0; NW]);
        for (j, r) in re.iter_mut().enumerate() {
            *r = (0.5 - 0.5 * (TAU * j as f64 / NW as f64).cos()) * usize::try_from(from + j as i64).ok().and_then(|q| rest.get(q)).copied().unwrap_or(0.0);
        }
        fft(&mut re, &mut im, false);
        let (mut sum, mut count) = ([0.0; BANDS], [0.0f64; BANDS]);
        for k in 0..NW / 2 {
            let hz = k as f64 * sr / NW as f64;
            let b = (1..BANDS).find(|b| hz < edge(*b)).unwrap_or(BANDS) - 1;
            sum[b] += re[k] * re[k] + im[k] * im[k];
            count[b] += 1.0;
        }
        // 窗的能量是 3/8 × 长；噪声的密度照放的时候用的那些噪声（48 kHz 的白噪声）说
        (0..BANDS).map(|b| (sum[b] / count[b].max(1.0) / (0.375 * NW as f64) * NOISE_SR / sr).sqrt()).collect()
    });
    let ln = |v: f64| v.ln() as f32;
    let mut shape = Vec::with_capacity(n * K);
    let mut noise = Vec::with_capacity(n * BANDS);
    for i in 0..n {
        let e = env[i].max(1e-4 * top);
        shape.extend(parts[i].iter().map(|c| ln(((c.0 * c.0 + c.1 * c.1).sqrt() / e).max(1e-9)).max(NONE)));
        noise.extend(power[i].iter().map(|v| ln((v / e).max(1e-5))));
    }
    let loudest = (0..n).max_by(|a, b| env[*a].total_cmp(&env[*b])).unwrap_or(0);
    let angle = |k: usize| parts[loudest][k].1.atan2(parts[loudest][k].0);
    let phase = (0..K).map(|k| (angle(k) - (k + 1) as f64 * angle(0)).rem_euclid(TAU) as f32).collect();
    let part_db = |a: f64, b: f64| {
        let r = (a * n as f64) as usize..((b * n as f64) as usize).max((a * n as f64) as usize + 1).min(n);
        let len = r.len().max(1) as f64;
        20.0 * (env[r].iter().sum::<f64>() / len).max(1e-9).log10()
    };
    Ok(Parts {
        pitch_hz: base,
        seconds: x.len() as f64 / sr,
        decays: part_db(0.15, 0.25) - part_db(0.55, 0.65) > 6.0,
        stamp: stamp.to_string(),
        sr,
        n,
        steady: env.iter().rposition(|v| *v > 0.25 * top).unwrap_or(n - 1),
        shape,
        env: env.iter().map(|v| ln((v / top).max(1e-4))).collect(),
        cents: f.iter().map(|v| (1200.0 * (v / base).log2()) as f32).collect(),
        noise,
        phase,
        rest: rest[..((0.3 * sr) as usize).min(rest.len())].iter().map(|v| (v / top) as f32).collect(),
    })
}

/// 各频带的噪声：一段白噪声（48 kHz，均方根 1）切成 14 份，首尾接得上，一直绕着读。
fn hiss() -> &'static Vec<Vec<f32>> {
    static H: OnceLock<Vec<Vec<f32>>> = OnceLock::new();
    H.get_or_init(|| {
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        let mut turn = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 11) as f64 / (1u64 << 53) as f64 * TAU
        };
        (0..BANDS)
            .map(|b| {
                let (mut re, mut im) = (vec![0.0; NOISE_LEN], vec![0.0; NOISE_LEN]);
                for k in 1..NOISE_LEN / 2 {
                    let hz = k as f64 * NOISE_SR / NOISE_LEN as f64;
                    let a = turn();
                    if (edge(b)..edge(b + 1)).contains(&hz) {
                        (re[k], im[k]) = (a.cos(), a.sin());
                    }
                }
                fft(&mut re, &mut im, true);
                // N/2 个幅度 1 的正弦加起来均方是 N/4
                let g = 1.0 / (NOISE_LEN as f64 / 4.0).sqrt();
                re.iter().map(|v| (v * g) as f32).collect()
            })
            .collect()
    })
}

/// 一个声部放混合时的样子。
#[derive(Clone)]
pub struct BlendState {
    /// 响了多久（步）。
    age: f64,
    /// 现在的周期和接下来的，过渡到第几个样本了、一共几个。
    now: Vec<f32>,
    next: Vec<f32>,
    at: f64,
    len: f64,
    hiss_now: [f64; BANDS],
    hiss_next: [f64; BANDS],
    hiss_at: f64,
    phase_of_b: bool,
    /// 起音里两边各占多少、放到第几个样本。
    share: [f64; 2],
    head: f64,
    /// 现在的音高偏多少音分。
    pub cents: f64,
    started: bool,
}

impl Default for BlendState {
    fn default() -> Self {
        Self {
            age: 0.0,
            now: vec![0.0; 8],
            next: vec![0.0; 8],
            at: 0.0,
            len: 1.0,
            hiss_now: [0.0; BANDS],
            hiss_next: [0.0; BANDS],
            hiss_at: 0.0,
            phase_of_b: false,
            share: [0.0; 2],
            head: 0.0,
            cents: 0.0,
            started: false,
        }
    }
}

/// 响了 `t` 步以后，读到录音的哪一步。
fn place(p: &Parts, s: &BlendSrc, t: f64) -> f64 {
    let last = (p.n - 1) as f64;
    if !s.hold.unwrap_or(!p.decays) {
        return t.min(last);
    }
    let lo = s.hold_start * last;
    let span = (s.hold_end * last).min(p.steady as f64).max(lo + 4.0).min(last) - lo;
    if t < lo || span < 1.0 {
        return t.min(last);
    }
    let u = (t - lo) % (2.0 * span);
    lo + if u < span { u } else { 2.0 * span - u }
}

fn between(v: &[f32], width: usize, p: f64, k: usize) -> f64 {
    let i = p as usize;
    let f = p - i as f64;
    let a = f64::from(v[i * width + k]);
    a + (f64::from(v.get((i + 1) * width + k).copied().unwrap_or(v[i * width + k])) - a) * f
}

impl BlendState {
    /// 新的一个音。`fresh`：声部原来是空的（不是的话从正在响的那个周期过渡过来，不断）。
    pub fn start(&mut self, fresh: bool, seed: f64) {
        self.age = 0.0;
        self.head = 0.0;
        self.started = false;
        if fresh {
            self.now.iter_mut().chain(&mut self.next).for_each(|v| *v = 0.0);
            self.hiss_now = [0.0; BANDS];
            self.hiss_next = [0.0; BANDS];
            self.hiss_at = (seed * NOISE_LEN as f64).floor();
        }
    }

    /// 每一小段开头叫一次：该换周期了就照现在的比例算一个新的。`hz`：现在弹的音；`rate`：每秒几个样本。
    pub fn turn(&mut self, b: &Blend, parts: [&Parts; 2], hz: f64, mix: f64, rate: f64) {
        if self.started && self.at < self.len {
            return;
        }
        if !self.started {
            self.phase_of_b = mix >= 0.5;
            self.share = [1.0 - mix, mix];
        } else {
            self.age += self.at / rate / HOP;
        }
        let first = !self.started;
        self.started = true;
        // 走到一半就换新音的：从听到的那个样子接着走
        if first && self.at < self.len {
            let (x, n) = (self.at / self.len, self.next.len());
            let heard: Vec<f32> = (0..n).map(|i| self.tone(i as f64 / n as f64) as f32).collect();
            self.next = heard;
            for (n, o) in self.hiss_next.iter_mut().zip(&self.hiss_now) {
                *n = o + (*n - o) * x;
            }
        }
        std::mem::swap(&mut self.now, &mut self.next);
        self.hiss_now = self.hiss_next;
        self.at = 0.0;
        // 头一个周期很快就到（一毫秒），起音不糊
        self.len = (if first { 0.001 } else { HOP } * rate).max(1.0);
        let pos = [place(parts[0], &b.a, self.age), place(parts[1], &b.b, self.age)];
        let side = |which: &str| match which {
            "a" => 0.0,
            "b" => 1.0,
            _ => mix,
        };
        let lerp = |x: f64, y: f64, m: f64| x + (y - x) * m;
        let loud = lerp(between(&parts[0].env, 1, pos[0], 0), between(&parts[1].env, 1, pos[1], 0), side(&b.level)).exp();
        self.cents = lerp(between(&parts[0].cents, 1, pos[0], 0), between(&parts[1].cents, 1, pos[1], 0), side(&b.pitch));
        let either = b.keep == "either";
        // 自然对数的两个数按比例混：分贝，或者幅度
        let join = |x: f64, y: f64| if either { (1.0 - mix) * x.exp() + mix * y.exp() } else { lerp(x, y, mix).exp() };
        let most = ((0.45 * rate / 2.0 / hz) as usize).clamp(1, K);
        let read = |s: usize, k: usize| -> f64 {
            let (p, src) = (parts[s], [&b.a, &b.b][s]);
            if !src.formant {
                return between(&p.shape, K, pos[s], k);
            }
            let q = (k + 1) as f64 * hz / p.pitch_hz - 1.0;
            if q >= (K - 1) as f64 {
                return f64::from(NONE);
            }
            let q = q.max(0.0);
            let i = q as usize;
            lerp(between(&p.shape, K, pos[s], i), between(&p.shape, K, pos[s], i + 1), q - i as f64)
        };
        let size = if most > 100 {
            2048
        } else if most > 40 {
            1024
        } else {
            512
        };
        let (mut re, mut im) = (vec![0.0; size], vec![0.0; size]);
        let mut power = 0.0;
        let phase = &parts[usize::from(self.phase_of_b)].phase;
        for k in 0..most {
            let a = join(read(0, k), read(1, k));
            power += a * a;
            let th = f64::from(phase[k]);
            (re[k + 1], im[k + 1]) = (a * th.cos(), a * th.sin());
        }
        fft(&mut re, &mut im, true);
        let g = loud * LEVEL / power.sqrt().max(1e-9);
        self.next.clear();
        self.next.extend(re.iter().map(|v| (v * g) as f32));
        for (n, h) in self.hiss_next.iter_mut().enumerate() {
            *h = join(between(&parts[0].noise, BANDS, pos[0], n), between(&parts[1].noise, BANDS, pos[1], n)) * loud * LEVEL;
        }
    }

    /// 相位 `ph`（0…1）上的泛音。
    pub fn tone(&self, ph: f64) -> f64 {
        let x = (self.at / self.len).min(1.0);
        around(&self.now, ph) * (1.0 - x) + around(&self.next, ph) * x
    }

    /// 泛音以外的（左、右），再往前走一个样本。
    pub fn rest(&mut self, b: &Blend, parts: [&Parts; 2], hz: f64, rate: f64) -> [f64; 2] {
        let x = (self.at / self.len).min(1.0);
        let i = self.hiss_at as usize;
        let f = self.hiss_at - i as f64;
        let mut out = [0.0; 2];
        let read = |h: &[f32], i: usize| f64::from(h[i & (NOISE_LEN - 1)]) * (1.0 - f) + f64::from(h[(i + 1) & (NOISE_LEN - 1)]) * f;
        for (n, h) in hiss().iter().enumerate() {
            let g = self.hiss_now[n] + (self.hiss_next[n] - self.hiss_now[n]) * x;
            if g > 1e-5 {
                // 左右一半是同一个噪声：宽一点，合成一路也不变薄
                let (m, s) = (read(h, i), read(h, i + NOISE_LEN / 2));
                out[0] += g * (0.8 * m + 0.6 * s);
                out[1] += g * (0.8 * m - 0.6 * s);
            }
        }
        let t = self.head / rate;
        for (s, src) in [&b.a, &b.b].into_iter().enumerate() {
            if t < src.attack && self.share[s] > 0.01 {
                // 真的起音换掉这一截的噪声：噪声一点点进来，它一点点出去
                let (y, k) = (t / src.attack, self.share[s]);
                let p = parts[s];
                let q = t * p.sr * hz / p.pitch_hz;
                let j = q as usize;
                let v = if j + 1 < p.rest.len() { f64::from(p.rest[j]) + f64::from(p.rest[j + 1] - p.rest[j]) * (q - j as f64) } else { 0.0 };
                for o in &mut out {
                    *o = *o * (1.0 - k + k * y.sqrt()) + v * (1.0 - y).sqrt() * k * LEVEL;
                }
            }
        }
        self.head += 1.0;
        self.at += 1.0;
        self.hiss_at = (self.hiss_at + NOISE_SR / rate) % NOISE_LEN as f64;
        out
    }
}
