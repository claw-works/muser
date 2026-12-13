//! 训练歌手之前的预处理（`muser singer align`）：每一句录音里，每个字从哪儿开始、元音从哪儿开始、到哪儿结束，连同音高。
//!
//! 录的时候是一拍一个字（平着念），或者照着谱上的时间（照旋律唱），所以每个字大概在哪儿是已知的；这里只在那附近
//! 找准确的位置。结果写到歌手目录的 `align.json`、`feats/<句>.f0`、`stats.json`，muser-singer 训练时读它们。
//!
//! 歌手目录（和 muser-singer 共用）：`session.json`（要录的句子）、`takes.json`（录了哪些、拍点在录音的第几秒）、
//! `takes/<音高|sung>/<句>.wav`。

use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::yssinger::{conv_same, fft, hanning, midi_hz};

/// 分析用的采样率和帧长（一帧 5 毫秒）：和 muser-singer 的模型一样。
pub const SR: f64 = 32000.0;
pub const HOP: usize = 160;
const FS: f64 = SR / HOP as f64;

pub const INITIALS: [&str; 24] = ["", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x", "zh", "ch", "sh", "r", "z", "c", "s", "y", "w"];
const UNVOICED: [&str; 17] = ["b", "p", "f", "d", "t", "g", "k", "h", "j", "q", "x", "zh", "ch", "sh", "z", "c", "s"];

/// 浊声母：元音之前占多久（常规值；清声母是量的）。
fn lead_of(ini: &str) -> f64 {
    match ini {
        "" => 0.0,
        "y" | "w" => 0.04,
        "m" | "r" => 0.07,
        "n" => 0.06,
        "l" => 0.05,
        _ => 0.05,
    }
}

/// 拼音 → (声母, 韵母)。y / w 也当声母。
pub fn split(syl: &str) -> (String, String) {
    let s = syl.to_lowercase().trim().replace('v', "ü");
    for i in ["zh", "ch", "sh"].iter().chain(INITIALS.iter().filter(|i| i.len() == 1)) {
        if s.starts_with(i) && s.len() > i.len() {
            return ((*i).to_string(), s[i.len()..].to_string());
        }
    }
    (String::new(), s)
}

/// 歌手的目录：名字里有路径分隔符的就是路径，不然到放歌手的地方找（没有就放在头一个地方）。
pub fn singer_dir(name: &str) -> PathBuf {
    let name = name.trim();
    if name.contains('/') || name.contains(std::path::MAIN_SEPARATOR) {
        return PathBuf::from(crate::plugin::expand_home(name).into_owned());
    }
    let roots = crate::yssinger::roots();
    roots.iter().map(|r| r.join(name)).find(|d| d.is_dir()).unwrap_or_else(|| roots.first().cloned().unwrap_or_default().join(name))
}

pub fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

pub fn write_json(path: &Path, v: &Value) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    // 先写到旁边再改名：训练、页面可能正在读。
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(v).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

// —— 信号处理的小工具 ——

/// numpy 的 percentile（线性插值）。
fn percentile(x: &[f64], p: f64) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    let mut s = x.to_vec();
    s.sort_by(f64::total_cmp);
    let pos = p / 100.0 * (s.len() - 1) as f64;
    let (i, w) = (pos as usize, pos.fract());
    s[i] * (1.0 - w) + s[(i + 1).min(s.len() - 1)] * w
}

fn median(x: &[f64]) -> f64 {
    percentile(x, 50.0)
}

/// 四阶巴特沃斯高通，拆成两个二阶节：(b0, b1, b2, a1, a2)。
fn butter4_highpass(fc: f64) -> [[f64; 5]; 2] {
    let w = 2.0 * PI * fc / SR;
    let (c, s) = (w.cos(), w.sin());
    [PI / 8.0, 3.0 * PI / 8.0].map(|a| {
        let alpha = s / (2.0 * (1.0 / (2.0 * a.cos())));
        let a0 = 1.0 + alpha;
        [(1.0 + c) / 2.0 / a0, -(1.0 + c) / a0, (1.0 + c) / 2.0 / a0, -2.0 * c / a0, (1.0 - alpha) / a0]
    })
}

fn sos(x: &mut [f64], sections: &[[f64; 5]]) {
    for [b0, b1, b2, a1, a2] in sections {
        let (mut z1, mut z2) = (0.0, 0.0);
        for v in x.iter_mut() {
            let y = b0 * *v + z1;
            z1 = b1 * *v - a1 * y + z2;
            z2 = b2 * *v - a2 * y;
            *v = y;
        }
    }
}

/// 正着滤一遍、反着滤一遍（没有相位移动）；两头按奇对称接出去一段，免得开头有一下跳。
fn filtfilt(x: &[f64], sections: &[[f64; 5]]) -> Vec<f64> {
    let n = x.len();
    let pad = 2000.min(n.saturating_sub(1));
    let mut y = Vec::with_capacity(n + 2 * pad);
    y.extend((1..=pad).rev().map(|i| 2.0 * x[0] - x[i]));
    y.extend_from_slice(x);
    y.extend((1..=pad).map(|i| 2.0 * x[n - 1] - x[n - 1 - i]));
    sos(&mut y, sections);
    y.reverse();
    sos(&mut y, sections);
    y.reverse();
    y[pad..pad + n].to_vec()
}

/// 温和的降噪：这一句里最静的那些时刻就是环境声的样子，照它把每个频率上"不比环境声大多少"的部分压下去，最多压 12 dB。
pub fn denoise(y: &[f64]) -> Vec<f64> {
    const N: usize = 1024;
    const H: usize = 256;
    let floor = 10f64.powf(-12.0 / 20.0);
    let win: Vec<f64> = (0..N).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / N as f64).cos()).collect();
    let frames = (y.len() + N).saturating_sub(N).div_ceil(H) + 1;
    let mut x = vec![0.0; (frames - 1) * H + N];
    x[N / 2..N / 2 + y.len()].copy_from_slice(y);
    let bins = N / 2 + 1;
    let spectrum = |t: usize, re: &mut [f64], im: &mut [f64]| {
        for i in 0..N {
            re[i] = x[t * H + i] * win[i];
            im[i] = 0.0;
        }
        fft(re, im, false);
    };
    let (mut re, mut im) = (vec![0.0; N], vec![0.0; N]);
    let mut p = vec![0.0f64; frames * bins];
    for t in 0..frames {
        spectrum(t, &mut re, &mut im);
        for b in 0..bins {
            p[t * bins + b] = re[b] * re[b] + im[b] * im[b];
        }
    }
    // 环境声的谱：最静的那十分之一帧的平均。
    let mut order: Vec<usize> = (0..frames).collect();
    let energy: Vec<f64> = (0..frames).map(|t| p[t * bins..(t + 1) * bins].iter().sum()).collect();
    order.sort_by(|a, b| energy[*a].total_cmp(&energy[*b]));
    let quiet = &order[..(frames / 10).max(4).min(frames)];
    let noise: Vec<f64> = (0..bins).map(|b| quiet.iter().map(|t| p[t * bins + b]).sum::<f64>() / quiet.len() as f64).collect();
    // 在频率（3 格）和时间（5 帧）上抹平一点，免得一格一格地闪；边上照镜子接。
    let mirror = |i: i64, n: usize| -> usize {
        let n = n as i64;
        (if i < 0 {
            -i - 1
        } else if i >= n {
            2 * n - 1 - i
        } else {
            i
        })
        .clamp(0, n - 1) as usize
    };
    let mut sf = vec![0.0f64; frames * bins];
    for t in 0..frames {
        for b in 0..bins {
            sf[t * bins + b] = (-1..=1).map(|d| p[t * bins + mirror(b as i64 + d, bins)]).sum::<f64>() / 3.0;
        }
    }
    let (mut out, mut norm) = (vec![0.0; x.len()], vec![0.0; x.len()]);
    for t in 0..frames {
        spectrum(t, &mut re, &mut im);
        for b in 0..bins {
            let sm = (-2..=2).map(|d| sf[mirror(t as i64 + d, frames) * bins + b]).sum::<f64>() / 5.0;
            let snr = (sm / (noise[b] + 1e-20) - 1.0).max(0.0);
            let g = (snr / (snr + 1.0)).max(floor);
            re[b] *= g;
            im[b] *= g;
            if b > 0 && b < N / 2 {
                re[N - b] *= g;
                im[N - b] *= g;
            }
        }
        fft(&mut re, &mut im, true);
        for i in 0..N {
            out[t * H + i] += re[i] / N as f64 * win[i];
            norm[t * H + i] += win[i] * win[i];
        }
    }
    (0..y.len()).map(|i| out[i + N / 2] / norm[i + N / 2].max(1e-10)).collect()
}

