//! 波表音色的体检（`muser yinse check`）：agent 听不见，这是它的耳朵。
//!
//! 按住一个音若干拍，量：多响、多亮、亮度随时间怎么动（不动、慢慢变、按拍子来回、一下掉下去）、起音和收尾、左右多宽、
//! 音高（对不对、音头有没有掉、有没有揉）、有多少能量不在泛音上（噪声、失谐、混叠）；再把每个宏从 0 拧到 1、力度从轻到重、
//! 音区从低到高各量一遍，说出它们各改了什么。最后是几句人话。
//!
//! 这些数只能排除明显的错（太暗、不动、宏没作用、削波），判断不了好不好听。

use serde::Serialize;
use serde_json::{json, Value};

use crate::audition::{analyze, Analysis};
use crate::yssinger::fft;

const SR: u32 = 48_000;

#[derive(Debug, Clone, Serialize)]
pub struct Brightness {
    /// 按住的那一段里，频谱重心的中位数（Hz）和它是基频的几倍。
    pub hz: f64,
    pub times_fundamental: f64,
    /// 最暗和最亮的时候（5% 和 95% 分位，Hz）。
    pub darkest_hz: f64,
    pub brightest_hz: f64,
    /// 来回动了几个八度（95% 分位比 5% 分位）。
    pub range_octaves: f64,
    /// 从头到尾净变了几个八度（负的 = 越来越暗）。
    pub trend_octaves: f64,
    /// 来回动的周期（秒、拍）；看不出规则的周期就没有。
    pub period_seconds: Option<f64>,
    pub period_beats: Option<f64>,
    /// 音头（头 40 毫秒）的重心（Hz）：拨弦那样的音，开头亮、马上暗下去。
    pub start_hz: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Pitch {
    pub written: u8,
    /// 稳定下来以后量到的音高（MIDI 音，带小数）和它比写的差几个半音。
    pub heard: Option<f64>,
    pub off_semitones: Option<f64>,
    /// 音头（头 40 毫秒）比稳定以后高几个半音。
    pub start_semitones: Option<f64>,
    /// 揉音：上下各多少音分、一秒几次（小于 5 音分算没有）。
    pub vibrato_cents: f64,
    pub vibrato_hz: Option<f64>,
}

/// 一样东西从这头到那头，声音变了多少。
#[derive(Debug, Clone, Serialize)]
pub struct Change {
    pub name: String,
    /// 响了几 dB、亮了几个八度、亮度多动了几个八度、音高高了几个半音。
    pub louder_db: f64,
    pub brighter_octaves: f64,
    pub more_movement_octaves: f64,
    pub higher_semitones: f64,
    /// 音色（频谱的形状）差了多少 dB：亮度没怎么变、但听着是另一种颜色的时候，看这个数。
    pub colour_db: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Register {
    pub pitch: u8,
    pub lufs: f64,
    pub brightness_hz: f64,
    pub times_fundamental: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub instrument: String,
    pub pitch: u8,
    pub tempo: f64,
    pub held_beats: f64,
    #[serde(flatten)]
    pub basic: Analysis,
    pub brightness: Brightness,
    /// 左右不一样的部分占多少（侧 / 中的能量，%）。
    pub stereo_pct: f64,
    /// 按着不放，声音自己没了用几秒（拨弦、敲击那样的音；一直响着的没有）。
    pub dies_seconds: Option<f64>,
    pub tuning: Pitch,
    /// 不在泛音上的能量（dB，相对全部；越小越"纯"）。
    pub away_from_harmonics_db: f64,
    /// 力度 0.3 比 0.8。
    pub soft: Change,
    pub registers: Vec<Register>,
    /// 每个宏从 0 拧到 1。
    pub macros: Vec<Change>,
    /// 几句人话：先是它是什么样，再是要留意的（以 `!` 开头）。
    pub says: Vec<String>,
}

/// 一次试弹量到的东西。
struct Take {
    basic: Analysis,
    /// 按着不放，声音自己掉到比最响时低 30 dB 用了几秒（一直响着就没有）。
    dies_s: Option<f64>,
    brightness: Brightness,
    stereo_pct: f64,
    tuning: Pitch,
    away_db: f64,
    /// 按住的那一段平均的频谱：24 个频带（每带三分之一个八度上下，从 40 Hz 起）的 dB。
    bands: Vec<f64>,
}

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

fn hz(key: f64) -> f64 {
    440.0 * 2f64.powf((key - 69.0) / 12.0)
}

/// 按住一个音 `beats` 拍，渲染出来量。
fn take(spec: &str, params: &muser_core::InstrumentParams, key: u8, velocity: f64, tempo: f64, beats: f64) -> Result<Take, String> {
    let project: muser_core::Project = serde_json::from_value(json!({
        "name": "check", "tempo": tempo,
        "tracks": [{ "name": "a", "instrument": spec, "instrument_params": params,
                     "clips": [{ "start": 0, "length": beats + 1.0, "notes": [{ "pitch": key, "start": 0, "length": beats, "velocity": velocity }] }] }]
    }))
    .map_err(|e| e.to_string())?;
    let audio = crate::render(&project, crate::RenderSettings { sample_rate: SR, tail_seconds: 1.5, ..Default::default() }).map_err(|e| format!("{e}"))?;
    let sr = f64::from(SR);
    let n = audio.num_frames();
    let off = ((beats * 60.0 / tempo * sr) as usize).min(n);
    let basic = analyze(&audio, sr, (0, off));
    let (l, r) = (audio.channel(0), audio.channel(1));
    let mono: Vec<f64> = (0..n).map(|i| 0.5 * f64::from(l[i] + r[i])).collect();
    let side: f64 = (0..off).map(|i| (0.5 * f64::from(l[i] - r[i])).powi(2)).sum();
    let mid: f64 = mono[..off].iter().map(|v| v * v).sum();
    let stereo_pct = 100.0 * side / mid.max(1e-12);

    // —— 亮度随时间：每 10.7 毫秒一帧的频谱重心（按住的那一段，够响的帧）——
    const N: usize = 2048;
    const HOP: usize = 512;
    let win: Vec<f64> = (0..N).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N as f64).cos()).collect();
    let (mut re, mut im) = (vec![0.0; N], vec![0.0; N]);
    let mut cents: Vec<(f64, f64)> = Vec::new(); // (重心, 均方根)
    let mut bands = [0.0f64; 24];
    let start = 0usize;
    let mut at = start;
    while at + N <= off {
        for i in 0..N {
            re[i] = mono[at + i] * win[i];
            im[i] = 0.0;
        }
        let rms = (re.iter().map(|v| v * v).sum::<f64>() / N as f64).sqrt();
        fft(&mut re, &mut im, false);
        let (mut num, mut den) = (0.0, 0.0);
        for k in 1..N / 2 {
            let m = re[k].hypot(im[k]);
            let f = k as f64 * sr / N as f64;
            num += m * f;
            den += m;
            let band = (3.0 * (f / 40.0).log2()).floor();
            if (0.0..24.0).contains(&band) {
                bands[band as usize] += m * m;
            }
        }
        cents.push((if den > 0.0 { num / den } else { 0.0 }, rms));
        at += HOP;
    }
    let loud = cents.iter().map(|c| c.1).fold(0.0, f64::max);
    let trace: Vec<f64> = cents.iter().filter(|c| c.1 > 0.05 * loud && c.0 > 0.0).map(|c| c.0.log2()).collect();
    let f0 = hz(f64::from(key));
    let mid_c = 2f64.powf(percentile(&trace, 50.0));
    let third = (trace.len() / 3).max(1);
    let head_frames = 2.min(trace.len());
    let start_c = 2f64.powf(trace[..head_frames].iter().copied().fold(f64::MIN, f64::max));
    let trend = if trace.len() >= 6 { percentile(&trace[trace.len() - third..], 50.0) - percentile(&trace[..head_frames], 50.0) } else { 0.0 };
    // 按着不放自己没了：每帧的响度比最响时低 30 dB 以后再没回来
    let frame_t = HOP as f64 / sr;
    let dies_s = cents
        .iter()
        .rposition(|c| c.1 > loud * 10f64.powf(-30.0 / 20.0))
        .filter(|i| i + 8 < cents.len())
        .map(|i| ((start as f64 / sr + (i + 1) as f64 * frame_t) * 100.0).round() / 100.0);
    let range = percentile(&trace, 95.0) - percentile(&trace, 5.0);
    // 来回动的周期：去掉直线的走势，看自相关里最高的那个峰（0.04 秒到一半的长度之间），够高才算规则
    let period = (range > 0.12 && trace.len() > 40)
        .then(|| {
            let m = trace.len() as f64;
            let mean_i = (m - 1.0) / 2.0;
            let mean_y = trace.iter().sum::<f64>() / m;
            let slope = trace.iter().enumerate().map(|(i, y)| (i as f64 - mean_i) * (y - mean_y)).sum::<f64>()
                / trace.iter().enumerate().map(|(i, _)| (i as f64 - mean_i).powi(2)).sum::<f64>();
            let x: Vec<f64> = trace.iter().enumerate().map(|(i, y)| y - mean_y - slope * (i as f64 - mean_i)).collect();
            let energy: f64 = x.iter().map(|v| v * v).sum();
            let frame_s = HOP as f64 / sr;
            let (lo, hi) = (((0.04 / frame_s) as usize).max(2), trace.len() / 2);
            let ac = |lag: usize| {
                x[..x.len() - lag].iter().zip(&x[lag..]).map(|(a, b)| a * b).sum::<f64>() / energy.max(1e-12) * x.len() as f64 / (x.len() - lag) as f64
            };
            // 自相关从 1 掉下去以后的第一个够高的峰
            let mut best: Option<(usize, f64)> = None;
            let mut fallen = false;
            for lag in lo..hi {
                let v = ac(lag);
                fallen |= v < 0.2;
                if fallen && v > 0.5 && v >= ac(lag - 1) && v >= ac(lag + 1) {
                    best = Some((lag, v));
                    break;
                }
            }
            best.map(|(lag, _)| lag as f64 * frame_s)
        })
        .flatten();
    let brightness = Brightness {
        hz: mid_c.round(),
        times_fundamental: (mid_c / f0 * 10.0).round() / 10.0,
        darkest_hz: 2f64.powf(percentile(&trace, 5.0)).round(),
        brightest_hz: 2f64.powf(percentile(&trace, 95.0)).round(),
        range_octaves: (range * 100.0).round() / 100.0,
        trend_octaves: (trend * 100.0).round() / 100.0,
        period_seconds: period.map(|p| (p * 1000.0).round() / 1000.0),
        period_beats: period.map(|p| (p * tempo / 60.0 * 100.0).round() / 100.0),
        start_hz: start_c.round(),
    };

