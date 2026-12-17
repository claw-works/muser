//! 做波表：把一份文字的描述变成一帧一帧的波形（[`frames`]），存成 wav（[`write`]）。
//! 音色文件的 `tables` 里可以直接写这种描述；`muser yinse wavetable make` 把它存成库里的一张波表。
//!
//! 一张表的描述：
//! - `"saw"`、`{ "harmonics": […] }`、`{ "points": [[x, y], …] }`、`{ "samples": […] }`：一帧（见 [`frame`]）。
//! - `{ "frames": [帧, …], "spread": N }`：几帧；`spread` 把它们之间匀着补到 N 帧。
//! - `{ "wave": "式子", "frames": N }`：波形的式子。`x` 是一圈里的位置（0…1），`t` 是第几帧（0…1）。
//! - `{ "partials": "式子", "count": K, "frames": N }`：泛音表的式子。`k` 是第几个泛音（1…K），`t` 是第几帧；值是那个泛音的幅度。
//!   这样写出来的表不会混叠，也最好说清楚（"前八个泛音，越往后越亮"）。
//! - `{ "wav": "文件", "frame": 2048 }`、`"yinse:wavetable/…"`：现成的一张。
//! - `{ "combine": "and", "a": 表, "b": 表 }`：两张表按泛音合成一张（见 [`COMBINES`]）。
//!
//! 式子里能用：`+ - * / ^`、括号、`pi`、`sin cos tan tanh abs sqrt exp ln floor fract sign min max pow`，
//! 和三个现成的波形 `saw(x) tri(x) square(x)`（x 是相位，0…1 一圈）。

use std::f64::consts::{PI, TAU};
use std::path::Path;

use serde_json::Value;

use crate::yssinger::fft;

/// 一帧多少个样本。
pub const FRAME: usize = 2048;

/// 两张表怎么合：(名字, 说明)。都是一个泛音一个泛音地合。
pub const COMBINES: &[(&str, &str)] = &[
    ("and", "what both have: each harmonic takes the weaker of the two (darker, hollower)"),
    ("or", "what either has: each harmonic takes the stronger of the two (both characters, cleaner than adding)"),
    ("multiply", "the harmonics of one coloured by the other, like a vocoder"),
    ("odd_even", "odd harmonics from a, even harmonics from b"),
    ("split", "low harmonics from a, high harmonics from b; `at` is the harmonic where it changes (default 8)"),
    ("morph", "the spectrum glides from a (position 0) to b (position 1); `frames` is how many frames (default 16)"),
];