/// 读一条录音：单声道、32 kHz。
pub fn load(path: &Path) -> Result<Vec<f64>, String> {
    let (mono, sr) = crate::voice_record::read(path)?;
    let mono = if (f64::from(sr) - SR).abs() < 0.5 {
        mono
    } else {
        let mut b = manguebyte::prelude::AudioBuffer::<f32>::new(1, mono.len());
        b.channel_mut(0).copy_from_slice(&mono);
        manguebyte::dsp::resample(&b, f64::from(sr), SR).channel(0).to_vec()
    };
    Ok(mono.iter().map(|v| f64::from(*v)).collect())
}

/// 读一句录音，滤掉 70 Hz 以下（那儿只有风扇、桌子、电流的嗡声），再做温和的降噪。
pub fn load_take(path: &Path) -> Result<Vec<f64>, String> {
    Ok(denoise(&filtfilt(&load(path)?, &butter4_highpass(70.0))))
}

/// 一句录音录得怎么样：峰值（0…1）、念着时多响、没念时多吵（dBFS）、两者差多少（信噪比）。
/// 不用知道字在哪：切成 50 毫秒一格，最响的那五分之一算"念着"，最静的那十分之一算"没念"。量的是滤过、降噪之后的。
#[derive(Clone, Copy, Debug)]
pub struct Quality {
    pub peak: f64,
    pub loud: f64,
    pub noise: f64,
    pub snr: f64,
}

pub fn take_quality(y: &[f64]) -> Quality {
    let peak = y.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let x = denoise(&filtfilt(y, &butter4_highpass(70.0)));
    let n = (0.05 * SR) as usize;
    let mut e: Vec<f64> =
        (0..x.len().saturating_sub(n)).step_by(n).map(|i| (x[i..i + n].iter().map(|v| v * v).sum::<f64>() / n as f64 + 1e-12).sqrt()).collect();
    if e.len() < 10 {
        return Quality { peak, loud: -99.0, noise: -99.0, snr: 0.0 };
    }
    e.sort_by(f64::total_cmp);
    let rms_db = |s: &[f64]| 20.0 * (s.iter().map(|v| v * v).sum::<f64>() / s.len() as f64).sqrt().log10();
    let (loud, noise) = (rms_db(&e[e.len() - e.len().div_ceil(5)..]), rms_db(&e[..(e.len() / 10).max(1)]));
    Quality { peak, loud, noise, snr: loud - noise }
}

/// 每帧的基频（Hz，0 是没有音高）和有声的把握（0…1）。自相关，取最短的那个周期。
pub fn f0_track(y: &[f64], lo: f64, hi: f64) -> (Vec<f64>, Vec<f64>) {
    let w = ((SR / lo * 2.5) as usize) | 1;
    let n = y.len() / HOP;
    let (l0, l1) = ((SR / hi) as usize, (SR / lo) as usize);
    let size = (w + l1 + 2).next_power_of_two();
    let (mut f0, mut conf) = (vec![0.0; n], vec![0.0; n]);
    let (mut re, mut im) = (vec![0.0; size], vec![0.0; size]);
    let at = |i: usize| if i >= w / 2 && i - w / 2 < y.len() { y[i - w / 2] } else { 0.0 };
    for i in 0..n {
        let frame: Vec<f64> = (0..w).map(|j| at(i * HOP + j)).collect();
        if frame.iter().map(|v| v * v).sum::<f64>() < 1e-6 * w as f64 {
            continue;
        }
        let mean = frame.iter().sum::<f64>() / w as f64;
        re.iter_mut().for_each(|v| *v = 0.0);
        im.iter_mut().for_each(|v| *v = 0.0);
        for (r, v) in re.iter_mut().zip(&frame) {
            *r = v - mean;
        }
        fft(&mut re, &mut im, false);
        for k in 0..size {
            re[k] = re[k] * re[k] + im[k] * im[k];
            im[k] = 0.0;
        }
        fft(&mut re, &mut im, true);
        let ac0 = re[0] / size as f64;
        if ac0 <= 0.0 {
            continue;
        }
        let nac = |j: usize| re[j] / size as f64 / (w - j) as f64 / (ac0 / w as f64);
        if l1 < l0 + 3 {
            continue;
        }
        let seg: Vec<f64> = (l0..l1).map(nac).collect();
        let peak = seg.iter().copied().fold(f64::MIN, f64::max);
        if peak < 0.45 {
            continue;
        }
        let first = (1..seg.len() - 1).find(|&j| seg[j] >= 0.9 * peak && seg[j] >= seg[j - 1] && seg[j] >= seg[j + 1]);
        let k = first.unwrap_or_else(|| (0..seg.len()).find(|&j| seg[j] == peak).unwrap_or(0)) + l0;
        let (a, b, c) = (nac(k - 1), nac(k), nac(k + 1));
        let k2 = k as f64 + 0.5 * (a - c) / (a - 2.0 * b + c + 1e-12);
        f0[i] = SR / k2;
        conf[i] = peak.min(1.0);
    }
    (f0, conf)
}

/// 一段一段连着是真的地方：(开头, 结尾之后)。
fn runs(mask: &[bool]) -> Vec<(usize, usize)> {
    let (mut out, mut a) = (Vec::new(), None);
    for (i, v) in mask.iter().enumerate() {
        match (*v, a) {
            (true, None) => a = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                a = None;
            }
            _ => {}
        }
    }
    if let Some(s) = a {
        out.push((s, mask.len()));
    }
    out
}

/// 每帧的响度：这一帧起 10 毫秒的均方根。
fn envelope(y: &[f64], n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| {
            let s = &y[(i * HOP).min(y.len())..(i * HOP + 2 * HOP).min(y.len())];
            (s.iter().map(|v| v * v).sum::<f64>() / s.len().max(1) as f64 + 1e-12).sqrt()
        })
        .collect()
}

/// 一个字在录音里的位置（秒）：辅音从哪儿开始、元音从哪儿开始、到哪儿结束。`how` 是元音的位置怎么定的。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Seg {
    pub syl: String,
    pub ini: String,
    pub fin: String,
    pub start: f64,
    pub vowel: f64,
    pub end: f64,
    /// 怎么定的：`U` 断开再起、`V` 连着变、`B` 找爆破、`G` 按拍子（没找到变化的地方）、`F` 整句都按拍子（候选不够）、`M` 人拖的。
    #[serde(default)]
    pub how: String,
}

