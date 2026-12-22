//! 从一下镲的录音里量出 [`Shimmer`]：每三分之一倍频程一条音量曲线，加上从噪声里突出来的几十个分音。

use std::f64::consts::{PI, TAU};

use manguebyte::dsp::fft::{Complex, RealFft};

use crate::kit::Part;
use crate::shimmer::{Band, Shimmer, Splitter};

/// 频带的边（Hz）：150 Hz … 15 kHz 每个三分之一倍频程，下面两个宽的（鼓槌的"咚"），上面一个。
fn edges() -> Vec<f64> {
    [40.0, 85.0].into_iter().chain((0..=20).map(|i| 150.0 * 2f64.powf(f64::from(i) / 3.0))).chain([19_000.0]).collect()
}
/// 曲线的时刻：起音头 40 ms 每 2 ms 一点，越往后越疏（[间隔, 到几秒为止]）；窄的频带变得慢，再疏些（见 [`steps`]）。
const STEPS: [[f64; 2]; 5] = [[0.002, 0.04], [0.005, 0.2], [0.01, 0.8], [0.025, 2.0], [0.08, 7.0]];
/// 头这么久（秒）用短的窗量：起音的尖不能抹掉。
const SHARP: f64 = 0.04;
/// 比最响的频带低这么多就当没有声音了。
const FLOOR_DB: f64 = 72.0;

/// 这一件是不是要照镲来量：开镲、吊镲、中国镲、水镲（名字里有）。闭镲、踩镲、叮叮镲不是。
pub fn is_cymbal(name: &str) -> bool {
    let n = name.to_ascii_lowercase().replace(['-', ' '], "_");
    if n.contains("choke") {
        return false;
    }
    ["crash", "china", "splash"].iter().any(|w| n.contains(w)) || (n.contains("open") && n.contains("hat"))
}

/// 一个频带的 [`Band::steps`]；`window`：这个频带量一点用多长的窗（比窗密得多的点没有新东西）。
fn steps(window: f64) -> Vec<[f64; 2]> {
    let mut at = 0.0;
    STEPS
        .iter()
        .map(|&[step, until]| {
            let step = if until > SHARP { step.max((window / 3.0 * 1000.0).round() / 1000.0) } else { step };
            let count = ((until - at) / step).ceil().max(1.0);
            at += count * step;
            [step, count]
        })
        .collect()
}

/// `at` 附近 `window` 秒的平均能量（汉宁窗；录音开头以前当作没有声音）。
fn energy(p: &[f64], at: f64, window: f64, sr: f64) -> f64 {
    let half = (0.5 * window * sr).max(2.0);
    let mid = at * sr;
    let (mut sum, mut norm) = (0.0, 0.0);
    let mut i = (mid - half).ceil();
    while i <= mid + half {
        let w = 0.5 + 0.5 * (PI * (i - mid) / half).cos();
        norm += w;
        if i >= 0.0 {
            sum += w * p.get(i as usize).copied().unwrap_or(0.0);
        }
        i += 1.0;
    }
    sum / norm.max(1e-9)
}

/// 两个声道的功率谱加起来（汉宁窗；`size` 是补零以后的长度）。
fn spectrum(lr: &[Vec<f64>; 2], from: usize, len: usize, size: usize) -> Vec<f64> {
    let mut fft = RealFft::<f64>::new(size);
    let mut out = vec![Complex::ZERO; fft.spectrum_len()];
    let mut sum = vec![0.0; out.len()];
    for x in lr {
        let mut input = vec![0.0; size];
        for (i, y) in input.iter_mut().enumerate().take(len) {
            *y = x.get(from + i).copied().unwrap_or(0.0) * (0.5 - 0.5 * (TAU * i as f64 / len as f64).cos());
        }
        fft.forward(&input, &mut out);
        sum.iter_mut().zip(&out).for_each(|(s, c)| *s += c.norm_sqr());
    }
    sum
}

fn mean(x: &[f64]) -> f64 {
    x.iter().sum::<f64>() / x.len().max(1) as f64
}

fn round(v: f64, digits: i32) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return 0.0;
    }
    let scale = 10f64.powi(digits - 1 - v.abs().log10().floor() as i32);
    (v * scale).round() / scale
}