// —— 式子 ——

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    vars: &'a [(&'a str, f64)],
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: u8) -> bool {
        self.ws();
        if self.s.get(self.i) == Some(&c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expr(&mut self) -> Result<f64, String> {
        let mut v = self.term()?;
        loop {
            if self.eat(b'+') {
                v += self.term()?;
            } else if self.eat(b'-') {
                v -= self.term()?;
            } else {
                return Ok(v);
            }
        }
    }
    fn term(&mut self) -> Result<f64, String> {
        let mut v = self.unary()?;
        loop {
            if self.eat(b'*') {
                v *= self.unary()?;
            } else if self.eat(b'/') {
                v /= self.unary()?;
            } else {
                return Ok(v);
            }
        }
    }
    fn unary(&mut self) -> Result<f64, String> {
        if self.eat(b'-') {
            return Ok(-self.unary()?);
        }
        let base = self.atom()?;
        if self.eat(b'^') {
            return Ok(base.powf(self.unary()?));
        }
        Ok(base)
    }
    fn atom(&mut self) -> Result<f64, String> {
        self.ws();
        let start = self.i;
        if self.eat(b'(') {
            let v = self.expr()?;
            return if self.eat(b')') { Ok(v) } else { Err("missing )".into()) };
        }
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
            self.i += 1;
        }
        if self.i > start {
            // 科学记数法的指数（1e-3）
            if self.s.get(self.i).is_some_and(|c| *c == b'e' || *c == b'E') && self.s.get(self.i + 1).is_some_and(|c| c.is_ascii_digit() || *c == b'-') {
                self.i += 2;
                while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                    self.i += 1;
                }
            }
            let text = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("");
            return text.parse().map_err(|_| format!("'{text}' is not a number"));
        }
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
            self.i += 1;
        }
        let name = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("");
        if name.is_empty() {
            return Err(format!("unexpected '{}'", self.s.get(self.i).map_or("end".to_string(), |c| (*c as char).to_string())));
        }
        if !self.eat(b'(') {
            return match name {
                "pi" => Ok(PI),
                _ => self
                    .vars
                    .iter()
                    .find(|v| v.0 == name)
                    .map(|v| v.1)
                    .ok_or_else(|| format!("unknown name '{name}' (here: {}, pi)", self.vars.iter().map(|v| v.0).collect::<Vec<_>>().join(", "))),
            };
        }
        let mut args = Vec::new();
        if !self.eat(b')') {
            loop {
                args.push(self.expr()?);
                if self.eat(b')') {
                    break;
                }
                if !self.eat(b',') {
                    return Err(format!("{name}(: missing , or )"));
                }
            }
        }
        let one = |f: fn(f64) -> f64| if args.len() == 1 { Ok(f(args[0])) } else { Err(format!("{name}() takes one number")) };
        let two = |f: fn(f64, f64) -> f64| if args.len() == 2 { Ok(f(args[0], args[1])) } else { Err(format!("{name}() takes two numbers")) };
        match name {
            "sin" => one(f64::sin),
            "cos" => one(f64::cos),
            "tan" => one(f64::tan),
            "tanh" => one(f64::tanh),
            "abs" => one(f64::abs),
            "sqrt" => one(|v| v.max(0.0).sqrt()),
            "exp" => one(f64::exp),
            "ln" => one(|v| v.max(1e-300).ln()),
            "floor" => one(f64::floor),
            "fract" => one(|v| v - v.floor()),
            "sign" => one(|v| {
                if v > 0.0 {
                    1.0
                } else if v < 0.0 {
                    -1.0
                } else {
                    0.0
                }
            }),
            "saw" => one(|p| 2.0 * (p - p.floor()) - 1.0),
            "tri" => one(|p| 1.0 - 4.0 * ((p - p.floor()) - 0.5).abs()),
            "square" => one(|p| if p - p.floor() < 0.5 { 1.0 } else { -1.0 }),
            "min" => two(f64::min),
            "max" => two(f64::max),
            "pow" => two(f64::powf),
            _ => Err(format!("unknown function '{name}' (sin cos tan tanh abs sqrt exp ln floor fract sign min max pow saw tri square)")),
        }
    }
}

/// 算一个式子。`vars`：式子里能用的名字和它们的值。
pub fn eval(text: &str, vars: &[(&str, f64)]) -> Result<f64, String> {
    let mut p = Parser { s: text.as_bytes(), i: 0, vars };
    let v = p.expr()?;
    p.ws();
    if p.i < p.s.len() {
        return Err(format!("'{text}': did not expect '{}'", &text[p.i..]));
    }
    Ok(v)
}

// —— 帧 ——

/// 泛音加起来：`amps[k]` 是第 k+1 个泛音的幅度，`phases` 是它的相位（圈）。峰值调到 1。
pub fn additive(amps: &[f64], phases: &[f64]) -> Vec<f32> {
    let n = FRAME;
    let mut out = vec![0.0f64; n];
    for (k, a) in amps.iter().enumerate().take(n / 2 - 1) {
        if *a == 0.0 || !a.is_finite() {
            continue;
        }
        let ph = phases.get(k).copied().unwrap_or(0.0);
        for (i, o) in out.iter_mut().enumerate() {
            *o += a * (TAU * ((k + 1) as f64 * i as f64 / n as f64 + ph)).sin();
        }
    }
    let peak = out.iter().fold(1e-9f64, |m, v| m.max(v.abs()));
    out.iter().map(|v| (v / peak) as f32).collect()
}

/// 几个点连成的折线在 x 处的值（两头照最近的点）。
fn line(pts: &[(f64, f64)], x: f64) -> f64 {
    let i = pts.partition_point(|p| p.0 <= x);
    match (i.checked_sub(1).map(|k| pts[k]), pts.get(i)) {
        (Some(a), Some(b)) if b.0 > a.0 => a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0),
        (Some(a), _) => a.1,
        (None, Some(b)) => b.1,
        (None, None) => 0.0,
    }
}

/// 把任意长度的一个周期变成 [`FRAME`] 个样本（连直线；周期首尾相接）。
pub fn resample_frame(x: &[f32]) -> Vec<f32> {
    let m = x.len().max(1);
    (0..FRAME)
        .map(|i| {
            let p = i as f64 / FRAME as f64 * m as f64;
            let (a, w) = (p as usize % m, p.fract() as f32);
            x[a] * (1.0 - w) + x[(a + 1) % m] * w
        })
        .collect()
}