/// 一句对齐的结果。
pub struct Aligned {
    pub segs: Vec<Seg>,
    pub f0: Vec<f64>,
    pub conf: Vec<f64>,
    /// 整句相对拍子平均晚多少秒。
    pub off: f64,
    /// 实际念在哪个音上（平着念；给的音太高太低时人会自己换八度），照旋律唱的是移了几个半音（0、±12）。
    pub pitch: Option<i64>,
}

/// 念的音高是知道的：只在它上下找，三个八度都试，取"认得出周期的里面最高的那个"
/// （往低八度找永远找得到——两个周期也是周期——所以不能谁把握大用谁）。
fn octave_search(y: &[f64], lo_hi: impl Fn(i64) -> (f64, f64)) -> (i64, Vec<f64>, Vec<f64>) {
    let e0 = envelope(y, y.len() / HOP);
    let thr = 0.15 * percentile(&e0, 95.0);
    let mut tries = Vec::new();
    for sh in [12i64, 0, -12] {
        let (lo, hi) = lo_hi(sh);
        let (f, c) = f0_track(y, lo, hi);
        let loud: Vec<usize> = (0..c.len().min(e0.len())).filter(|&i| e0[i] > thr).collect();
        let score = loud.iter().filter(|&&i| c[i] >= 0.8).count() as f64 / loud.len().max(1) as f64;
        tries.push((score, sh, f, c));
    }
    let top = tries.iter().map(|t| t.0).fold(0.0, f64::max);
    let pick = tries.iter().position(|t| t.0 >= 0.85 * top).unwrap_or(1);
    let (_, sh, f, c) = tries.swap_remove(pick);
    (sh, f, c)
}

/// 对齐一句。`first`：第一个字的拍点在录音的第几秒；`beat`：一拍几秒；`pitch`：念在哪个音上（平着念）；
/// `grid`：每个字的拍点离第一个字多少秒（没给 = 一拍一个）；`span`：谱上最低、最高的音（照旋律唱）。
pub fn align_take(y: &[f64], syl: &[String], first: f64, beat: f64, pitch: Option<i64>, grid: Option<&[f64]>, span: Option<(i64, i64)>) -> Aligned {
    let grid: Vec<f64> = grid.map_or_else(|| (0..syl.len()).map(|i| i as f64 * beat).collect(), <[f64]>::to_vec);
    let step: Vec<f64> = (0..grid.len()).map(|i| if i == 0 { beat } else { grid[i] - grid[i - 1] }).collect();
    let (real, f0, conf) = if let Some((lo, hi)) = span {
        let (sh, f, c) = octave_search(y, |sh| (midi_hz((lo + sh) as f64) * 0.75, midi_hz((hi + sh) as f64) * 1.33));
        (Some(sh), f, c)
    } else if let Some(p) = pitch {
        let (sh, f, c) = octave_search(y, |sh| (midi_hz((p + sh) as f64) * 0.7, midi_hz((p + sh) as f64) * 1.45));
        (Some(p + sh), f, c)
    } else {
        let (f, c) = f0_track(y, 70.0, 700.0);
        (None, f, c)
    };
    let n = f0.len();
    let env = envelope(y, n);
    let loud_thr = 0.06 * percentile(&env, 95.0);
    let loud: Vec<bool> = env.iter().map(|e| *e > loud_thr).collect();
    // 擦音（h f s x sh）总的声音不大，但 2.5 kHz 以上有东西：单看高处，比录音里最安静的时候高出 10 dB 就算有。
    let mut hf = y.to_vec();
    sos(&mut hf, &butter4_highpass(2500.0));
    let henv: Vec<f64> = envelope(&hf, n).iter().map(|e| (e * e - 1e-12 + 1e-14).max(0.0).sqrt()).collect();
    let hiss_thr = 3.2 * percentile(&henv, 10.0);
    let active: Vec<bool> = (0..n).map(|i| loud[i] || henv[i] > hiss_thr).collect();
    // 有声：音高认得很有把握（送气、擦音里偶尔也能凑出一点周期，把握只有 0.5 上下），而且连着 20 毫秒以上。
    let mut voiced: Vec<bool> = (0..n).map(|i| f0[i] > 0.0 && loud[i] && conf[i] >= 0.7).collect();
    for (a, b) in runs(&voiced) {
        if b - a < 4 {
            voiced[a..b].iter_mut().for_each(|v| *v = false);
        }
    }
    // 谱的变化：0–5 kHz 分 39 带，前后 30 毫秒的差。
    let flux = spectral_flux(y, n);
    // 每个字的元音从哪儿开始。候选有两种：
    //   "断开再起"（U）——没声（或清辅音）之后重新有声的那一刻；清声母的字只能落在这种上
    //   "连着变"（V）——声音没断、但嘴型变了（谱变化最快）的那一刻；w y l m n r 和零声母的字连着念就是这样
    // 人不会正好踩在拍子上，还可能整句晚小半拍，所以不能"哪个离拍子近用哪个"：
    // 整句一起排（动态规划），顺序不能乱、类型要对、相邻两个字的间隔尽量是一拍。
    let mut cand: Vec<(f64, char)> = runs(&voiced).into_iter().filter(|(a, e)| e - a >= 6).map(|(a, _)| (a as f64 / FS, 'U')).collect();
    let voiced_flux: Vec<f64> = (0..n).filter(|&i| voiced[i]).map(|i| flux[i]).collect();
    let thr = if voiced_flux.is_empty() { 1e9 } else { 0.45 * percentile(&voiced_flux, 95.0) };
    for k in 8..n.saturating_sub(8) {
        if voiced[k - 8..k + 8].iter().all(|v| *v)
            && flux[k] > thr
            && flux[k] == flux[k.saturating_sub(10)..(k + 11).min(n)].iter().copied().fold(f64::MIN, f64::max)
        {
            cand.push((k as f64 / FS, 'V'));
        }
    }
    cand.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let count = syl.len();
    let parts: Vec<(String, String)> = syl.iter().map(|s| split(s)).collect();
    let kinds: Vec<bool> = parts.iter().map(|p| UNVOICED.contains(&p.0.as_str())).collect();
    // 第 i 个字落在这个候选上合不合适（秒当单位的罚分）。
    let fit = |i: usize, kind: char| -> f64 {
        match (kind, kinds[i]) {
            // 拍子上的"虚"候选：实在找不到变化的地方（"念一"这种连得很紧的）才用
            ('G', true) => 0.35,
            ('G', false) => 0.12,
            ('U', true) => 0.0,
            (_, true) => 0.6,
            ('V', false) => 0.0,
            // 浊声母、零声母：多半是连着的，前面正好换气也行
            (_, false) => 0.08,
        }
    };
    let solve = |cand: &[(f64, char)]| -> Option<Vec<usize>> {
        let m = cand.len();
        if m < count || count == 0 {
            return None;
        }
        const INF: f64 = 1e9;
        let mut cost = vec![INF; count * m];
        let mut back = vec![0usize; count * m];
        for j in 0..m {
            cost[j] = fit(0, cand[j].1) + 0.5 * ((cand[j].0 - first - 0.15).abs() - 0.3).max(0.0);
        }
        for i in 1..count {
            for j in i..m {
                // 最后一个字后面得有声音
                let k0 = (cand[j].0 * FS) as usize;
                let tail = if i == count - 1 && !voiced[k0.min(n)..(k0 + 60).min(n)].iter().any(|v| *v) { 1.0 } else { 0.0 };
                for p in i - 1..j {
                    let gap = cand[j].0 - cand[p].0;
                    if gap < 0.3 * step[i] || cost[(i - 1) * m + p] >= INF {
                        continue;
                    }
                    let c = cost[(i - 1) * m + p] + (gap - step[i]).abs() + fit(i, cand[j].1) + tail;
                    if c < cost[i * m + j] {
                        cost[i * m + j] = c;
                        back[i * m + j] = p;
                    }
                }
            }
        }
        let last = &cost[(count - 1) * m..];
        let best = (0..m).min_by(|a, b| last[*a].total_cmp(&last[*b]))?;
        if last[best] >= INF {
            return None;
        }
        let mut path = vec![best];
        for i in (1..count).rev() {
            path.push(back[i * m + path[path.len() - 1]]);
        }
        path.reverse();
        Some(path)
    };
    let mut path = solve(&cand);
    if let (Some(p), None) = (&path, span) {
        // 只对平着念的做（照旋律唱的，人不照谱上的时间唱，拍点不可信）。
        // 第二遍：照第一遍估出"整句比拍子晚多少"（取中位数，个别字排错了不怕），在每个拍点上补一个"虚"候选再排一次。
        // 不补的话，连得很紧、找不到变化的字（"念一个字"的"一"）会被跳过去，后面的字整个错一位，最后一个字落到没声的地方。
        let off0 = median(&(0..count).map(|i| cand[p[i]].0 - first - grid[i]).collect::<Vec<_>>());
        let extra: Vec<(f64, char)> =
            (0..count).map(|i| first + off0 + grid[i]).filter(|t| !cand.iter().any(|c| (c.0 - t).abs() < 0.1)).map(|t| (t, 'G')).collect();
        if !extra.is_empty() {
            cand.extend(extra);
            cand.sort_by(|a, b| a.0.total_cmp(&b.0));
            path = solve(&cand);
        }
    }
    // 元音的位置。
    let rise = |k: usize| 20.0 * (env[k + 3] / env[k - 1]).log10();
    let vowels: Vec<(f64, char)> = match &path {
        Some(path) => (0..count)
            .map(|i| {
                let (t, kind) = cand[path[i]];
                let ini = parts[i].0.as_str();
                let k0 = (t * FS) as usize;
                if matches!(kind, 'V' | 'G') && kinds[i] {
                    // 清声母却落在"连着变"上：声音没断过（b d g 连着念时，闭着嘴那一下声带还在响）。
                    // 那就找爆破的那一下——前后 150 毫秒里能量涨得最快的地方（先掉下去、再猛地起来）。
                    let (lo, hi) = (k0.saturating_sub(30).max(4), (k0 + 30).min(n.saturating_sub(5)));
                    if let Some(kb) = (lo..hi).max_by(|a, b| rise(*a).total_cmp(&rise(*b)).then(b.cmp(a))) {
                        return ((kb + 1) as f64 / FS, 'B');
                    }
                }
                if kind == 'U' && matches!(ini, "b" | "d" | "g") {
                    // b d g：闭着嘴的那一下声带可能已经先响起来了（一条很弱的音），真正的字头是后面爆破的那一下。
                    // 往后 120 毫秒里要是有一下猛涨（20 毫秒里涨 8 dB 以上），元音从那儿算。
                    let hi = (k0 + 24).min(n.saturating_sub(5));
                    if let Some(kb) = (k0 + 3..hi).max_by(|a, b| rise(*a).total_cmp(&rise(*b)).then(b.cmp(a))).filter(|k| rise(*k) >= 8.0) {
                        return ((kb + 1) as f64 / FS, 'B');
                    }
                }
                // "连着变"的那一刻是辅音的正中：元音再晚半个辅音。
                (t + if kind == 'V' { 0.5 * lead_of(ini) } else { 0.0 }, kind)
            })
            .collect(),
        // 候选不够（念漏了字，或者太轻）：退回按拍子。
        None => (0..count).map(|i| (first + 0.15 + grid[i], 'F')).collect(),
    };
    let off = (0..count).map(|i| vowels[i].0 - (first + grid[i])).sum::<f64>() / count.max(1) as f64;
    let mut segs: Vec<Seg> = (0..count)
        .map(|i| {
            let (v, how) = vowels[i];
            let (ini, fin) = parts[i].clone();
            let start = if kinds[i] {
                // 清声母：从前面的声音停下（或者噪声起来）到元音开始；往回找到的那一段里，前面完全没声的不算。
                let k = ((v * FS) as usize).min(n);
                let mut j = k;
                while j > 0 && !voiced[j - 1] && (k - j) < (0.22 * FS) as usize {
                    j -= 1;
                }
                while j < k && !active[j] {
                    j += 1;
                }
                (j as f64 / FS).min(v - 0.02)
            } else {
                v - lead_of(&ini)
            };
            Seg { syl: syl[i].clone(), ini, fin, start: start.max(0.0), vowel: v, end: 0.0, how: how.to_string() }
        })
        .collect();
    for i in 0..count {
        // 这个字到哪儿：声音停下的地方（中间换气、谱上有休止的，不能把没声的那段也算进这个字），最晚到下一个字开始。
        let k = (segs[i].vowel * FS) as usize;
        let lim = if i + 1 < count { (segs[i + 1].start * FS) as usize } else { n.saturating_sub(1) };
        let (mut j, mut quiet) = (k, 0);
        while j < lim.min(n.saturating_sub(1)) {
            quiet = if loud[j] || j - k < 10 { 0 } else { quiet + 1 };
            if quiet >= 12 {
                // 连着 60 毫秒没声：就停在刚没声的地方
                j -= 11;
                break;
            }
            j += 1;
        }
        segs[i].end = (j as f64 / FS).max(segs[i].vowel + 0.05);
    }
    for i in 1..count {
        segs[i].start = segs[i].start.min(segs[i].vowel);
        if segs[i].start - segs[i - 1].end < 0.12 {
            segs[i - 1].end = segs[i].start;
        }
    }
    Aligned { segs, f0, conf, off, pitch: real }
}