/// `lr`：从起音开始的一下。
pub(crate) fn measure(lr: &[Vec<f64>; 2], sr: f64) -> Shimmer {
    let square: Vec<f64> = lr[0].iter().zip(&lr[1]).map(|(a, b)| 0.5 * (a * a + b * b)).collect();
    // 收得快的（开镲）分音要早点量，也浮得早点。
    let part = |a: f64, z: f64| mean(&square[((a * sr) as usize).min(square.len())..((z * sr) as usize).min(square.len())]);
    let short = part(0.6, 0.8) < 0.01 * part(0.0, 0.2);
    let (from, len, rise) = if short { ((0.06 * sr) as usize, 32_768, 0.05) } else { ((0.12 * sr) as usize, 65_536, 0.07) };
    let whole = spectrum(lr, from, len, len);
    let halves = [spectrum(lr, from, len / 2, len), spectrum(lr, from + len / 2, len / 2, len)];
    let bin = sr / len as f64;
    let mut shimmer = Shimmer { correlation: 0.0, rise, bands: Vec::new() };
    let length = lr[0].len() as f64 / sr;
    let around = (200.0 / bin) as usize;
    let floor_of = |i: usize| {
        let mut v = whole[i.saturating_sub(around)..(i + around).min(whole.len())].to_vec();
        let mid = v.len() / 2;
        *v.select_nth_unstable_by(mid, f64::total_cmp).1
    };
    // 后面补零：尾巴不会绕回开头。
    let size = (lr[0].len() + (0.1 * sr) as usize).next_power_of_two();
    let mut split = [Splitter::new(&lr[0], size, sr), Splitter::new(&lr[1], size, sr)];
    for e in edges().windows(2) {
        let (lo, hi) = (e[0], e[1]);
        let (l, r) = (split[0].band(lo, hi), split[1].band(lo, hi));
        let p: Vec<f64> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a * a + b * b)).collect();
        // 窗太短，窄的频带里量到的是噪声自己的起伏。
        let (fine, coarse) = ((3.0 / (hi - lo)).max(0.003), (14.0 / (hi - lo)).max(0.012));
        let mut band = Band { lo: round(lo, 5), hi: round(hi, 5), share: 0.0, steps: steps(coarse), db: Vec::new(), modes: Vec::new() };
        band.db = band
            .times()
            .iter()
            .take_while(|t| **t < length)
            .map(|&t| {
                let x = ((t - SHARP) / SHARP).clamp(0.0, 1.0);
                let e = energy(&p, t, fine, sr) * (1.0 - x) + if x > 0.0 { energy(&p, t, coarse, sr) * x } else { 0.0 };
                10.0 * e.max(1e-20).log10()
            })
            .collect();
        // 分音：谱上的峰，从最响的数起，数到占了这个频带六成的能量再多几个；比周围的谱底高不到四倍的不算。
        let (i0, i1) = ((lo / bin).ceil() as usize, ((hi / bin).ceil() as usize).min(whole.len() - 3));
        let total: f64 = whole[i0..i1].iter().sum::<f64>().max(1e-30);
        let mut peaks: Vec<usize> = (i0..i1).filter(|&i| whole[i] > whole[i - 1] && whole[i] >= whole[i + 1]).collect();
        peaks.sort_by(|&a, &b| whole[b].total_cmp(&whole[a]));
        let (mut sum, mut enough) = (0.0, 0);
        while enough < peaks.len() && sum < 0.6 * total {
            sum += whole[peaks[enough]];
            enough += 1;
        }
        peaks.truncate((enough + 6).clamp(8, 40));
        let (mut modes, mut got) = (Vec::new(), 0.0);
        for i in peaks {
            if whole[i] < 4.0 * floor_of(i) {
                continue;
            }
            got += whole[i - 2..=i + 2].iter().sum::<f64>();
            // 前半段到后半段掉了多少 → 衰减。
            let top = |h: &[f64]| h[i - 1..=i + 1].iter().copied().fold(0.0, f64::max);
            let fall = (10.0 * (top(&halves[0]) / top(&halves[1]).max(1e-30)).log10()).clamp(2.0, 60.0);
            let t60 = 60.0 / fall * (0.5 * len as f64 / sr);
            // 量的是窗中间的大小，推回到起音。
            let amp = whole[i].sqrt() * 10f64.powf(3.0 * (from as f64 + 0.5 * len as f64) / sr / t60);
            let (a, m, c) = (whole[i - 1].max(1e-300).ln(), whole[i].max(1e-300).ln(), whole[i + 1].max(1e-300).ln());
            let hz = (i as f64 + (0.5 * (a - c) / (a - 2.0 * m + c).min(-1e-12)).clamp(-0.5, 0.5)) * bin;
            modes.push([hz, amp, t60]);
        }
        modes.sort_by(|a, b| a[0].total_cmp(&b[0]));
        (band.share, band.modes) = (round((got / total).min(0.985), 3), modes);
        shimmer.bands.push(band);
    }
    // 听不见的尾巴不要；振幅各频带自己最大的是 1。
    let top = shimmer.bands.iter().flat_map(|b| b.db.iter().copied()).fold(-200.0, f64::max);
    for b in &mut shimmer.bands {
        let keep = b.db.iter().rposition(|d| *d > top - FLOOR_DB).map_or(0, |i| i + 1);
        b.db.truncate(keep);
        b.db.iter_mut().for_each(|d| *d = d.max(top - 100.0).round());
        let most = b.modes.iter().map(|m| m[1]).fold(0.0, f64::max).max(1e-300);
        b.modes.retain(|m| m[1] > 0.003 * most);
        b.modes.iter_mut().for_each(|m| *m = [round(m[0], 6), round(m[1] / most, 3), round(m[2], 3)]);
    }
    shimmer.bands.retain(|b| b.db.len() > 1);
    // 左右：1.5 … 12 kHz 头一秒的相关系数。
    let n = lr[0].len().min(sr as usize);
    let (mut l, mut r) = (split[0].band(1_500.0, 12_000.0), split[1].band(1_500.0, 12_000.0));
    l.truncate(n);
    r.truncate(n);
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let correlation = dot(&l, &r) / (dot(&l, &l) * dot(&r, &r)).sqrt().max(1e-30);
    shimmer.correlation = (correlation.clamp(0.0, 1.0) * 100.0).round() / 100.0;
    shimmer
}