/// 一帧波形：名字、泛音表、几个点，或者直接给样本。
pub fn frame(spec: &Value) -> Result<Vec<f32>, String> {
    let n = FRAME;
    let at = |f: &dyn Fn(f64) -> f64| -> Vec<f32> { (0..n).map(|i| f(i as f64 / n as f64) as f32).collect() };
    let numbers = |v: &Value| -> Option<Vec<f64>> { v.as_array()?.iter().map(Value::as_f64).collect() };
    let all = n / 2 - 1;
    match spec {
        Value::String(name) => {
            let (kind, arg) = name.split_once(':').map_or((name.as_str(), None), |(a, b)| (a, b.parse::<f64>().ok()));
            Ok(match kind {
                "sine" => at(&|p| (TAU * p).sin()),
                "triangle" => at(&|p| 1.0 - 4.0 * (p - 0.5).abs()).iter().map(|v| -v).collect(),
                // 锯齿、方波照泛音加（表里就限了带宽，没有台阶上的振铃问题）
                "saw" => additive(&(1..=all).map(|k| 1.0 / k as f64).collect::<Vec<_>>(), &[]),
                "square" => additive(&(1..=all).map(|k| if k % 2 == 1 { 1.0 / k as f64 } else { 0.0 }).collect::<Vec<_>>(), &[]),
                "pulse" => {
                    let w = arg.unwrap_or(0.25).clamp(0.02, 0.98);
                    additive(&(1..=all).map(|k| (PI * k as f64 * w).sin() / k as f64).collect::<Vec<_>>(), &(1..=all).map(|_| 0.25).collect::<Vec<_>>())
                }
                // 只有前 arg 个泛音的锯齿（暗的锯齿）
                "saw_n" => additive(&(1..=(arg.unwrap_or(8.0) as usize).clamp(1, all)).map(|k| 1.0 / k as f64).collect::<Vec<_>>(), &[]),
                _ => return Err(format!("no built-in wave '{name}' (sine, triangle, saw, square, pulse:<width>, saw_n:<harmonics>)")),
            })
        }
        Value::Object(o) => {
            if let Some(h) = o.get("harmonics").and_then(numbers) {
                let ph = o.get("phases").and_then(numbers).unwrap_or_default();
                return Ok(additive(&h, &ph));
            }
            if let Some(pts) = o.get("points").and_then(Value::as_array) {
                let pts: Vec<(f64, f64)> = pts.iter().filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?))).collect();
                if pts.len() < 2 || pts.windows(2).any(|w| w[1].0 < w[0].0) {
                    return Err("points: two or more [x, y] with x rising from 0 to 1 (y in -1 … 1)".into());
                }
                return Ok(at(&|p| line(&pts, p)));
            }
            if let Some(s) = o.get("samples").and_then(numbers) {
                return Ok(resample_frame(&s.iter().map(|v| *v as f32).collect::<Vec<_>>()));
            }
            Err("a frame is a wave name, { \"harmonics\": […] }, { \"points\": [[x, y], …] } or { \"samples\": […] }".into())
        }
        _ => Err("a frame is a wave name or an object".into()),
    }
}

/// 一个 wav 里一帧接一帧的波表。`len`：每帧几个样本（没给就看旁边的 `meta.json`，再没有是 2048）。
pub fn from_wav(path: &Path, len: Option<usize>) -> Result<Vec<Vec<f32>>, String> {
    let meta = path.with_file_name("meta.json");
    let len =
        len.or_else(|| serde_json::from_str::<Value>(&std::fs::read_to_string(&meta).ok()?).ok()?.get("frame")?.as_u64().map(|n| n as usize)).unwrap_or(2048);
    let (x, _) = crate::voice_record::read(path).map_err(|e| format!("wavetable: {e}"))?;
    if len < 16 || x.len() < len {
        return Err(format!("wavetable '{}': shorter than one frame of {len} samples", path.display()));
    }
    Ok(x.chunks_exact(len).take(256).map(resample_frame).collect())
}