/// 谱变化得多快（每帧一个数）：0–5 kHz 分 39 带的对数能量，前后 30 毫秒的差，再抹平一点。
fn spectral_flux(y: &[f64], n: usize) -> Vec<f64> {
    const N: usize = 512;
    let win: Vec<f64> = (0..N).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / N as f64).cos()).collect();
    let scale = 1.0 / win.iter().sum::<f64>();
    let frames = if y.len() >= N { (y.len() - N) / HOP + 1 } else { 0 };
    let mut bands = vec![[0.0f64; 39]; n];
    let (mut re, mut im) = (vec![0.0; N], vec![0.0; N]);
    for (t, band) in bands.iter_mut().enumerate().take(frames.min(n)) {
        for i in 0..N {
            re[i] = y[t * HOP + i] * win[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im, false);
        for (k, b) in band.iter_mut().enumerate() {
            *b = ((4 * k..4 * k + 8).map(|i| (re[i] * re[i] + im[i] * im[i]) * scale * scale).sum::<f64>() + 1e-9).ln();
        }
    }
    // 不够长的照最后一帧补
    for t in frames.min(n)..n {
        bands[t] = if frames > 0 { bands[frames.min(n) - 1] } else { [0.0; 39] };
    }
    let mut flux = vec![0.0; n];
    for j in 0..n.saturating_sub(12) {
        flux[j + 6] = (0..39).map(|k| (bands[j + 12][k] - bands[j][k]).abs()).sum::<f64>() / 39.0;
    }
    if n <= 9 {
        return flux;
    }
    let w = hanning(9);
    let ws: f64 = w.iter().sum();
    conv_same(&flux, &w.iter().map(|v| v / ws).collect::<Vec<_>>())
}