    // —— 音高：变到 32 kHz，用对齐录音的那个量法，在写的音上下一个多八度里找 ——
    let mut buf = manguebyte::prelude::AudioBuffer::<f32>::new(1, off);
    buf.channel_mut(0).iter_mut().zip(&mono).for_each(|(o, v)| *o = *v as f32);
    let low: Vec<f64> = manguebyte::dsp::resample(&buf, sr, crate::yssinger_align::SR).channel(0).iter().map(|v| f64::from(*v)).collect();
    let (f, c) = crate::yssinger_align::f0_track(&low, f0 / 2.3, f0 * 2.3);
    let frame_s = crate::yssinger_align::HOP as f64 / crate::yssinger_align::SR;
    let semis: Vec<Option<f64>> = f.iter().zip(&c).map(|(f, c)| (*f > 0.0 && *c >= 0.6).then(|| 69.0 + 12.0 * (f / 440.0).log2())).collect();
    let steady: Vec<f64> = semis.iter().skip((0.25 / frame_s) as usize).flatten().copied().collect();
    let heard = (steady.len() >= 8).then(|| percentile(&steady, 50.0));
    let head: Vec<f64> = semis.iter().take((0.04 / frame_s) as usize).flatten().copied().collect();
    // 揉音：稳定的那一段去掉半秒的慢变化，剩下的上下多少音分、一秒过几次零
    let (mut vib, mut vib_hz) = (0.0, None);
    if steady.len() as f64 * frame_s > 0.8 {
        let w = ((0.5 / frame_s) as usize).max(3);
        let resid: Vec<f64> = (0..steady.len())
            .map(|i| {
                let (a, b) = (i.saturating_sub(w / 2), (i + w / 2 + 1).min(steady.len()));
                100.0 * (steady[i] - steady[a..b].iter().sum::<f64>() / (b - a) as f64)
            })
            .collect();
        vib = ((percentile(&resid, 95.0) - percentile(&resid, 5.0)) / 2.0 * 10.0).round() / 10.0;
        if vib >= 5.0 {
            // 规则地来回才算揉音（过零的间隔差不多一样长）；音高量得乱跳的不算
            let at: Vec<usize> = resid.windows(2).enumerate().filter(|(_, w)| w[0] <= 0.0 && w[1] > 0.0).map(|(i, _)| i).collect();
            let gaps: Vec<f64> = at.windows(2).map(|w| (w[1] - w[0]) as f64).collect();
            let mean = gaps.iter().sum::<f64>() / gaps.len().max(1) as f64;
            let sd = (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / gaps.len().max(1) as f64).sqrt();
            if gaps.len() >= 3 && sd < 0.3 * mean {
                vib_hz = Some((1.0 / (mean * frame_s) * 10.0).round() / 10.0);
            } else {
                vib = 0.0;
            }
        }
    }
    let knock = heard.and_then(|h| {
        let up: Vec<f64> = (1..((0.09 * sr) as usize).min(off))
            .filter(|&i| mono[i - 1] <= 0.0 && mono[i] > 0.0)
            .map(|i| (i as f64 - mono[i] / (mono[i] - mono[i - 1])) / sr)
            .collect();
        let first: Vec<f64> = up.windows(2).take(3).map(|w| 1.0 / (w[1] - w[0])).collect();
        // 只在声音很暗（差不多是个正弦，一个周期过一次零）的时候信它
        let top = first.iter().copied().fold(0.0, f64::max);
        (brightness.times_fundamental < 2.5 && top > 0.0 && top < hz(h) * 4.0).then(|| 12.0 * (top / hz(h)).log2())
    });
    let start_semis = match (knock, heard) {
        (Some(k), _) if k.abs() >= 1.0 => Some((k * 10.0).round() / 10.0),
        (_, Some(h)) if head.len() >= 2 => Some(((percentile(&head, 50.0) - h) * 10.0).round() / 10.0),
        _ => None,
    };
    let tuning = Pitch {
        written: key,
        heard: heard.map(|h| (h * 100.0).round() / 100.0),
        off_semitones: heard.map(|h| ((h - f64::from(key)) * 100.0).round() / 100.0),
        start_semitones: start_semis,
        vibrato_cents: if vib >= 5.0 { vib } else { 0.0 },
        vibrato_hz: vib_hz,
    };