/// 一张表的各帧（见本文件开头）。`dir`：表里写的相对路径相对它。
pub fn frames(spec: &Value, dir: &Path) -> Result<Vec<Vec<f32>>, String> {
    let count = |o: &serde_json::Map<String, Value>, default: usize| o.get("frames").and_then(Value::as_u64).map_or(default, |n| n as usize).clamp(1, 256);
    let out: Vec<Vec<f32>> = match spec {
        Value::String(s) if s.trim().starts_with("yinse:") => {
            let rel = s.trim().trim_start_matches("yinse:");
            if !rel.starts_with(crate::yinse_synth::WAVETABLE) {
                return Err(format!("'{s}' is not a wavetable (wavetables are written yinse:wavetable/<owner>/<name>)"));
            }
            let path = crate::yinse_synth::wavetable_path(rel);
            if !path.is_file() {
                return Err(format!("wavetable '{s}' is not in the yinse libraries on this machine (looked for {})", path.display()));
            }
            from_wav(&path, None)?
        }
        Value::String(_) => vec![frame(spec)?],
        Value::Object(o) => {
            if let Some(file) = o.get("wav").and_then(Value::as_str) {
                from_wav(&dir.join(&*crate::plugin::expand_home(file)), o.get("frame").and_then(Value::as_u64).map(|n| n as usize))?
            } else if let Some(how) = o.get("combine").and_then(Value::as_str) {
                let side = |k: &str| o.get(k).ok_or_else(|| format!("combine needs \"{k}\": a table")).and_then(|v| frames(v, dir));
                combine(how, &side("a")?, &side("b")?, o)?
            } else if let Some(text) = o.get("wave").and_then(Value::as_str) {
                let n = count(o, 1);
                (0..n)
                    .map(|f| {
                        let t = if n == 1 { 0.0 } else { f as f64 / (n - 1) as f64 };
                        let y: Result<Vec<f64>, String> = (0..FRAME).map(|i| eval(text, &[("x", i as f64 / FRAME as f64), ("t", t)])).collect();
                        let y = y.map_err(|e| format!("wave: {e}"))?;
                        if y.iter().any(|v| !v.is_finite()) {
                            return Err(format!("wave: '{text}' is not a number everywhere (frame {f})"));
                        }
                        // 去掉直流，峰值调到 1
                        let mean = y.iter().sum::<f64>() / y.len() as f64;
                        let peak = y.iter().fold(1e-9f64, |m, v| m.max((v - mean).abs()));
                        Ok(y.iter().map(|v| ((v - mean) / peak) as f32).collect())
                    })
                    .collect::<Result<_, String>>()?
            } else if let Some(text) = o.get("partials").and_then(Value::as_str) {
                let (n, k) = (count(o, 1), o.get("count").and_then(Value::as_u64).unwrap_or(64).clamp(1, (FRAME / 2 - 1) as u64) as usize);
                (0..n)
                    .map(|f| {
                        let t = if n == 1 { 0.0 } else { f as f64 / (n - 1) as f64 };
                        let amps: Result<Vec<f64>, String> =
                            (1..=k).map(|h| eval(text, &[("k", h as f64), ("t", t)]).map(|v| if v.is_finite() { v } else { 0.0 })).collect();
                        Ok(additive(&amps.map_err(|e| format!("partials: {e}"))?, &[]))
                    })
                    .collect::<Result<_, String>>()?
            } else if let Some(list) = o.get("frames").and_then(Value::as_array) {
                let mut f = list.iter().map(frame).collect::<Result<Vec<_>, _>>()?;
                if let Some(n) = o.get("spread").and_then(Value::as_u64).filter(|n| (*n as usize) > f.len() && f.len() >= 2) {
                    f = spread(&f, n as usize);
                }
                f
            } else {
                vec![frame(spec)?]
            }
        }
        _ => return Err("a table is yinse:wavetable/<owner>/<name>, a wave name, or an object (frames, wave, partials, wav, combine)".into()),
    };
    if out.is_empty() || out.len() > 256 {
        return Err("a table has 1 … 256 frames".into());
    }
    Ok(out)
}

/// 几帧之间按样本匀着补到 n 帧（和读表时的插值一样）。
fn spread(f: &[Vec<f32>], n: usize) -> Vec<Vec<f32>> {
    let k = f.len();
    if k < 2 || n <= 1 {
        return vec![f[0].clone(); n.max(1)];
    }
    (0..n)
        .map(|i| {
            let p = i as f64 / (n - 1) as f64 * (k - 1) as f64;
            let a = (p as usize).min(k - 2);
            let w = (p - a as f64) as f32;
            f[a].iter().zip(&f[a + 1]).map(|(x, y)| x * (1.0 - w) + y * w).collect()
        })
        .collect()
}

/// 一帧的频谱：第 k 个泛音的（实部, 虚部），k = 0…FRAME/2。
fn spectrum(x: &[f32]) -> Vec<(f64, f64)> {
    let (mut re, mut im): (Vec<f64>, Vec<f64>) = (x.iter().map(|v| f64::from(*v)).collect(), vec![0.0; x.len()]);
    fft(&mut re, &mut im, false);
    (0..=x.len() / 2).map(|k| (re[k], im[k])).collect()
}