// —— 排句子 ——

/// 排好的情况（`muser singer prep`）。
#[derive(Debug, serde::Serialize)]
pub struct Prepared {
    pub lines: usize,
    pub syllables: usize,
    /// 这一次新加的句子。
    pub added: usize,
    pub pitches: Vec<i64>,
    /// 照这首歌的音域建议的音高（低、中、高）。
    pub suggested: Vec<i64>,
    pub bpm: f64,
    /// 旋律的音域。
    pub range: (i64, i64),
    /// 每个音高念一遍大约几分钟（含每句前的预备拍）。
    pub minutes: f64,
    /// 这首歌的句子在清单上的名字（照歌里的顺序，重复的只算一次）。
    pub ids: Vec<String>,
}

/// 工程里唱歌的那条轨（给了名字就是那条，不然是带拼音歌词的音最多的那条）。
pub fn sung_track(project: &muser_core::Project, name: Option<&str>) -> Option<usize> {
    let count = |ti: usize| crate::yssinger::syllables(project, ti).len();
    match name {
        Some(n) => project.tracks.iter().position(|t| t.name == n).filter(|&ti| count(ti) > 0),
        None => (0..project.tracks.len()).map(|ti| (count(ti), ti)).filter(|c| c.0 > 0).max_by_key(|c| (c.0, std::cmp::Reverse(c.1))).map(|c| c.1),
    }
}

/// 从一首歌的工程里取歌词，排成一句一句的，加进歌手目录的 `session.json`（同一句只录一次；以前排过的句子留着）。
/// 分句照工程 `lyrics` 的分行（太长的行从中间断开）；没有歌词文本、或者字数对不上，就按气口分。
/// `id` 是句子名字的前一半（一般是工程文件名）。`pitches` 没给：歌手已经有的就不动，没有就照这首歌的音域取低、中、高三个。
pub fn prepare(
    dir: &Path,
    project: &muser_core::Project,
    id: &str,
    track: Option<&str>,
    pitches: Option<&[i64]>,
    bpm: Option<f64>,
    longest: usize,
) -> Result<Prepared, String> {
    let ti = sung_track(project, track).ok_or("the project has no sung track (notes with pinyin lyrics)")?;
    let notes = crate::yssinger::syllables(project, ti);
    let is_han = |c: char| ('\u{4e00}'..='\u{9fff}').contains(&c);
    let text = project.lyrics.clone().unwrap_or_default();
    // 每行几个汉字（方括号里的段落名不算）
    let rows: Vec<usize> = text
        .lines()
        .map(|row| {
            let mut inside = false;
            row.chars()
                .filter(|c| {
                    if *c == '[' {
                        inside = true
                    }
                    let keep = !inside && is_han(*c);
                    if *c == ']' {
                        inside = false
                    }
                    keep
                })
                .count()
        })
        .filter(|n| *n > 0)
        .collect();
    let mut groups: Vec<&[crate::yssinger::Syllable]> = Vec::new();
    if rows.is_empty() || rows.iter().sum::<usize>() > notes.len() {
        // 按气口：两个字之间空了 0.6 秒以上就断；一句最多 9 个字
        let mut a = 0;
        for i in 1..=notes.len() {
            if i == notes.len() || notes[i].start - (notes[i - 1].start + notes[i - 1].length) > 0.6 || i - a >= 9 {
                groups.push(&notes[a..i]);
                a = i;
            }
        }
    } else {
        // 歌词唱了几遍：一遍一遍套
        let mut i = 0;
        'all: loop {
            for n in &rows {
                if i >= notes.len() {
                    break 'all;
                }
                let mut seg = &notes[i..(i + n).min(notes.len())];
                i += n;
                while seg.len() > longest.max(2) {
                    let (head, rest) = seg.split_at(seg.len() / 2);
                    groups.push(head);
                    seg = rest;
                }
                groups.push(seg);
            }
        }
    }
    // 音符上没写汉字的工程：汉字从工程的歌词里按行取（字数对得上才用）
    let hanzi: Vec<Vec<char>> =
        text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('[')).map(|l| l.chars().filter(|c| !c.is_whitespace()).collect()).collect();
    let mut session = read_json(&dir.join("session.json")).filter(Value::is_object).unwrap_or_else(|| json!({ "lines": [] }));
    let mut lines: Vec<Value> = session["lines"].as_array().cloned().unwrap_or_default();
    let key = |v: &Value| v["syllables"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let mut added = 0;
    let mut ids: Vec<String> = Vec::new();
    let r4 = |x: f64| (x * 1e4).round() / 1e4;
    for (li, g) in groups.iter().enumerate() {
        let syl: Vec<&str> = g.iter().map(|n| n.lyric.as_str()).collect();
        let mut words: String = g.iter().map(|n| n.text.as_str()).collect();
        if words.is_empty() && hanzi.get(li).is_some_and(|h| h.len() == g.len()) {
            words = hanzi[li].iter().collect();
        }
        // 升级层（照旋律唱）用：每个字在这一句里第几秒开始、多长、唱哪些音；时间从这一句第一个字算起
        let melody: Vec<Value> = g
            .iter()
            .map(|n| json!({ "t": r4(n.start - g[0].start), "len": r4(n.length), "pitches": n.pitches.iter().map(|(t, p)| json!([r4(*t), p.round() as i64])).collect::<Vec<_>>() }))
            .collect();
        let tempo = project.tempo_map().bpm_at(0.0);
        if let Some(old) = lines.iter_mut().find(|l| key(l) == syl.join(" ")) {
            // 以前排的句子没有旋律、没有字：补上
            if old["melody"].is_null() {
                old["melody"] = json!(melody);
                old["tempo"] = json!(tempo);
            }
            if old["text"].as_str().is_none_or(str::is_empty) && !words.is_empty() {
                old["text"] = json!(words);
            }
            let name = old["id"].as_str().unwrap_or("").to_string();
            if !ids.contains(&name) {
                ids.push(name);
            }
            continue;
        }
        let mut n = lines.iter().filter(|l| l["id"].as_str().is_some_and(|i| i.starts_with(&format!("{id}-")))).count() + 1;
        while lines.iter().any(|l| l["id"].as_str() == Some(&format!("{id}-{n:03}"))) {
            n += 1;
        }
        lines.push(json!({ "id": format!("{id}-{n:03}"), "syllables": syl, "text": words, "tempo": tempo, "melody": melody }));
        ids.push(format!("{id}-{n:03}"));
        added += 1;
    }
    let mut all: Vec<i64> = notes.iter().flat_map(|n| n.pitches.iter().map(|p| p.1.round() as i64)).collect();
    all.sort_unstable();
    let (lo, hi) = (all[all.len() / 20], all[all.len() - 1 - all.len() / 20]);
    let mut suggested: Vec<i64> = [1.0 / 6.0, 0.5, 5.0 / 6.0].iter().map(|f| (lo as f64 + (hi - lo) as f64 * f).round() as i64).collect();
    suggested.dedup();
    let have: Vec<i64> = session["pitches"].as_array().map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
    let pitches: Vec<i64> = match pitches {
        Some(p) => p.to_vec(),
        None if !have.is_empty() => have,
        None => suggested.clone(),
    };
    let bpm = bpm.or(session["bpm"].as_f64()).unwrap_or(76.0);
    let count = |l: &Value| l["syllables"].as_array().map_or(0, Vec::len);
    let out = Prepared {
        lines: lines.len(),
        syllables: lines.iter().map(count).sum(),
        added,
        pitches: pitches.clone(),
        suggested,
        bpm,
        range: (all[0], all[all.len() - 1]),
        minutes: lines.iter().map(|l| count(l) as f64 + 6.0).sum::<f64>() / bpm,
        ids,
    };
    session["lines"] = json!(lines);
    session["pitches"] = json!(pitches);
    session["bpm"] = json!(bpm);
    std::fs::create_dir_all(dir.join("takes")).map_err(|e| format!("{}: {e}", dir.display()))?;
    write_json(&dir.join("session.json"), &session)?;
    Ok(out)
}