    // —— 不在泛音上的能量：按住的中间取 0.68 秒，泛音两边各留 2.5%（齐奏的失谐算在泛音里）——
    const M: usize = 32_768;
    let away_db = match heard {
        Some(h) if off > M + (0.1 * sr) as usize => {
            let a = (off - M) / 2;
            let (mut re, mut im) = (vec![0.0; M], vec![0.0; M]);
            for i in 0..M {
                re[i] = mono[a + i]
                    * (0.42 - 0.5 * (std::f64::consts::TAU * i as f64 / M as f64).cos() + 0.08 * (2.0 * std::f64::consts::TAU * i as f64 / M as f64).cos());
            }
            fft(&mut re, &mut im, false);
            let base = hz(h);
            let (mut all, mut away) = (0.0, 0.0);
            for k in 1..M / 2 {
                let fr = k as f64 * sr / M as f64;
                if fr < 20.0 {
                    continue;
                }
                let p = re[k] * re[k] + im[k] * im[k];
                all += p;
                let nearest = (fr / base).round().max(1.0) * base;
                if (fr - nearest).abs() > (0.025 * nearest).max(8.0) {
                    away += p;
                }
            }
            (10.0 * (away / all.max(1e-30)).max(1e-12).log10() * 10.0).round() / 10.0
        }
        _ => 0.0,
    };
    let top_band = bands.iter().copied().fold(1e-30, f64::max);
    let bands: Vec<f64> = bands.iter().map(|b| 10.0 * (b / top_band).max(1e-8).log10()).collect();
    Ok(Take { basic, dies_s, bands, brightness, stereo_pct: (stereo_pct * 10.0).round() / 10.0, tuning, away_db })
}