/// 从频谱回到一帧波形（峰值调到 1）。
fn waveform(s: &[(f64, f64)]) -> Vec<f32> {
    let n = FRAME;
    let (mut re, mut im) = (vec![0.0; n], vec![0.0; n]);
    for (k, (a, b)) in s.iter().enumerate().take(n / 2).skip(1) {
        (re[k], im[k]) = (*a, *b);
        (re[n - k], im[n - k]) = (*a, -*b);
    }
    fft(&mut re, &mut im, true);
    let peak = re.iter().fold(1e-9f64, |m, v| m.max(v.abs()));
    re.iter().map(|v| (v / peak) as f32).collect()
}

/// 两张表合成一张（`how` 见 [`COMBINES`]）。帧数不一样的，少的那张匀着补到一样多。
fn combine(how: &str, a: &[Vec<f32>], b: &[Vec<f32>], o: &serde_json::Map<String, Value>) -> Result<Vec<Vec<f32>>, String> {
    if !COMBINES.iter().any(|c| c.0 == how) {
        return Err(format!("combine '{how}' (there are: {})", COMBINES.iter().map(|c| c.0).collect::<Vec<_>>().join(", ")));
    }
    let morph = how == "morph";
    let n = if morph { o.get("frames").and_then(Value::as_u64).unwrap_or(16).clamp(2, 256) as usize } else { a.len().max(b.len()) };
    let (a, b) = (spread(a, n), spread(b, n));
    let split = o.get("at").and_then(Value::as_u64).unwrap_or(8) as usize;
    let mag = |c: (f64, f64)| c.0.hypot(c.1);
    // 两边的幅度先各自调到一样的总量再比（不然响的那张永远"更大"）
    let level = |s: &[(f64, f64)]| s.iter().skip(1).map(|c| mag(*c).powi(2)).sum::<f64>().sqrt().max(1e-12);
    Ok((0..n)
        .map(|f| {
            let (sa, sb) = (spectrum(&a[f]), spectrum(&b[f]));
            let (la, lb) = (level(&sa), level(&sb));
            let t = f as f64 / (n - 1).max(1) as f64;
            let out: Vec<(f64, f64)> = (0..sa.len())
                .map(|k| {
                    let (ca, cb) = ((sa[k].0 / la, sa[k].1 / la), (sb[k].0 / lb, sb[k].1 / lb));
                    let (ma, mb) = (mag(ca), mag(cb));
                    // 相位跟着幅度大的那一边走
                    let dir = |c: (f64, f64), m: f64| if m > 1e-12 { (c.0 / m, c.1 / m) } else { (0.0, -1.0) };
                    let lead = if ma >= mb { dir(ca, ma) } else { dir(cb, mb) };
                    let m = match how {
                        "and" => ma.min(mb),
                        "or" => ma.max(mb),
                        "multiply" => ma * mb,
                        "odd_even" => return if k % 2 == 1 { ca } else { cb },
                        "split" => return if k <= split { ca } else { cb },
                        _ => ma * (1.0 - t) + mb * t,
                    };
                    (m * lead.0, m * lead.1)
                })
                .collect();
            waveform(&out)
        })
        .collect())
}

/// 从一段录音里取波表的情况。
#[derive(Debug, Clone, serde::Serialize)]
pub struct FromRecording {
    /// 录音里量到的音高（Hz，取帧的那一段的中位数）。
    pub pitch_hz: f64,
    /// 取帧的那一段：从第几秒到第几秒。
    pub from_seconds: f64,
    pub to_seconds: f64,
    /// 每帧留了几个泛音。
    pub harmonics: usize,
}