/// 对齐一条刚录的（页面上录完马上看）：结果写进 `align.json`，返回那一项。
pub fn align_new(dir: &Path, key: &str) -> Result<Value, String> {
    let takes = read_json(&dir.join("takes.json")).unwrap_or(Value::Null);
    let take = takes.get(key).ok_or_else(|| format!("no take {key}"))?;
    let session = read_json(&dir.join("session.json")).unwrap_or(Value::Null);
    let line = session["lines"].as_array().into_iter().flatten().find(|l| l["id"] == take["line"]);
    let done = align_one(dir, key, take, line)?;
    std::fs::create_dir_all(dir.join("feats")).map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity(done.f0.len() * 8);
    done.f0.iter().chain(&done.conf).for_each(|v| bytes.extend_from_slice(&(*v as f32).to_le_bytes()));
    std::fs::write(dir.join("feats").join(format!("{}.f0", flat(key))), bytes).map_err(|e| e.to_string())?;
    let mut entry = done.entry;
    entry["first"] = take["first"].clone();
    entry["exclude"] = json!(take["exclude"].as_bool().unwrap_or(false));
    let mut all = read_json(&dir.join("align.json"))
        .filter(|v| v["takes"].is_object())
        .unwrap_or_else(|| json!({ "format": "muser-singer-align", "version": 1, "sample_rate": SR, "hop": HOP, "takes": {} }));
    all["takes"][key] = entry.clone();
    write_json(&dir.join("align.json"), &all)?;
    Ok(entry)
}

// —— 整个歌手 ——

/// `takes.json` 里的名字（`57/tiwochang-003`）变成文件名用的（`57_tiwochang-003`）。
pub fn flat(key: &str) -> String {
    key.replace('/', "_")
}

/// 对齐一个歌手所有的录音之后的情况。
#[derive(Debug, Default, serde::Serialize)]
pub struct Report {
    pub takes: usize,
    /// 这一次重新量的（别的没变，用上次的）。
    pub redone: usize,
    /// 唱着的部分一共几秒。
    pub seconds: f64,
    /// 整句相对拍子平均晚几秒。
    pub late: f64,
    /// 不是在给的那个八度上念的（照念的算）。
    pub shifted: Vec<String>,
    /// 没对上、不拿去训练的。
    pub doubts: Vec<String>,
    /// 人标了不用的。
    pub excluded: Vec<String>,
    /// 字的位置是人拖的。
    pub edited: Vec<String>,
    /// 清声母但声音没断、靠找爆破定位的字。
    pub snapped: usize,
    /// 找不到变化、按拍子定位的字。
    pub on_grid: usize,
    /// 整句都按拍子的（候选不够：念漏了字，或者太轻）。
    pub fallback: Vec<String>,
    /// 读不了的录音。
    pub failed: Vec<String>,
    pub lead: BTreeMap<String, f64>,
    pub highpass: f64,
}

fn stamp(path: &Path) -> String {
    std::fs::metadata(path).ok().map_or(String::new(), |m| format!("{}:{:?}", m.len(), m.modified().ok()))
}

/// 一句对齐完要存的东西。
struct Done {
    entry: Value,
    f0: Vec<f64>,
    conf: Vec<f64>,
}

/// 对齐一条录音（`take` 是 takes.json 里的那一项，`line` 是 session.json 里的那一句）。
fn align_one(dir: &Path, key: &str, take: &Value, line: Option<&Value>) -> Result<Done, String> {
    let file = take["file"].as_str().ok_or("no file")?;
    let path = dir.join("takes").join(file);
    let y = load_take(&path)?;
    let words = |v: &Value| -> Option<Vec<String>> { Some(v.as_array()?.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()) };
    let syl = words(&take["syllables"]).or_else(|| line.and_then(|l| words(&l["syllables"]))).ok_or("its line is not in session.json")?;
    let sung = take["sung"].as_bool().unwrap_or(false);
    let first = take["first"].as_f64().unwrap_or(0.0);
    let melody = line.and_then(|l| l["melody"].as_array());
    let shift = take["shift"].as_i64().unwrap_or(0);
    // 人在页面上拖过的位置（或者从别处转来的标注）：字的位置用它的，音高照常量。
    let manual: Option<Vec<Seg>> = take["segments"]
        .as_array()
        .map(|g| g.iter().filter_map(|s| serde_json::from_value(s.clone()).ok()).collect())
        .filter(|g: &Vec<Seg>| g.len() == syl.len());
    let mut al = if sung {
        let line = line.ok_or("its line is not in session.json")?;
        let melody = melody.ok_or("its line has no melody (run `muser singer prep` again)")?;
        let notes: Vec<i64> =
            melody.iter().flat_map(|m| m["pitches"].as_array().into_iter().flatten()).filter_map(|p| p[1].as_i64()).map(|p| p + shift).collect();
        let span = (notes.iter().copied().min().unwrap_or(48), notes.iter().copied().max().unwrap_or(72));
        let grid: Vec<f64> = melody.iter().map(|m| m["t"].as_f64().unwrap_or(0.0)).collect();
        align_take(&y, &syl, first, 60.0 / line["tempo"].as_f64().unwrap_or(90.0), None, Some(&grid), Some(span))
    } else {
        align_take(&y, &syl, first, take["beat"].as_f64().unwrap_or(0.75), take["pitch"].as_i64(), None, None)
    };
    let edited = manual.is_some();
    if let Some(mut segs) = manual {
        for (s, word) in segs.iter_mut().zip(&syl) {
            (s.ini, s.fin) = split(word);
            s.syl = word.clone();
            s.how = "M".into();
        }
        al.segs = segs;
    }
    // 标得对不对（照旋律唱的）：每个字里量到的音高和谱上差得远的有三个以上，多半是字和声音没对上
    // （唱的节奏和谱不一样）——这一句不拿去训练。
    let mut far = 0usize;
    if let (true, Some(melody)) = (sung, melody) {
        for (s, m) in al.segs.iter().zip(melody) {
            let (a, b) = ((((s.vowel + 0.05) * FS) as usize).min(al.f0.len()), ((s.end * FS) as usize).min(al.f0.len()));
            let x: Vec<f64> = al.f0[a.min(b)..b].iter().copied().filter(|v| *v > 0.0).collect();
            let want = midi_hz((m["pitches"][0][1].as_i64().unwrap_or(60) + shift + al.pitch.unwrap_or(0)) as f64);
            if x.len() < 4 || (1200.0 * (median(&x) / want).log2()).abs() > 150.0 {
                far += 1;
            }
        }
    }
    let doubt = far >= 3;
    let entry = json!({
        "file": file, "line": take["line"], "sung": sung, "doubt": doubt, "far": far, "off": al.off, "pitch": al.pitch, "edited": edited, "manual": take["segments"],
        "given": take["pitch"], "shift": take["shift"], "frames": al.f0.len(), "stamp": stamp(&path), "segs": al.segs, "key": key,
    });
    Ok(Done { entry, f0: al.f0, conf: al.conf })
}