/// 一个部分，里面是这一下镲。
pub(crate) fn part(lr: &[Vec<f64>; 2], sr: f64, seed: usize) -> Part {
    let n = lr[0].len().min(sr as usize);
    let level = |x: &[f64]| x[..n].iter().map(|v| v * v).sum::<f64>().max(1e-20);
    let pan = (4.0 / PI * (level(&lr[1]) / level(&lr[0])).sqrt().atan() - 1.0).clamp(-1.0, 1.0);
    Part {
        about: String::new(),
        velocity: Default::default(),
        f0: 1_000.0,
        gain: 1.0,
        pan: (pan * 100.0).round() / 100.0,
        seed,
        steep: false,
        modes: Vec::new(),
        phases: Vec::new(),
        glide: None,
        noise: None,
        layers: Vec::new(),
        width: 0.0,
        mode_vel: 1.4,
        mode_attack: 0.0,
        swell_above: 0.0,
        drive: 0.0,
        shimmer: Some(measure(lr, sr)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for n in ["open_hat", "hihat_open_tip", "Crash Left Shank", "china", "hi_hat_open"] {
            assert!(is_cymbal(n), "{n}");
        }
        for n in ["closed_hat", "ride", "crash_choke", "kick_open", "triangle_open"] {
            assert!(!is_cymbal(n), "{n}");
        }
    }

    #[test]
    fn a_swelling_band_and_its_partials_are_measured_back() {
        // 3.5 kHz 的一个分音，20 dB 一秒地落；一敲下去从 -20 dB 过 60 ms 涌到满。
        let sr = 48_000.0;
        let x: Vec<f64> = (0..96_000)
            .map(|i| {
                let t = i as f64 / sr;
                0.2 * (1.0 - 0.9 * (-t / 0.02).exp()) * 10f64.powf(-t) * (TAU * 3_500.0 * t).sin()
            })
            .collect();
        let s = measure(&[x.clone(), x], sr);
        assert!(s.correlation > 0.99 && s.check().is_ok());
        let b = s.bands.iter().find(|b| b.lo < 3_500.0 && b.hi > 3_500.0).unwrap();
        let m = b.modes.iter().max_by(|a, b| a[1].total_cmp(&b[1])).unwrap();
        assert!((m[0] - 3_500.0).abs() < 1.0 && (m[2] / 3.0 - 1.0).abs() < 0.1, "{m:?}");
        assert!(b.share > 0.9);
        // 靠近频带边上的音分在相邻的两个频带里：加起来看。
        let at = |t: f64| {
            let power = |b: &Band| 10f64.powf(b.db[b.times().iter().position(|x| *x >= t - 1e-9).unwrap()] / 10.0);
            10.0 * s.bands.iter().filter(|b| b.lo > 2_000.0 && b.hi < 6_000.0).map(power).sum::<f64>().log10()
        };
        assert!((at(0.2) - (-17.0 - 4.0)).abs() < 1.5, "{}", at(0.2));
        assert!(at(0.004) < at(0.08) - 6.0, "the swell is kept: {} {}", at(0.004), at(0.08));
    }
}