/// 从一段有音高的录音（一个拖长的音：唱的一个元音、乐器的一个长音）里取 `count` 帧波表：在有音高的那一段里匀着取，
/// 每一帧是那一刻的声音——各个泛音有多响、相位怎么排（照六个周期量，噪声大半平均掉了），再照这些泛音重新画出一个周期。
/// 每帧的相位都转到"基音从同一个地方起"，所以帧和帧之间连过去是顺的。`span`：只用录音的第几秒到第几秒。
pub fn from_recording(path: &Path, count: usize, span: Option<(f64, f64)>) -> Result<(Vec<Vec<f32>>, FromRecording), String> {
    let (x, sr) = crate::voice_record::read(path)?;
    let sr = f64::from(sr);
    let x: Vec<f64> = x.iter().map(|v| f64::from(*v)).collect();
    let (a, b) = span.map_or((0, x.len()), |(s, e)| (((s * sr) as usize).min(x.len()), ((e * sr) as usize).min(x.len())));
    if b <= a || (b - a) as f64 / sr < 0.08 {
        return Err(format!("{}: needs 0.08 s of sound or more", path.display()));
    }
    // 音高：变到 32 kHz 用量歌声的那个办法（每 5 毫秒一个）
    let low = {
        let mut buf = manguebyte::prelude::AudioBuffer::<f32>::new(1, b - a);
        buf.channel_mut(0).iter_mut().zip(&x[a..b]).for_each(|(o, v)| *o = *v as f32);
        manguebyte::dsp::resample(&buf, sr, crate::yssinger_align::SR).channel(0).iter().map(|v| f64::from(*v)).collect::<Vec<f64>>()
    };
    let (f0, conf) = crate::yssinger_align::f0_track(&low, 55.0, 1400.0);
    let step = crate::yssinger_align::HOP as f64 / crate::yssinger_align::SR;
    let voiced: Vec<bool> = f0.iter().zip(&conf).map(|(f, c)| *f > 0.0 && *c >= 0.75).collect();
    // 最长的一段有音高的（中间断三帧以内不算断）
    let (mut best, mut start, mut gap) = ((0usize, 0usize), None::<usize>, 0usize);
    for i in 0..=voiced.len() {
        let on = voiced.get(i).copied().unwrap_or(false);
        match (on, start) {
            (true, None) => (start, gap) = (Some(i), 0),
            (true, Some(_)) => gap = 0,
            (false, Some(s)) => {
                gap += 1;
                if gap > 3 || i == voiced.len() {
                    if i - gap + 1 - s > best.1 - best.0 {
                        best = (s, i + 1 - gap);
                    }
                    start = None;
                }
            }
            _ => {}
        }
    }
    if (best.1 - best.0) as f64 * step < 0.06 {
        return Err(format!("{}: no steady pitch found (a wavetable is taken from a held, pitched sound)", path.display()));
    }
    let count = count.clamp(1, 256);
    let median = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let mut pitches = Vec::new();
    let mut kept = usize::MAX;
    let mut frames = Vec::new();
    // 两头各让出一成（起音、收尾不稳）
    let (lo, hi) = (best.0 as f64 + 0.1 * (best.1 - best.0) as f64, best.1 as f64 - 0.1 * (best.1 - best.0) as f64);
    for i in 0..count {
        let at = if count == 1 { (lo + hi) / 2.0 } else { lo + (hi - lo) * i as f64 / (count - 1) as f64 };
        let fi = (at as usize).min(f0.len() - 1);
        let mut near: Vec<f64> = (fi.saturating_sub(4)..(fi + 5).min(f0.len())).filter(|j| voiced[*j]).map(|j| f0[j]).collect();
        if near.is_empty() {
            continue;
        }
        let guess = median(&mut near);
        let centre = a as f64 + at * step * sr;
        // 六个周期、汉宁窗；基频在量到的上下 1.5% 里细找，取泛音上能量最多的
        let project = |f: f64| -> (f64, Vec<(f64, f64)>) {
            let len = (6.0 * sr / f) as usize;
            let from = (centre as usize).saturating_sub(len / 2).min(x.len().saturating_sub(len));
            let k = ((0.45 * sr / f) as usize).clamp(1, 256);
            let wsum: f64 = (0..len).map(|n| 0.5 - 0.5 * (TAU * n as f64 / len as f64).cos()).sum();
            let mut out = Vec::with_capacity(k);
            let mut power = 0.0;
            for h in 1..=k {
                let (mut re, mut im) = (0.0, 0.0);
                for n in 0..len.min(x.len() - from) {
                    let w = 0.5 - 0.5 * (TAU * n as f64 / len as f64).cos();
                    let ph = TAU * h as f64 * f * (n as f64 - len as f64 / 2.0) / sr;
                    re += w * x[from + n] * ph.cos();
                    im -= w * x[from + n] * ph.sin();
                }
                let (amp, theta) = (2.0 * re.hypot(im) / wsum, im.atan2(re));
                power += amp * amp;
                out.push((amp, theta));
            }
            (power, out)
        };
        let (_, f, parts) = (0..7)
            .map(|j| guess * (1.0 + 0.005 * (j as f64 - 3.0)))
            .map(|f| {
                let (p, parts) = project(f);
                (p, f, parts)
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap_or((0.0, guess, Vec::new()));
        if parts.is_empty() || parts[0].0 <= 0.0 {
            continue;
        }
        pitches.push(f);
        kept = kept.min(parts.len());
        // 相位转到基音从余弦的顶上起：θ_k − k·θ_1；`additive` 用的是正弦，差四分之一圈
        let t1 = parts[0].1;
        let amps: Vec<f64> = parts.iter().map(|p| p.0).collect();
        let phases: Vec<f64> = parts.iter().enumerate().map(|(k, p)| ((p.1 - (k + 1) as f64 * t1) / TAU + 0.25).rem_euclid(1.0)).collect();
        frames.push(additive(&amps, &phases));
    }
    if frames.is_empty() {
        return Err(format!("{}: no steady pitch found (a wavetable is taken from a held, pitched sound)", path.display()));
    }
    let info = FromRecording {
        pitch_hz: (median(&mut pitches) * 10.0).round() / 10.0,
        from_seconds: ((a as f64 / sr + lo * step) * 100.0).round() / 100.0,
        to_seconds: ((a as f64 / sr + hi * step) * 100.0).round() / 100.0,
        harmonics: kept,
    };
    Ok((frames, info))
}

/// 把帧存成 wav（16 位单声道，一帧接一帧；整张表的峰值调到 0.98）。
pub fn write(path: &Path, frames: &[Vec<f32>]) -> Result<(), String> {
    let peak = frames.iter().flatten().fold(1e-9f32, |m, v| m.max(v.abs()));
    let pcm: Vec<u8> = frames.iter().flatten().flat_map(|v| ((v / peak * 0.98 * 32767.0).round() as i16).to_le_bytes()).collect();
    let mut out = Vec::with_capacity(pcm.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    // PCM、单声道、48 kHz（波表没有"采样率"，写一个常见的）、16 位
    for v in [16u32, 0x0001_0001, 48_000, 96_000, 0x0010_0002] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    out.extend_from_slice(&pcm);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

/// 一帧有多亮：频谱的重心是第几个泛音。
pub fn brightness(x: &[f32]) -> f64 {
    let s = spectrum(x);
    let (mut num, mut den) = (0.0, 0.0);
    for (k, c) in s.iter().enumerate().skip(1) {
        let p = c.0 * c.0 + c.1 * c.1;
        num += k as f64 * p;
        den += p;
    }
    if den > 0.0 {
        num / den
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn harmonic(x: &[f32], k: usize) -> f64 {
        let s = spectrum(x);
        s[k].0.hypot(s[k].1) / (FRAME as f64 / 2.0)
    }

    #[test]
    fn formulas() {
        assert_eq!(eval("1 + 2 * 3", &[]).unwrap(), 7.0);
        assert_eq!(eval("-2 ^ 2", &[]).unwrap(), -4.0);
        assert!((eval("sin(pi / 2) + max(k, 2) / 4", &[("k", 6.0)]).unwrap() - 2.5).abs() < 1e-12);
        assert!((eval("1e-3 * saw(0.75) + tri(0.5)", &[]).unwrap() - 1.0005).abs() < 1e-12);
        assert!(eval("sin(", &[]).is_err() && eval("2 +", &[]).is_err() && eval("q + 1", &[("x", 0.0)]).unwrap_err().contains("unknown name 'q'"));
        assert!(eval("1 2", &[]).is_err() && eval("bark(1)", &[]).unwrap_err().contains("unknown function"));
    }

    #[test]
    fn tables_from_formulas() {
        let dir = Path::new(".");
        // 波形的式子：两帧，第一帧是正弦，第二帧多一个三次泛音
        let f = frames(&json!({ "wave": "sin(2*pi*x) + t * 0.5 * sin(6*pi*x)", "frames": 2 }), dir).unwrap();
        assert_eq!((f.len(), f[0].len()), (2, FRAME));
        assert!(harmonic(&f[0], 3) < 1e-6 && (harmonic(&f[1], 3) / harmonic(&f[1], 1) - 0.5).abs() < 1e-3);
        // 泛音表的式子：越往后越亮
        let p = frames(&json!({ "partials": "1 / k * exp(-((k - 1 - 14 * t) / 4) ^ 2)", "count": 32, "frames": 5 }), dir).unwrap();
        assert_eq!(p.len(), 5);
        assert!(brightness(&p[0]) < 2.0 && brightness(&p[4]) > 10.0 && p.windows(2).all(|w| brightness(&w[1]) > brightness(&w[0])));
        assert!(frames(&json!({ "partials": "1 / z" }), dir).unwrap_err().contains("unknown name 'z'"));
        assert!(frames(&json!({ "wave": "1 / (x - x)" }), dir).is_err());
        assert_eq!(frames(&json!({ "frames": ["sine", "saw"], "spread": 9 }), dir).unwrap().len(), 9);
    }

    /// 从录音里取：一个 220 Hz 的音，泛音越来越多，带一点揉音和噪声——取出来的帧越来越亮，泛音的比例对。
    #[test]
    fn frames_from_a_recording() {
        let (sr, f0) = (44_100.0f64, 220.0f64);
        let n = (2.0 * sr) as usize;
        let mut seed = 7u32;
        let mut phase = 0.0f64;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / sr;
                phase += f0 * (1.0 + 0.004 * (TAU * 5.0 * t).sin()) / sr;
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = ((seed >> 8) as f64 / (1u32 << 24) as f64 - 0.5) * 0.02;
                let fade = (t / 0.05).min(1.0).min((2.0 - t) / 0.05);
                // 第 3 个泛音从没有长到和基音的一半一样响
                (fade * (0.5 * (TAU * phase).sin() + 0.25 * (t / 2.0) * (TAU * 3.0 * phase).sin()) + noise) as f32
            })
            .collect();
        let path = std::env::temp_dir().join(format!("muser-wavetable-rec-{}.wav", std::process::id()));
        let pcm: Vec<u8> = x.iter().flat_map(|v| ((v * 32767.0) as i16).to_le_bytes()).collect();
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        for v in [16u32, 0x0001_0001, 44_100, 88_200, 0x0010_0002] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        out.extend_from_slice(&pcm);
        std::fs::write(&path, out).unwrap();
        let (frames, info) = from_recording(&path, 5, None).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(frames.len(), 5);
        assert!((info.pitch_hz - 220.0).abs() < 2.0 && info.from_seconds > 0.1 && info.to_seconds < 1.9 && info.harmonics >= 40, "{info:?}");
        let third: Vec<f64> = frames.iter().map(|f| harmonic(f, 3) / harmonic(f, 1)).collect();
        assert!(third.windows(2).all(|w| w[1] > w[0]), "the third harmonic grows along the table: {third:?}");
        // 中间那一帧在第 1 秒上下：第 3 个泛音该是基音的四分之一
        assert!((third[2] - 0.25).abs() < 0.05, "{third:?}");
        // 别的泛音只有噪声那么一点
        assert!(harmonic(&frames[4], 2) / harmonic(&frames[4], 1) < 0.03);
        assert!(from_recording(Path::new("/nonexistent.wav"), 4, None).is_err());
    }

    #[test]
    fn two_tables_into_one() {
        let dir = Path::new(".");
        let (a, b) = (json!({ "harmonics": [1, 0.5, 0, 0.5] }), json!({ "harmonics": [1, 0, 0.5, 0.5] }));
        let table = |how: &str| frames(&json!({ "combine": how, "a": a, "b": b }), dir).unwrap();
        let has = |x: &[f32], k: usize| harmonic(x, k) > 0.02;
        let and = table("and");
        assert!(has(&and[0], 1) && !has(&and[0], 2) && !has(&and[0], 3) && has(&and[0], 4), "and: only what both have");
        let or = table("or");
        assert!((1..=4).all(|k| has(&or[0], k)), "or: what either has");
        let oe = table("odd_even");
        assert!(has(&oe[0], 1) && !has(&oe[0], 2) && !has(&oe[0], 3) && has(&oe[0], 4), "odd from a (1, no 3), even from b (no 2, 4)");
        let sp = frames(&json!({ "combine": "split", "at": 2, "a": a, "b": b }), dir).unwrap();
        assert!(has(&sp[0], 1) && has(&sp[0], 2) && has(&sp[0], 3) && has(&sp[0], 4), "1, 2 from a; 3, 4 from b");
        let m = frames(&json!({ "combine": "morph", "frames": 5, "a": a, "b": b }), dir).unwrap();
        assert_eq!(m.len(), 5);
        assert!(has(&m[0], 2) && !has(&m[0], 3) && !has(&m[4], 2) && has(&m[4], 3) && has(&m[2], 2) && has(&m[2], 3), "from a through both to b");
        assert!(frames(&json!({ "combine": "xor", "a": a, "b": b }), dir).unwrap_err().contains("there are: and, or"));
        // 存成 wav 再读回来：帧数、内容都在
        let path = std::env::temp_dir().join(format!("muser-wavetable-{}.wav", std::process::id()));
        write(&path, &m).unwrap();
        let back = from_wav(&path, None).unwrap();
        assert_eq!(back.len(), 5);
        assert!(back[4].iter().zip(&m[4]).all(|(x, y)| (x / 0.98 - y).abs() < 0.02));
        let _ = std::fs::remove_file(path);
    }
}