/// 一条录音的音高和把握（`feats/<句>.f0`：先是每帧的 f0，再是每帧的把握，都是小端 f32）。
pub fn read_f0(dir: &Path, key: &str) -> Option<(Vec<f64>, Vec<f64>)> {
    let bytes = std::fs::read(dir.join("feats").join(format!("{}.f0", flat(key)))).ok()?;
    let all: Vec<f64> = bytes.as_chunks::<4>().0.iter().map(|b| f64::from(f32::from_le_bytes(*b))).collect();
    let n = all.len() / 2;
    Some((all[..n].to_vec(), all[n..].to_vec()))
}

/// 对齐一个歌手所有的录音（没变的用上次的结果；`force` 全部重来），写 `align.json`、`feats/*.f0`、`stats.json`。
/// `progress(做完几条, 一共几条)`。
pub fn align_singer(dir: &Path, force: bool, progress: &(dyn Fn(usize, usize) + Sync)) -> Result<Report, String> {
    let takes = read_json(&dir.join("takes.json"))
        .and_then(|v| v.as_object().cloned())
        .ok_or_else(|| format!("{}: nothing recorded yet (no takes.json)", dir.display()))?;
    let session = read_json(&dir.join("session.json")).unwrap_or(Value::Null);
    let lines: BTreeMap<String, &Value> = session["lines"].as_array().into_iter().flatten().filter_map(|l| Some((l["id"].as_str()?.to_string(), l))).collect();
    let old = read_json(&dir.join("align.json")).unwrap_or(Value::Null);
    std::fs::create_dir_all(dir.join("feats")).map_err(|e| e.to_string())?;
    // 哪些要重新量：录音变了、拍点变了，或者上次没有。
    let fresh = |key: &str, take: &Value| -> bool {
        let o = &old["takes"][key];
        !force
            && o["stamp"].as_str().is_some_and(|s| s == stamp(&dir.join("takes").join(take["file"].as_str().unwrap_or(""))))
            && o["first"] == take["first"]
            && o["manual"] == take["segments"]
            && dir.join("feats").join(format!("{}.f0", flat(key))).exists()
    };
    let todo: Vec<(&String, &Value)> = takes.iter().filter(|(k, t)| !fresh(k, t)).collect();
    let results: std::sync::Mutex<BTreeMap<String, Result<Done, String>>> = Default::default();
    let (next, done) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(todo.len().max(1));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((key, take)) = todo.get(i) else { break };
                let r = align_one(dir, key, take, take["line"].as_str().and_then(|l| lines.get(l).copied()));
                results.lock().unwrap().insert((*key).clone(), r);
                progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1, todo.len());
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    let mut report = Report { takes: takes.len(), redone: todo.len(), ..Report::default() };
    let mut out = serde_json::Map::new();
    let (mut leads, mut offs, mut lows): (BTreeMap<String, Vec<f64>>, Vec<f64>, Vec<f64>) = Default::default();
    let (mut rates, mut depths, mut scoops) = (Vec::new(), Vec::new(), Vec::new());
    for (key, take) in &takes {
        let mut entry = match results.remove(key) {
            Some(Ok(d)) => {
                let mut bytes = Vec::with_capacity(d.f0.len() * 8);
                d.f0.iter().chain(&d.conf).for_each(|v| bytes.extend_from_slice(&(*v as f32).to_le_bytes()));
                std::fs::write(dir.join("feats").join(format!("{}.f0", flat(key))), bytes).map_err(|e| e.to_string())?;
                d.entry
            }
            Some(Err(e)) => {
                report.failed.push(format!("{key}: {e}"));
                continue;
            }
            None => old["takes"][key].clone(),
        };
        entry["first"] = take["first"].clone();
        entry["exclude"] = json!(take["exclude"].as_bool().unwrap_or(false));
        let segs: Vec<Seg> = serde_json::from_value(entry["segs"].clone()).unwrap_or_default();
        let name = |extra: String| format!("{key}{extra}");
        let sung = entry["sung"].as_bool().unwrap_or(false);
        if entry["exclude"].as_bool() == Some(true) {
            report.excluded.push(key.clone());
        }
        if entry["edited"].as_bool() == Some(true) {
            report.edited.push(key.clone());
        }
        if entry["doubt"].as_bool() == Some(true) {
            report.doubts.push(name(format!(" ({} syllables off the written pitch)", entry["far"])));
        }
        match (sung, entry["pitch"].as_i64(), entry["given"].as_i64()) {
            (true, Some(sh), _) if sh != 0 => report.shifted.push(name(format!(" (sung {:+} octave)", sh / 12))),
            (false, Some(real), Some(given)) if real != given => {
                report.shifted.push(name(format!(
                    " (asked {}, chanted {})",
                    crate::voice_record::note_name(given as f64),
                    crate::voice_record::note_name(real as f64)
                )));
            }
            _ => {}
        }
        report.snapped += segs.iter().filter(|s| s.how == "B").count();
        report.on_grid += segs.iter().filter(|s| s.how == "G").count();
        if segs.iter().any(|s| s.how == "F") {
            report.fallback.push(key.clone());
        }
        for s in &segs {
            leads.entry(s.ini.clone()).or_default().push(s.vowel - s.start);
        }
        report.seconds += segs.iter().map(|s| s.end - s.start).sum::<f64>();
        offs.push(entry["off"].as_f64().unwrap_or(0.0));
        if let Some((f0, _)) = read_f0(dir, key) {
            lows.extend(f0.iter().copied().filter(|v| *v > 0.0));
            // 照旋律唱的录音里量这个人自己的唱法：长音揉多快、多深，字头比后面低多少。
            if sung && entry["doubt"].as_bool() != Some(true) {
                for s in &segs {
                    let (a, b) = (((s.vowel * FS) as usize).min(f0.len()), ((s.end * FS) as usize).min(f0.len()));
                    style_of(&f0[a.min(b)..b], &mut rates, &mut depths, &mut scoops);
                }
            }
        }
        out.insert(key.clone(), entry);
    }
    report.late = offs.iter().sum::<f64>() / offs.len().max(1) as f64;
    report.lead = leads.iter().map(|(k, v)| (k.clone(), median(v))).collect();
    report.highpass = if lows.is_empty() { 70.0 } else { (0.7 * percentile(&lows, 2.0)).max(70.0) };
    let style = (rates.len() >= 5).then(|| {
        let r = |v: f64, d: f64| (v * d).round() / d;
        json!({ "vibrato_hz": r(median(&rates), 100.0), "vibrato_cents": r(median(&depths), 10.0), "onset_cents": r(median(&scoops), 10.0), "long_notes": rates.len() })
    });
    write_json(&dir.join("align.json"), &json!({ "format": "muser-singer-align", "version": 1, "sample_rate": SR, "hop": HOP, "takes": out }))?;
    write_json(&dir.join("stats.json"), &json!({ "style": style, "hp": report.highpass, "lead": report.lead, "seconds": report.seconds, "takes": out.len() }))?;
    Ok(report)
}