fn change(name: &str, from: &Take, to: &Take) -> Change {
    let r = |v: f64| (v * 100.0).round() / 100.0;
    Change {
        name: name.to_string(),
        louder_db: r(to.basic.lufs - from.basic.lufs),
        brighter_octaves: r((to.brightness.hz.max(1.0) / from.brightness.hz.max(1.0)).log2()),
        more_movement_octaves: r(to.brightness.range_octaves - from.brightness.range_octaves),
        higher_semitones: r(to.tuning.heard.zip(from.tuning.heard).map_or(0.0, |(a, b)| a - b)),
        // 两边都够响的那些频带（比最响的带低不到 50 dB）差多少，去掉整体的高低
        colour_db: {
            let d: Vec<f64> = from.bands.iter().zip(&to.bands).filter(|(a, b)| **a > -50.0 || **b > -50.0).map(|(a, b)| b.max(-60.0) - a.max(-60.0)).collect();
            let mean = d.iter().sum::<f64>() / d.len().max(1) as f64;
            r(d.iter().map(|v| (v - mean).abs()).sum::<f64>() / d.len().max(1) as f64)
        },
    }
}

/// 一样东西改了什么，用话说（没什么变化就是 None）。
fn in_words(c: &Change) -> Option<String> {
    let mut parts = Vec::new();
    if c.brighter_octaves.abs() >= 0.15 {
        parts.push(format!("{:.1} octaves {}", c.brighter_octaves.abs(), if c.brighter_octaves > 0.0 { "brighter" } else { "darker" }));
    }
    if c.louder_db.abs() >= 1.0 {
        parts.push(format!("{:.1} dB {}", c.louder_db.abs(), if c.louder_db > 0.0 { "louder" } else { "quieter" }));
    }
    if c.more_movement_octaves.abs() >= 0.2 {
        parts.push(format!(
            "{} movement in the brightness ({:+.1} octaves)",
            if c.more_movement_octaves > 0.0 { "more" } else { "less" },
            c.more_movement_octaves
        ));
    }
    if c.higher_semitones.abs() >= 0.3 {
        parts.push(format!("{:.1} semitones {}", c.higher_semitones.abs(), if c.higher_semitones > 0.0 { "higher" } else { "lower" }));
    }
    if parts.is_empty() && c.colour_db >= 1.5 {
        parts.push(format!("about as bright, but another colour (the shape of the spectrum differs by {:.0} dB on average)", c.colour_db));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// 体检一件波表音色。`pitch` 没给就取它音域的中间；`beats`：按住几拍。
pub fn check(spec: &str, params: &muser_core::InstrumentParams, pitch: Option<u8>, tempo: f64, beats: f64) -> Result<Report, String> {
    let rel = spec
        .trim()
        .strip_prefix("yinse:")
        .ok_or_else(|| format!("'{spec}' is not a yinse synth instrument or rack (yinse:synth/<owner>/<name>, yinse:rack/<owner>/<name>)"))?;
    // 波表音色，或者一台机架：音域、宏的名字、有没有低八度的垫音
    let mut has_fx = false;
    let ((lo, hi), macro_names, has_sub): ((u8, u8), Vec<String>, bool) = if crate::rack::is_rack(rel) {
        let rack = crate::rack::load(rel)?;
        (rack.file.range.unwrap_or((36, 84)), rack.macro_names().iter().map(|m| m.to_string()).collect(), false)
    } else if crate::yinse_synth::is_synth(rel) {
        let inst = crate::yinse_synth::load(rel)?;
        let p = &inst.layers[0].loaded.patch;
        has_fx = !inst.common.is_empty() || !inst.aux.is_empty() || inst.layers.iter().any(|l| !l.effects.is_empty());
        (
            inst.range.or(p.range).unwrap_or((36, 84)),
            inst.macro_names().iter().map(|m| m.to_string()).collect(),
            // 有没有比写的音低的声部：低八度的垫音、往下移了八度的振荡器、往下移了的一层——最强的音高在那儿不算跑调
            inst.layers.iter().any(|l| {
                let p = &l.loaded.patch;
                (p.sub.level > 0.2 && p.sub.octave < 0.0) || p.osc.iter().any(|o| o.octave < 0.0 && o.level > 0.15) || l.transpose <= -12 || p.sub.level > 0.2
            }),
        )
    } else {
        return Err(format!("'{spec}' is not a yinse synth instrument or rack (yinse:synth/<owner>/<name>, yinse:rack/<owner>/<name>)"));
    };
    let key = pitch.unwrap_or(((u16::from(lo) + u16::from(hi)) / 2) as u8);
    let main = take(spec, params, key, 0.8, tempo, beats)?;
    // 带着效果器的音色：起音、自己落不落、松手以后响多久，照不过效果器的那一遍量（不然回声和混响的尾巴算成了音色自己的）
    let dry = if has_fx {
        let mut q = params.clone();
        q.insert("@dry".into(), json!(true));
        Some(take(spec, &q, key, 0.8, tempo, beats)?)
    } else {
        None
    };
    let shape = dry.as_ref().unwrap_or(&main);
    let soft = change("velocity 0.3 (against 0.8)", &main, &take(spec, params, key, 0.3, tempo, beats)?);
    let mut registers = Vec::new();
    let mut keys = vec![lo.saturating_add(2).min(key), key, hi.saturating_sub(2).max(key)];
    keys.dedup();
    for k in keys {
        let t = if k == key { None } else { Some(take(spec, params, k, 0.8, tempo, beats.min(4.0))?) };
        let t = t.as_ref().unwrap_or(&main);
        registers.push(Register { pitch: k, lufs: t.basic.lufs, brightness_hz: t.brightness.hz, times_fundamental: t.brightness.times_fundamental });
    }
    let mut macros = Vec::new();
    for name in macro_names.iter().map(String::as_str) {
        let with = |v: f64| -> Result<Take, String> {
            let mut q = params.clone();
            q.insert(name.to_string(), json!(v));
            take(spec, &q, key, 0.8, tempo, beats)
        };
        macros.push(change(name, &with(0.0)?, &with(1.0)?));
    }

    // —— 人话 ——
    let (b, t) = (&main.brightness, &main.tuning);
    let mut says = Vec::new();
    let tone = match b.times_fundamental {
        x if x < 2.5 => "dark, round (little above the fundamental)",
        x if x < 6.0 => "warm",
        x if x < 14.0 => "bright",
        _ => "very bright, buzzy",
    };
    says.push(format!("{tone}: the centre of the spectrum is at {:.0} Hz, {:.1} times the fundamental", b.hz, b.times_fundamental));
    let plucked = shape.dies_s.is_some();
    says.push(match (b.period_beats, b.range_octaves, b.trend_octaves) {
        (_, _, tr) if plucked && b.start_hz > 1.3 * b.hz => {
            format!(
                "it starts bright ({:.0} Hz) and is dull within a moment ({:.0} Hz for most of the note, {:.1} octaves lower): a pluck",
                b.start_hz,
                b.hz,
                -tr.min(-(b.start_hz / b.hz).log2())
            )
        }
        (Some(pb), r, _) => format!(
            "the brightness swings over {r:.1} octaves ({:.0} … {:.0} Hz), once every {pb:.2} beats ({:.1} times a beat at {tempo:.0} bpm)",
            b.darkest_hz,
            b.brightest_hz,
            1.0 / pb.max(1e-6)
        ),
        (None, r, tr) if tr <= -0.7 => {
            format!("the brightness falls {:.1} octaves while the note is held (a pluck, or a filter closing); it moves over {r:.1} octaves in all", -tr)
        }
        (None, r, tr) if tr >= 0.7 => {
            format!("the brightness rises {tr:.1} octaves while the note is held (a swell, or a filter opening); it moves over {r:.1} octaves in all")
        }
        (None, r, _) if r >= 0.35 => format!("the brightness moves over {r:.1} octaves without a steady period (slow or irregular motion)"),
        _ => "the brightness holds still while the note is held".to_string(),
    });
    let a = &shape.basic;
    says.push(format!(
        "{}; {}{}",
        match a.attack_ms {
            x if x < 15.0 => "starts at once",
            x if x < 80.0 => "starts quickly",
            x if x < 400.0 => "starts softly",
            _ => "swells in slowly",
        },
        if let Some(d) = shape.dies_s {
            format!("dies away by itself in {d:.1} s while the key is held (a plucked or struck kind of note)")
        } else if a.release_truncated {
            "rings on after the key is released (longer than 1.5 s)".to_string()
        } else if a.release_s < 0.08 {
            "stops when the key is released".into()
        } else {
            format!("rings {:.2} s after the key is released", a.release_s)
        },
        if dry.is_some() { " (the notes themselves, without the instrument's effects; with them the tail is longer)" } else { "" }
    ));
    says.push(match main.stereo_pct {
        x if x < 1.0 => "mono, in the middle".to_string(),
        x if x < 15.0 => format!("a little width (side {x:.0}% of the middle)"),
        x => format!("wide (side {x:.0}% of the middle)"),
    });
    match (t.off_semitones, t.start_semitones) {
        (Some(off), start) => {
            if (off + 12.0).abs() < 0.6 && has_sub {
                says.push("the strongest pitch is an octave below the written note: a lower voice of the instrument carries it (its sub, an oscillator or a layer set an octave down)".into());
            } else if off.abs() >= 0.3 {
                says.push(format!("! the pitch heard is {off:+.1} semitones away from the written note"));
            } else {
                says.push("in tune with the written note".into());
            }
            if let Some(s) = start.filter(|s| s.abs() >= 1.0) {
                says.push(format!(
                    "the note starts at least {:.0} semitones {} and settles within a few hundredths of a second (a knock)",
                    s.abs(),
                    if s > 0.0 { "high" } else { "low" }
                ));
            }
        }
        (None, _) => says.push("! no clear pitch could be measured (noise, or a very inharmonic sound)".into()),
    }
    if t.vibrato_cents > 0.0 {
        says.push(format!("vibrato: {:.0} cents up and down, {} times a second", t.vibrato_cents, t.vibrato_hz.map_or("?".into(), |h| format!("{h:.1}"))));
    }
    says.push(match main.away_db {
        0.0 => "(the part of the sound away from the harmonics could not be measured)".to_string(),
        x if x > -18.0 => format!(
            "a large part of the sound is not on the harmonics ({x:.0} dB): noise, detuning beyond a quarter tone, strong frequency modulation or a hard warp"
        ),
        x if x > -35.0 => {
            format!("some energy beside the harmonics ({x:.0} dB){}", if b.range_octaves > 1.0 { ": a moving filter or table puts it there too" } else { "" })
        }
        x => format!("clean: almost everything is on the harmonics ({x:.0} dB beside them)"),
    });
    says.push(match in_words(&soft) {
        Some(w) => format!("played softly (velocity 0.3) it is {w}"),
        None => "! velocity changes almost nothing".to_string(),
    });
    if registers.len() >= 2 {
        let (low, high) = (&registers[0], &registers[registers.len() - 1]);
        says.push(format!(
            "from {} to {}: {:+.1} dB, the spectrum's centre goes from {:.1} to {:.1} times the fundamental",
            crate::sounds::note_name(low.pitch),
            crate::sounds::note_name(high.pitch),
            high.lufs - low.lufs,
            low.times_fundamental,
            high.times_fundamental
        ));
    }
    for m in &macros {
        says.push(match in_words(m) {
            Some(w) => format!("macro `{}` from 0 to 1: {w}", m.name),
            None => format!(
                "! macro `{}` from 0 to 1 changes nothing that was measured (it may act only with a modulation that is off, or on something not measured here)",
                m.name
            ),
        });
    }
    if a.peak_db > -0.3 {
        says.push(format!("! it peaks at {:.1} dBFS on one note: lower level_db", a.peak_db));
    }
    if a.lufs > -12.0 || a.lufs < -30.0 {
        says.push(format!(
            "! one note measures {:.1} LUFS (the library's instruments sit near -19): adjust level_db by about {:+.0} dB",
            a.lufs,
            -19.0 - a.lufs
        ));
    }
    Ok(Report {
        instrument: spec.trim().to_string(),
        pitch: key,
        tempo,
        held_beats: beats,
        basic: main.basic.clone(),
        brightness: main.brightness.clone(),
        stereo_pct: main.stereo_pct,
        dies_seconds: shape.dies_s,
        tuning: main.tuning.clone(),
        away_from_harmonics_db: main.away_db,
        soft,
        registers,
        macros,
        says,
    })
}

/// 报告里给人看的几行。
pub fn text(r: &Report) -> String {
    let mut out = format!(
        "{} · {} held {} beats at {} bpm, velocity 0.8\n  {:.1} LUFS, peak {:.1} dBFS · low {:.0}% / mid {:.0}% / high {:.0}% (below 250 Hz / to 4 kHz / above)\n",
        r.instrument,
        crate::sounds::note_name(r.pitch),
        r.held_beats,
        r.tempo,
        r.basic.lufs,
        r.basic.peak_db,
        r.basic.low_pct,
        r.basic.mid_pct,
        r.basic.high_pct
    );
    for s in &r.says {
        out.push_str(&match s.strip_prefix("! ") {
            Some(rest) => format!("  ! {rest}\n"),
            None => format!("  - {s}\n"),
        });
    }
    out
}

/// 给 `--json`。
pub fn to_json(r: &Report) -> Value {
    serde_json::to_value(r).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_for_changes() {
        let c = |l: f64, b: f64, m: f64, s: f64| Change {
            name: "x".into(),
            louder_db: l,
            brighter_octaves: b,
            more_movement_octaves: m,
            higher_semitones: s,
            colour_db: 0.0,
        };
        assert_eq!(in_words(&c(0.2, 0.05, 0.0, 0.0)), None);
        assert_eq!(in_words(&c(2.0, 1.5, 0.0, 0.0)).unwrap(), "1.5 octaves brighter, 2.0 dB louder");
        assert_eq!(
            in_words(&c(-3.0, -0.4, 0.5, -12.0)).unwrap(),
            "0.4 octaves darker, 3.0 dB quieter, more movement in the brightness (+0.5 octaves), 12.0 semitones lower"
        );
        assert!((percentile(&[1.0, 2.0, 3.0, 4.0, 5.0], 50.0) - 3.0).abs() < 1e-12 && (hz(69.0) - 440.0).abs() < 1e-9);
    }
}