/// 一个字里的音高 → 唱法的几个数（字头比后面低多少音分；0.9 秒以上的长音：揉音多快、多深）。
fn style_of(x: &[f64], rates: &mut Vec<f64>, depths: &mut Vec<f64>, scoops: &mut Vec<f64>) {
    let known: Vec<usize> = (0..x.len()).filter(|&i| x[i] > 0.0).collect();
    if x.len() < 30 || (known.len() as f64) < 0.9 * x.len() as f64 {
        return;
    }
    // 没认出音高的帧从两边接过来
    let mut y = x.to_vec();
    for i in 0..x.len() {
        if x[i] <= 0.0 {
            let (before, after) = (known.iter().rev().find(|&&k| k < i), known.iter().find(|&&k| k > i));
            y[i] = match (before, after) {
                (Some(&a), Some(&b)) => x[a] + (x[b] - x[a]) * (i - a) as f64 / (b - a) as f64,
                (Some(&a), None) | (None, Some(&a)) => x[a],
                _ => 0.0,
            };
        }
    }
    let mid = median(&y[y.len() / 2..]);
    let cents: Vec<f64> = y.iter().map(|v| 1200.0 * (v / mid).log2()).collect();
    scoops.push(cents[..3].iter().sum::<f64>() / 3.0);
    if cents.len() < 180 {
        return;
    }
    // 去掉慢的起伏，看 3–9 Hz 里最强的那个
    let seg = &cents[70..cents.len() - 20];
    let slow = conv_same(seg, &[1.0 / 41.0; 41]);
    let seg: Vec<f64> = (20..seg.len() - 20).map(|i| seg[i] - slow[i]).collect();
    let w = hanning(seg.len());
    let mut best = (0.0, 0.0);
    for k in 0..1025usize {
        let fr = k as f64 * FS / 2048.0;
        if fr <= 3.0 || fr >= 9.0 {
            continue;
        }
        let (mut re, mut im) = (0.0, 0.0);
        for (i, v) in seg.iter().enumerate().take(2048) {
            let ph = 2.0 * PI * k as f64 * i as f64 / 2048.0;
            re += v * w[i] * ph.cos();
            im -= v * w[i] * ph.sin();
        }
        if re.hypot(im) > best.0 {
            best = (re.hypot(im), fr);
        }
    }
    let mean = seg.iter().sum::<f64>() / seg.len() as f64;
    rates.push(best.1);
    depths.push(std::f64::consts::SQRT_2 * (seg.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / seg.len() as f64).sqrt());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_pinyin() {
        assert_eq!(split("zhuang"), ("zh".into(), "uang".into()));
        assert_eq!(split("an"), (String::new(), "an".into()));
        assert_eq!(split("nv"), ("n".into(), "ü".into()));
        assert_eq!(split("yi"), ("y".into(), "i".into()));
        assert_eq!(split("s"), (String::new(), "s".into()));
    }

    #[test]
    fn small_tools() {
        assert!((percentile(&[1.0, 2.0, 3.0, 4.0], 50.0) - 2.5).abs() < 1e-12 && (percentile(&[4.0, 1.0], 95.0) - 3.85).abs() < 1e-12);
        assert_eq!(runs(&[false, true, true, false, true]), vec![(1, 3), (4, 5)]);
        // 高通：直流和 20 Hz 滤掉，1 kHz 留着
        let n = 16000;
        let x: Vec<f64> = (0..n).map(|i| 0.5 + (2.0 * PI * 1000.0 * i as f64 / SR).sin()).collect();
        let y = filtfilt(&x, &butter4_highpass(70.0));
        let rms = |s: &[f64]| (s.iter().map(|v| v * v).sum::<f64>() / s.len() as f64).sqrt();
        assert!((rms(&y[2000..14000]) - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.01 && (y.iter().sum::<f64>() / n as f64).abs() < 0.01);
    }

    /// 合成的"念"：三个字，一拍一个，中间断开；拍点、音高都认得出来。
    #[test]
    fn aligns_a_synthetic_chant() {
        let (beat, first, hz) = (0.6, 1.0, 196.0);
        let n = (4.0 * SR) as usize;
        let mut y = vec![0.0; n];
        let mut seed = 1u32;
        for v in y.iter_mut() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *v = ((seed >> 8) as f64 / (1u32 << 24) as f64 - 0.5) * 2e-4;
        }
        for k in 0..3 {
            let (a, b) = (((first + 0.1 + k as f64 * beat) * SR) as usize, ((first + 0.1 + k as f64 * beat + 0.4) * SR) as usize);
            for (i, v) in y.iter_mut().enumerate().take(b).skip(a) {
                let t = i as f64 / SR;
                let fade = (((i - a).min(b - i)) as f64 / 300.0).min(1.0);
                *v += fade * (1..8).map(|h| 0.2 / h as f64 * (2.0 * PI * hz * h as f64 * t).sin()).sum::<f64>();
            }
        }
        let (f0, conf) = f0_track(&y, 100.0, 400.0);
        let mid = ((first + 0.3) * FS) as usize;
        assert!((f0[mid] - hz).abs() < 1.0 && conf[mid] > 0.9 && f0[10] == 0.0);
        let syl: Vec<String> = ["ta", "da", "ka"].iter().map(|s| s.to_string()).collect();
        let al = align_take(&y, &syl, first, beat, Some(55), None, None);
        assert_eq!(al.pitch, Some(55));
        for (k, s) in al.segs.iter().enumerate() {
            let want = first + 0.1 + k as f64 * beat;
            assert!((s.vowel - want).abs() < 0.03, "syllable {k}: vowel at {} (expected {want})", s.vowel);
            assert!(s.start <= s.vowel && s.end > s.vowel + 0.3 && s.end < want + 0.5);
        }
        assert!((al.off - 0.1).abs() < 0.03);
        let q = take_quality(&y);
        assert!(q.snr > 40.0 && q.peak < 0.5);
    }

    /// 排句子：照歌词的分行；同一句不重复加；再排一遍不多出来；写进去的东西对齐、页面都要用。
    #[test]
    fn puts_a_song_on_the_list() {
        let dir = std::env::temp_dir().join(format!("muser-singer-prep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let words = ["ni", "hao", "ma", "wo", "hen", "hao", "ni", "hao", "ma"];
        let notes: Vec<Value> =
            words.iter().enumerate().map(|(i, l)| json!({ "pitch": 57 + (i % 3) as i64 * 2, "start": i as f64 * 1.0, "length": 0.9, "lyric": l })).collect();
        let v = json!({ "name": "t", "tempo": 120, "lyrics": "[verse]\n你好吗\n我很好\n你好吗", "tracks": [
            { "name": "piano", "instrument": "yinse.keys.piano", "clips": [{ "start": 0, "length": 9, "notes": [{ "pitch": 60, "start": 0, "length": 1 }] }] },
            { "name": "v", "instrument": "yinse.voice.tenor", "clips": [{ "start": 0, "length": 9, "notes": notes }] }] });
        let p: muser_core::Project = serde_json::from_value(v).unwrap();
        assert_eq!(sung_track(&p, None), Some(1));
        let r = prepare(&dir, &p, "song", None, None, None, 14).unwrap();
        assert_eq!((r.lines, r.syllables, r.added, r.range), (2, 6, 2, (57, 61)));
        assert_eq!((r.pitches.clone(), r.bpm), (vec![58, 59, 60], 76.0));
        assert_eq!(r.ids, vec!["song-001", "song-002"]);
        let s = read_json(&dir.join("session.json")).unwrap();
        assert_eq!(s["lines"][0]["id"], "song-001");
        assert_eq!(s["lines"][1]["text"], "我很好");
        assert_eq!(s["lines"][1]["melody"][1], json!({ "t": 0.5, "len": 0.45, "pitches": [[0.0, 59]] }));
        // 再排一遍：什么都不多；给了音高就换
        let again = prepare(&dir, &p, "song", Some("v"), Some(&[50, 55]), Some(80.0), 14).unwrap();
        assert_eq!((again.lines, again.added, again.pitches, again.bpm), (2, 0, vec![50, 55], 80.0));
        assert!(prepare(&dir, &p, "song", Some("piano"), None, None, 14).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
