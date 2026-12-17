//! 用自己的嗓子唱（`"instrument": "yssinger:<歌手>"`）：muser-singer 训练出来的 ddsp 模型在这里推理。
//!
//! 模型是一个小网络（卷积 + 双向 GRU）：输入是每 5 毫秒一帧的"哪个字、前后是什么字、在这个字里的位置、音高"，
//! 输出是一条声道的包络（30 个点）和气声的包络（64 个带）；声音由公式算：一组泛音（按包络取音量，相位照最小相位排）
//! 加滤过的白噪声。网络要看前后文（双向），所以不是一个音一个音地演奏：整条轨一次算完，当成整轨的干声铺进去
//! （和音频音轨一样，见 [`track_buffer`]），之后照常走效果链、推子和路由。
//!
//! 文件格式见 muser-singer 的 `export.py`：`MUSERSNG`、版本、JSON 头、f32 张量。算法和它的 `sing.py` / `model.py` 一一对应。

use std::collections::HashMap;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use manguebyte::prelude::AudioBuffer;
use muser_core::Project;

/// 文件名：歌手目录里导出的模型。
pub const FILE: &str = "singer.muser-singer";

/// 音轨的乐器是不是训练出来的歌手（`yssinger:`）。
pub fn is_yssinger(instrument: &str) -> bool {
    instrument.trim().starts_with("yssinger:")
}

/// 放歌手的文件夹：`$MUSER_YSSINGER_PATH`（路径分隔符隔开），没设就是 `~/Music/singers`（muser-singer 默认放的地方）。
pub fn roots() -> Vec<PathBuf> {
    let home = |p: &str| match p.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest),
        None => PathBuf::from(p),
    };
    // 没设环境变量：`~/Music/singers`；两种情况最后都再看 `$MUSER_HOME/singers`
    let mut roots = crate::profile::library_roots("MUSER_YSSINGER_PATH", "singers");
    if std::env::var_os("MUSER_YSSINGER_PATH").is_none() {
        roots.insert(0, home("~/Music/singers"));
    }
    roots
}

/// 模型文件：`yssinger:` 后面写的是文件、歌手的目录，或者只是名字（到 [`roots`] 里找）。
pub fn resolve(spec: &str) -> PathBuf {
    let spec = spec.trim();
    let p = match spec.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest),
        None => PathBuf::from(spec),
    };
    let file = |d: &Path| if d.is_dir() { d.join(FILE) } else { d.to_path_buf() };
    if p.exists() {
        return file(&p);
    }
    if p.is_relative() {
        if let Some(found) = roots().into_iter().map(|r| r.join(&p)).find(|d| d.exists()) {
            return file(&found);
        }
    }
    file(&p)
}

/// 模型现在的版本（文件的修改时间和大小）：重新训练、导出以后渲染缓存要重算。
pub fn version(spec: &str) -> String {
    let m = std::fs::metadata(resolve(spec)).ok();
    format!("{:?}", m.map(|m| (m.len(), m.modified().ok())))
}

/// 模型文件开头的说明（怎么练的、练了多少步、多少分钟的录音……），不读张量。
pub fn describe(path: &Path) -> Option<serde_json::Value> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 16];
    f.read_exact(&mut head).ok()?;
    if &head[..8] != b"MUSERSNG" {
        return None;
    }
    let mut json = vec![0u8; u32::from_le_bytes([head[12], head[13], head[14], head[15]]) as usize];
    f.read_exact(&mut json).ok()?;
    let mut v: serde_json::Value = serde_json::from_slice(&json).ok()?;
    v.as_object_mut()?.remove("tensors");
    Some(v)
}

/// 一个张量：形状和数。
struct Tensor {
    shape: Vec<usize>,
    data: Vec<f32>,
}

/// 读进来的模型。
pub struct Model {
    sr: f64,
    hop: usize,
    env: usize,
    noise: usize,
    harmonics: usize,
    nfft: usize,
    env_break: f64,
    width: usize,
    numeric: usize,
    initials: Vec<String>,
    finals: Vec<String>,
    ends: Vec<String>,
    pitch_input: bool,
    pitch_range: Option<(f64, f64)>,
    lowest_hz: f64,
    lead: HashMap<String, f64>,
    /// 从照旋律唱的录音里量到的唱法（揉音 Hz、音分，字头低多少音分）；没用过那些录音就没有。
    style: Option<(f64, f64, f64)>,
    sung: bool,
    t: HashMap<String, Tensor>,
}

type Cache = Mutex<HashMap<PathBuf, (String, Arc<Model>)>>;

/// 读一个模型（进程内缓存；文件变了就重读）。
pub fn load(path: &Path) -> Result<Arc<Model>, String> {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let stamp = format!("{:?}", std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok())));
    let cache = CACHE.get_or_init(Default::default);
    if let Some((s, m)) = cache.lock().unwrap().get(path) {
        if *s == stamp {
            return Ok(m.clone());
        }
    }
    let model = Arc::new(read(path)?);
    cache.lock().unwrap().insert(path.to_path_buf(), (stamp, model.clone()));
    Ok(model)
}

fn read(path: &Path) -> Result<Model, String> {
    let bad = |what: &str| format!("singer model '{}': {what}", path.display());
    let bytes = std::fs::read(path).map_err(|e| {
        bad(&format!("cannot read ({e}); train one with muser-singer and export it: `python3 export.py <singer>` writes {FILE} into the singer's folder"))
    })?;
    if bytes.len() < 16 || &bytes[..8] != b"MUSERSNG" {
        return Err(bad("not a muser-singer model file"));
    }
    let u32_at = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as usize;
    if u32_at(8) != 1 {
        return Err(bad(&format!("file version {} is newer than this muser reads (1)", u32_at(8))));
    }
    let hl = u32_at(12);
    let head: serde_json::Value =
        serde_json::from_slice(bytes.get(16..16 + hl).ok_or_else(|| bad("truncated header"))?).map_err(|e| bad(&format!("bad header: {e}")))?;
    if head["method"].as_str() != Some("ddsp") {
        return Err(bad(&format!("method '{}' is not supported here (muser sings ddsp models; mel models are sung by muser-singer)", head["method"])));
    }
    let body = &bytes[16 + hl..];
    let num = |k: &str| head[k].as_f64().ok_or_else(|| bad(&format!("header has no '{k}'")));
    let list = |k: &str| -> Result<Vec<String>, String> {
        Ok(head[k].as_array().ok_or_else(|| bad(&format!("header has no '{k}'")))?.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect())
    };
    let mut t = HashMap::new();
    for e in head["tensors"].as_array().ok_or_else(|| bad("header has no 'tensors'"))? {
        let shape: Vec<usize> = e["shape"].as_array().map(|a| a.iter().map(|v| v.as_u64().unwrap_or(0) as usize).collect()).unwrap_or_default();
        let (off, n) = (e["offset"].as_u64().unwrap_or(0) as usize, shape.iter().product::<usize>());
        let raw = body.get(off * 4..(off + n) * 4).ok_or_else(|| bad("truncated tensors"))?;
        let data = raw.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        t.insert(e["name"].as_str().unwrap_or("").to_string(), Tensor { shape, data });
    }
    let style = head["style"]
        .as_object()
        .map(|s| (s["vibrato_hz"].as_f64().unwrap_or(5.5), s["vibrato_cents"].as_f64().unwrap_or(18.0), s["onset_cents"].as_f64().unwrap_or(-7.0)));
    let m = Model {
        sr: num("sample_rate")?,
        hop: num("hop")? as usize,
        env: num("env")? as usize,
        noise: num("noise")? as usize,
        harmonics: num("harmonics")? as usize,
        nfft: num("nfft")? as usize,
        env_break: num("env_break")?,
        width: num("width")? as usize,
        numeric: num("numeric")? as usize,
        initials: list("initials")?,
        finals: list("finals")?,
        ends: list("ends")?,
        pitch_input: head["pitch_input"].as_bool().unwrap_or(true),
        pitch_range: head["pitch_range"].as_array().filter(|a| a.len() == 2).map(|a| (a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(1e9))),
        lowest_hz: head["lowest_hz"].as_f64().unwrap_or(0.0),
        lead: head["lead"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_f64().unwrap_or(0.05))).collect()).unwrap_or_default(),
        style,
        sung: head["sung"].as_u64().unwrap_or(0) > 0,
        t,
    };
    for k in ["e_ini.weight", "e_fin.weight", "e_end.weight", "e_nxt.weight", "inp.weight", "gru.weight_ih_l0", "env.weight", "noise.weight"] {
        if !m.t.contains_key(k) {
            return Err(bad(&format!("tensor '{k}' is missing")));
        }
    }
    Ok(m)
}

/// 可调的参数（`instrument_params`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// 长音揉多深（音分）；负数 = 用模型里量到的（没有就是 18）。
    pub vibrato_depth: f64,
    /// 揉多快（Hz）；负数 = 用模型里量到的（没有就是 5.5）。
    pub vibrato_rate: f64,
    /// 音高的微小起伏是量到的几倍（0 = 死平）。
    pub wobble: f64,
    /// 气声（滤过的噪声那一路）是模型给的几倍。
    pub breath: f64,
}

impl Default for Params {
    fn default() -> Self {
        Self { vibrato_depth: -1.0, vibrato_rate: -1.0, wobble: 1.0, breath: 1.0 }
    }
}

/// 参数表：(名字, 最小, 最大, 说明)。
pub const PARAMS: &[(&str, f64, f64, &str)] = &[
    ("vibrato_depth", -1.0, 100.0, "Vibrato depth on long notes (cents up and down); -1 uses what was measured from the singer (18 if nothing was)"),
    ("vibrato_rate", -1.0, 12.0, "Vibrato rate (Hz); -1 uses what was measured from the singer (5.5 if nothing was)"),
    ("wobble", 0.0, 3.0, "The slight unsteadiness of the pitch, as a multiple of what was measured in the recordings; 0 is dead straight"),
    ("breath", 0.0, 4.0, "Breath noise, as a multiple of what the model gives; 0 leaves the harmonics alone"),
];

impl Params {
    pub fn apply(&mut self, params: &muser_core::InstrumentParams) -> Result<(), String> {
        for (k, v) in params.iter().filter(|(k, _)| !k.starts_with('@')) {
            let Some((_, lo, hi, _)) = PARAMS.iter().find(|(n, ..)| n == k) else {
                return Err(format!("unknown parameter '{k}' (a yssinger takes: {})", PARAMS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")));
            };
            let x = v.as_f64().ok_or_else(|| format!("parameter '{k}' must be a number"))?;
            if x < *lo || x > *hi {
                return Err(format!("parameter '{k}' = {x} is out of range ({lo} – {hi})"));
            }
            match k.as_str() {
                "vibrato_depth" => self.vibrato_depth = x,
                "vibrato_rate" => self.vibrato_rate = x,
                "wobble" => self.wobble = x,
                _ => self.breath = x,
            }
        }
        Ok(())
    }
}

/// 要唱的一个字：拼音、元音落在第几秒、多长（秒）、字里的音高（离元音开头几秒, MIDI 音高）。
#[derive(Clone, Debug)]
pub struct Syllable {
    pub lyric: String,
    pub start: f64,
    pub length: f64,
    pub pitches: Vec<(f64, f64)>,
    /// 给人看的字（音符的 `text`；没写就是空的）。
    pub text: String,
}

/// 歌词是不是这个模型能唱的拼音（小写字母和 ü、v）。
pub fn is_pinyin(lyric: &str) -> bool {
    let l = lyric.trim();
    !l.is_empty() && l.chars().all(|c| c.is_ascii_lowercase() || c == 'ü')
}

/// 一条音轨里要唱的字（按时间排；`+` 接着唱前一个字；不是拼音的跳过）。时间是秒，音高已经加上工程的移调。
pub fn syllables(project: &Project, ti: usize) -> Vec<Syllable> {
    let tm = project.tempo_map();
    let mut notes: Vec<(f64, f64, f64, String, String)> = Vec::new();
    for (ci, clip) in project.tracks[ti].clips.iter().enumerate() {
        for n in crate::clip_notes(project, ti, ci).unwrap_or_default() {
            let Some(l) = n.lyric.as_deref() else { continue };
            let l = l.trim().to_lowercase();
            let l = l.split('@').next().unwrap_or("").to_string();
            let (a, b) = (tm.secs_at(clip.start.0 + n.start.0), tm.secs_at(clip.start.0 + n.start.0 + n.length.0));
            notes.push((a, b - a, f64::from(n.pitch) + f64::from(project.transpose), l, n.text.clone().unwrap_or_default()));
        }
    }
    notes.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut out: Vec<Syllable> = Vec::new();
    for (start, length, pitch, lyric, text) in notes {
        if lyric == "+" {
            if let Some(s) = out.last_mut() {
                s.pitches.push((start - s.start, pitch));
                s.length = start + length - s.start;
            }
        } else if is_pinyin(&lyric) {
            out.push(Syllable { lyric, start, length, pitches: vec![(0.0, pitch)], text });
        }
    }
    out
}

/// 第 `ti` 条音轨整首的干声（`total_frames` 帧，`sr` 采样率）：整条轨一次唱完，铺到它该在的地方。
pub fn track_buffer(project: &Project, ti: usize, sr: u32, total_frames: usize) -> Result<AudioBuffer<f32>, String> {
    let track = &project.tracks[ti];
    let spec = track.instrument.trim().strip_prefix("yssinger:").unwrap_or("");
    let model = load(&resolve(spec)).map_err(|e| format!("tracks[{ti}]: {e}"))?;
    let mut params = Params::default();
    params.apply(&track.instrument_params).map_err(|e| format!("tracks[{ti}].instrument_params: {e}"))?;
    let mut out = AudioBuffer::<f32>::new(2, total_frames);
    let syl = syllables(project, ti);
    if syl.is_empty() {
        return Ok(out);
    }
    let (wave, t0) = sing(&model, &syl, &params, project.seed ^ (ti as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut mono = AudioBuffer::<f32>::new(1, wave.len());
    mono.channel_mut(0).copy_from_slice(&wave);
    let mono = if (model.sr - f64::from(sr)).abs() < 0.5 { mono } else { manguebyte::dsp::resample(&mono, model.sr, f64::from(sr)) };
    let at = (t0 * f64::from(sr)).round() as i64;
    let src = mono.channel(0);
    for c in 0..2 {
        let d = out.channel_mut(c);
        for (i, s) in src.iter().enumerate() {
            let j = at + i as i64;
            if j >= 0 && (j as usize) < total_frames {
                d[j as usize] = *s;
            }
        }
    }
    Ok(out)
}

/// 网络里看的一个字：声母、韵母、从哪到哪（秒，相对这一段声音的开头）。
struct Seg {
    ini: String,
    fin: String,
    start: f64,
    vowel: f64,
    end: f64,
    pitches: Vec<(f64, f64)>,
}

impl Model {
    /// 拼音 → (声母, 韵母)。y / w 也当声母。
    fn split(&self, syl: &str) -> (String, String) {
        let s = syl.to_lowercase().trim().replace('v', "ü");
        let mut inis: Vec<&String> = self.initials.iter().filter(|i| !i.is_empty()).collect();
        inis.sort_by_key(|i| std::cmp::Reverse(i.chars().count()));
        for i in inis {
            if s.starts_with(i.as_str()) && s.len() > i.len() {
                return (i.clone(), s[i.len()..].to_string());
            }
        }
        (String::new(), s)
    }
    fn ini_id(&self, i: &str) -> usize {
        self.initials.iter().position(|x| x == i).map_or(1, |p| p + 1)
    }
    /// 韵母的编号；没见过的韵母找收尾一样、开头最像的。
    fn fin_id(&self, f: &str) -> usize {
        if let Some(p) = self.finals.iter().position(|x| x == f) {
            return p;
        }
        let first = |s: &str| s.chars().next();
        let mut best: Option<(usize, (bool, i64))> = None;
        let same: Vec<usize> = (1..self.finals.len()).filter(|&i| ending(&self.finals[i]) == ending(f)).collect();
        let pool = if same.is_empty() { (1..self.finals.len()).collect() } else { same };
        for i in pool {
            let x = &self.finals[i];
            let key = (first(x) == first(f), -((x.chars().count() as i64) - (f.chars().count() as i64)).abs());
            if best.is_none_or(|(_, b)| key > b) {
                best = Some((i, key));
            }
        }
        best.map_or(0, |b| b.0)
    }
    fn end_id(&self, e: &str) -> usize {
        self.ends.iter().position(|x| x == e).map_or(1, |p| p + 1)
    }
    fn tensor(&self, name: &str) -> &Tensor {
        &self.t[name]
    }
}

/// 韵母怎么收：ng / n / 最后一个元音。
pub(crate) fn ending(f: &str) -> String {
    if f.ends_with("ng") {
        "ng".into()
    } else if f.ends_with('n') {
        "n".into()
    } else {
        f.chars().last().map(String::from).unwrap_or_default()
    }
}

pub(crate) fn midi_hz(m: f64) -> f64 {
    440.0 * 2f64.powf((m - 69.0) / 12.0)
}

/// numpy 的 hanning。
pub(crate) fn hanning(n: usize) -> Vec<f64> {
    if n == 1 {
        return vec![1.0];
    }
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / (n - 1) as f64).cos()).collect()
}

/// numpy 的 convolve(x, k, "same")：输出和 x 一样长（x 比 k 长）。
pub(crate) fn conv_same(x: &[f64], k: &[f64]) -> Vec<f64> {
    let (n, m) = (x.len(), k.len());
    let off = (m - 1) / 2;
    (0..n)
        .map(|i| {
            let mut s = 0.0;
            for (j, kv) in k.iter().enumerate() {
                // full[i + off] = Σ_j x[i + off − j]·k[j]
                let idx = i as i64 + off as i64 - j as i64;
                if idx >= 0 && (idx as usize) < n {
                    s += x[idx as usize] * kv;
                }
            }
            s
        })
        .collect()
}

/// 可重复的随机数（splitmix64）：均匀的和正态的。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn uniform(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn normal(&mut self) -> f64 {
        let (a, b) = (self.uniform().max(1e-300), self.uniform());
        (-2.0 * a.ln()).sqrt() * (2.0 * PI * b).cos()
    }
}

/// 把这些字唱出来：返回（单声道的波形，模型的采样率；它的第一个样本在第几秒）。
pub fn sing(model: &Model, syl: &[Syllable], params: &Params, seed: u64) -> (Vec<f32>, f64) {
    let fs = model.sr / model.hop as f64;
    let base = syl[0].start - 0.5;
    // —— 每个字从哪到哪：声母提前，前一个字让出后一个字辅音的位置（辅音不能挤掉前一个字一半以上）——
    let mut segs: Vec<Seg> = syl
        .iter()
        .map(|n| {
            let (ini, fin) = model.split(&n.lyric);
            let v = n.start - base;
            let ld = model.lead.get(&ini).copied().unwrap_or(0.05);
            Seg { ini, fin, start: v - ld, vowel: v, end: v + n.length, pitches: n.pitches.clone() }
        })
        .collect();
    for i in 1..segs.len() {
        let (pv, pe) = (segs[i - 1].vowel, segs[i - 1].end);
        let s = &mut segs[i];
        s.start = s.start.max(pv + 0.5 * (pe.min(s.vowel) - pv));
        let start = s.start;
        if start < pe + 0.08 {
            segs[i - 1].end = start;
        }
    }
    let total = segs[segs.len() - 1].end + 0.6;
    let t = (total * fs) as usize;
    // —— 每帧：第几个字、离元音开头多久、离字尾多久、这个字多长 ——
    let (mut idx, mut tv, mut te, mut du) = (vec![-1i32; t], vec![0.0f64; t], vec![0.0f64; t], vec![0.0f64; t]);
    for (k, s) in segs.iter().enumerate() {
        let (a, b) = (((s.start * fs).round().max(0.0)) as usize, ((s.end * fs).round() as usize).min(t));
        for f in a..b {
            let x = f as f64 / fs;
            (idx[f], tv[f], te[f], du[f]) = (k as i32, x - s.vowel, s.end - x, s.end - s.vowel);
        }
    }
    // —— 音高：每个音平在谱子的音上，换音的地方滑过去（60 毫秒），长音过了 0.35 秒开始揉 ——
    let mut semi = vec![f64::NAN; t];
    for s in &segs {
        for (j, (at, p)) in s.pitches.iter().enumerate() {
            let a0 = if j > 0 { ((s.vowel + at) * fs) as usize } else { (s.start * fs).max(0.0) as usize };
            let until = s.pitches.get(j + 1).map_or(s.end - s.vowel, |n| n.0);
            let b0 = (((s.vowel + until) * fs) as usize).min(t);
            for v in semi.iter_mut().take(b0).skip(a0) {
                *v = *p;
            }
        }
    }
    fill_gaps(&mut semi);
    let ker = hanning(((0.06 * fs) as usize) | 1);
    let ks: f64 = ker.iter().sum();
    let half = ker.len() / 2;
    let padded: Vec<f64> = (0..t + 2 * half).map(|i| semi[(i as i64 - half as i64).clamp(0, t as i64 - 1) as usize]).collect();
    // （窗是对称的，卷积和相关一样。）
    let mut semi: Vec<f64> = (0..t).map(|i| ker.iter().enumerate().map(|(j, k)| padded[i + j] * k).sum::<f64>() / ks).collect();
    let (vib_hz, vib, onset) = {
        let (h, c, o) = model.style.unwrap_or((5.5, 18.0, -7.0));
        (if params.vibrato_rate < 0.0 { h } else { params.vibrato_rate }, if params.vibrato_depth < 0.0 { c } else { params.vibrato_depth }, o)
    };
    for s in &segs {
        if s.end - s.vowel > 0.6 {
            let (a0, b0) = (((s.vowel + 0.35) * fs) as usize, ((s.end * fs) as usize).min(t));
            for (k, v) in semi[a0..b0].iter_mut().enumerate() {
                let x = k as f64 / fs;
                *v += vib / 100.0 * (x / 0.3).min(1.0) * (2.0 * PI * vib_hz * x).sin();
            }
        }
    }
    if params.wobble > 0.0 {
        // 微小的起伏（量出来的：慢的 7 音分、快的 5 音分），字头略低、0.2 秒里回来，句尾最后 50 毫秒掉下去。
        let mut rng = Rng(seed ^ 0x5157_4F42);
        let mut band = |n: usize, taps: usize| -> Vec<f64> {
            let raw: Vec<f64> = (0..n + taps).map(|_| rng.normal()).collect();
            let w = hanning(taps);
            let ws: f64 = w.iter().sum();
            let k: Vec<f64> = w.iter().map(|v| v / ws).collect();
            let mut x = conv_same(&raw, &k);
            x.truncate(n);
            let mean = x.iter().sum::<f64>() / n as f64;
            let sd = (x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n as f64).sqrt().max(1e-9);
            x.iter().map(|v| v / sd).collect()
        };
        let slow = band(t, 61);
        let quick = band(t, 7);
        let smooth = conv_same(&quick, &[1.0 / 21.0; 21]);
        let mut w: Vec<f64> = (0..t).map(|i| 7.0 * slow[i] + 4.9 * (quick[i] - smooth[i]) / 0.9).collect();
        for (i, s) in segs.iter().enumerate() {
            let (a0, b0) = ((s.vowel * fs) as usize, ((s.end * fs) as usize).min(t));
            for (k, v) in w[a0..b0].iter_mut().enumerate() {
                *v += onset * (-(k as f64 / fs) / 0.12).exp();
            }
            if i + 1 == segs.len() || segs[i + 1].start - s.end > 0.08 {
                let k = 10.min(b0.saturating_sub(a0));
                for j in 0..k {
                    w[b0 - k + j] += -25.0 * (j as f64 / k as f64).powi(2);
                }
            }
        }
        for i in 0..t {
            semi[i] += params.wobble * w[i] / 100.0;
        }
    }
    let f0: Vec<f64> = semi.iter().map(|s| midi_hz(*s)).collect();
    // —— 网络 ——
    let (env, noise) = network(model, &segs, &idx, &tv, &te, &du, &f0);
    // —— 声音 ——
    let n = t * model.hop;
    let mut y = harmonics(model, &env, &f0, n);
    if params.breath > 0.0 {
        let nz = filtered_noise(model, &noise, t, n, seed);
        for (a, b) in y.iter_mut().zip(&nz) {
            *a += *b * params.breath as f32;
        }
    }
    // 响度：唱着的地方（每 5 毫秒一格，比最响的那些格低不到 20 dB 的）调到 -20 dBFS 的均方根，和别的乐器差不多响。
    let frame: Vec<f64> = y.chunks(model.hop).map(|c| (c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / c.len() as f64).sqrt()).collect();
    let mut sorted = frame.clone();
    sorted.sort_by(f64::total_cmp);
    let p95 = sorted[(sorted.len() as f64 * 0.95) as usize];
    let active: Vec<f64> = frame.iter().copied().filter(|v| *v > 0.1 * p95).collect();
    let rms = (active.iter().map(|v| v * v).sum::<f64>() / active.len().max(1) as f64).sqrt();
    if rms > 1e-9 {
        let g = (0.1 / rms) as f32;
        y.iter_mut().for_each(|v| *v *= g);
    }
    (y, base)
}

/// 没有值的帧（NaN）从两边接过来。
fn fill_gaps(x: &mut [f64]) {
    let known: Vec<usize> = (0..x.len()).filter(|&i| !x[i].is_nan()).collect();
    let Some((&first, &last)) = known.first().zip(known.last()) else {
        x.iter_mut().for_each(|v| *v = 60.0);
        return;
    };
    for i in 0..first {
        x[i] = x[first];
    }
    for i in last + 1..x.len() {
        x[i] = x[last];
    }
    for w in known.windows(2) {
        let (a, b) = (w[0], w[1]);
        for i in a + 1..b {
            x[i] = x[a] + (x[b] - x[a]) * (i - a) as f64 / (b - a) as f64;
        }
    }
}

/// 几个线程分着做一段一段的行（每行 `width` 个数）。
fn par_rows(out: &mut [f32], width: usize, f: impl Fn(usize, &mut [f32]) + Sync) {
    let rows = out.len() / width.max(1);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(rows.max(1));
    let per = rows.div_ceil(threads.max(1)).max(1);
    std::thread::scope(|s| {
        for (c, chunk) in out.chunks_mut(per * width).enumerate() {
            let f = &f;
            s.spawn(move || {
                for (r, row) in chunk.chunks_mut(width).enumerate() {
                    f(c * per + r, row);
                }
            });
        }
    });
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0.0f32; 8];
    let ((ca, ra), (cb, rb)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (x, y) in ca.iter().zip(cb) {
        for i in 0..8 {
            acc[i] += x[i] * y[i];
        }
    }
    acc.iter().sum::<f32>() + ra.iter().zip(rb).map(|(x, y)| x * y).sum::<f32>()
}

/// erf（Abramowitz & Stegun 7.1.26 的精度不够 GELU 用，这里用级数 / 连分式混合：|误差| < 1e-7）。
fn erf(x: f32) -> f32 {
    let x = f64::from(x);
    let t = 1.0 / (1.0 + 0.5 * x.abs());
    let y = 1.0
        - t * (-x * x - 1.265_512_23
            + t * (1.000_023_68
                + t * (0.374_091_96
                    + t * (0.096_784_18
                        + t * (-0.186_288_06 + t * (0.278_868_07 + t * (-1.135_203_98 + t * (1.488_515_87 + t * (-0.822_152_23 + t * 0.170_872_77)))))))))
            .exp();
    (if x >= 0.0 { y } else { -y }) as f32
}

fn gelu(x: f32) -> f32 {
    0.5 * x * (1.0 + erf(x * std::f32::consts::FRAC_1_SQRT_2))
}

/// 网络：返回每帧的包络（对数幅度，`env` 个点）和气声（对数幅度，`noise` 个带）。
fn network(m: &Model, segs: &[Seg], idx: &[i32], tv: &[f64], te: &[f64], du: &[f64], f0: &[f64]) -> (Vec<f32>, Vec<f32>) {
    let (t, c) = (idx.len(), m.width);
    // 每个字的四个类别：声母、韵母、前一个字的收尾、后一个字的声母（隔了 0.08 秒以上就不算挨着）。
    let cats: Vec<[usize; 4]> = (0..segs.len())
        .map(|k| {
            let s = &segs[k];
            let prev = (k > 0 && s.start - segs[k - 1].end < 0.08).then(|| &segs[k - 1]);
            let next = (k + 1 < segs.len() && segs[k + 1].start - s.end < 0.08).then(|| &segs[k + 1]);
            [m.ini_id(&s.ini), m.fin_id(&s.fin), prev.map_or(0, |p| m.end_id(&ending(&p.fin))), next.map_or(0, |n| m.ini_id(&n.ini))]
        })
        .collect();
    let (e_ini, e_fin, e_end, e_nxt) = (m.tensor("e_ini.weight"), m.tensor("e_fin.weight"), m.tensor("e_end.weight"), m.tensor("e_nxt.weight"));
    let (wi, bi) = (m.tensor("inp.weight"), m.tensor("inp.bias"));
    let n_in = wi.shape[1];
    // —— 输入层 ——
    let mut x = vec![0.0f32; t * c];
    par_rows(&mut x, c, |f, row| {
        let mut v = Vec::with_capacity(n_in);
        let cat = if idx[f] >= 0 { cats[idx[f] as usize] } else { [0; 4] };
        for (e, id) in [(e_ini, cat[0]), (e_fin, cat[1]), (e_end, cat[2]), (e_nxt, cat[3])] {
            let w = e.shape[1];
            v.extend_from_slice(&e.data[id * w..(id + 1) * w]);
        }
        let on = if idx[f] >= 0 { 1.0 } else { 0.0 };
        let hz = m.pitch_range.map_or(f0[f], |(lo, hi)| f0[f].clamp(lo, hi));
        let num = [
            tv[f].clamp(-0.3, 1.5) * on,
            te[f].clamp(0.0, 1.5) * on,
            du[f].clamp(0.0, 3.0) * on,
            if m.pitch_input { (hz / 220.0).log2() } else { 0.0 },
            on,
            if m.sung { 1.0 } else { 0.0 },
        ];
        v.extend(num.iter().take(m.numeric).map(|x| *x as f32));
        let tt = num[0] as f32;
        const W: [f32; 6] = [8.0, 20.0, 50.0, 120.0, 300.0, 700.0];
        v.extend(W.iter().map(|w| (tt * w).sin() * on as f32));
        v.extend(W.iter().map(|w| (tt * w).cos() * on as f32));
        for (o, r) in row.iter_mut().enumerate() {
            *r = bi.data[o] + dot(&wi.data[o * n_in..(o + 1) * n_in], &v);
        }
    });
    // —— 六个卷积块：x + c2(gelu(c1(norm(x))))，膨胀 1 2 4 1 2 4 ——
    for (b, d) in [1usize, 2, 4, 1, 2, 4].into_iter().enumerate() {
        let name = |s: &str| format!("blocks.{b}.{s}");
        let (gw, gb) = (m.tensor(&name("n.weight")), m.tensor(&name("n.bias")));
        // GroupNorm(1, c)：整段（所有帧、所有通道）一起算均值和方差。
        let mean = x.iter().map(|v| f64::from(*v)).sum::<f64>() / x.len() as f64;
        let var = x.iter().map(|v| (f64::from(*v) - mean).powi(2)).sum::<f64>() / x.len() as f64;
        let inv = 1.0 / (var + 1e-5).sqrt();
        let mut h = vec![0.0f32; t * c];
        par_rows(&mut h, c, |f, row| {
            for (o, r) in row.iter_mut().enumerate() {
                *r = ((f64::from(x[f * c + o]) - mean) * inv) as f32 * gw.data[o] + gb.data[o];
            }
        });
        // c1：核 5、膨胀 d。权重 [出, 入, 核] 重排成 [核][出][入]。
        let (w1, b1) = (m.tensor(&name("c1.weight")), m.tensor(&name("c1.bias")));
        let mut wk = vec![0.0f32; 5 * c * c];
        for o in 0..c {
            for i in 0..c {
                for k in 0..5 {
                    wk[(k * c + o) * c + i] = w1.data[(o * c + i) * 5 + k];
                }
            }
        }
        let mut y = vec![0.0f32; t * c];
        par_rows(&mut y, c, |f, row| {
            row.copy_from_slice(&b1.data);
            for k in 0..5 {
                let src = f as i64 + (k as i64 - 2) * d as i64;
                if src < 0 || src >= t as i64 {
                    continue;
                }
                let xin = &h[src as usize * c..(src as usize + 1) * c];
                for (o, r) in row.iter_mut().enumerate() {
                    *r += dot(&wk[(k * c + o) * c..(k * c + o + 1) * c], xin);
                }
            }
            row.iter_mut().for_each(|v| *v = gelu(*v));
        });
        // c2：1×1，再加回去。
        let (w2, b2) = (m.tensor(&name("c2.weight")), m.tensor(&name("c2.bias")));
        let prev = x.clone();
        par_rows(&mut x, c, |f, row| {
            let yin = &y[f * c..(f + 1) * c];
            for (o, r) in row.iter_mut().enumerate() {
                *r = prev[f * c + o] + b2.data[o] + dot(&w2.data[o * c..(o + 1) * c], yin);
            }
        });
    }
    // —— 双向 GRU ——
    let hsz = c / 2;
    let run = |suffix: &str, reverse: bool| -> Vec<f32> {
        let (wih, whh) = (m.tensor(&format!("gru.weight_ih_l0{suffix}")), m.tensor(&format!("gru.weight_hh_l0{suffix}")));
        let (bih, bhh) = (m.tensor(&format!("gru.bias_ih_l0{suffix}")), m.tensor(&format!("gru.bias_hh_l0{suffix}")));
        let mut out = vec![0.0f32; t * hsz];
        let mut h = vec![0.0f32; hsz];
        let (mut gi, mut gh) = (vec![0.0f32; 3 * hsz], vec![0.0f32; 3 * hsz]);
        let sig = |v: f32| 1.0 / (1.0 + (-v).exp());
        for step in 0..t {
            let f = if reverse { t - 1 - step } else { step };
            let xin = &x[f * c..(f + 1) * c];
            for g in 0..3 * hsz {
                gi[g] = bih.data[g] + dot(&wih.data[g * c..(g + 1) * c], xin);
                gh[g] = bhh.data[g] + dot(&whh.data[g * hsz..(g + 1) * hsz], &h);
            }
            for j in 0..hsz {
                let r = sig(gi[j] + gh[j]);
                let z = sig(gi[hsz + j] + gh[hsz + j]);
                let n = (gi[2 * hsz + j] + r * gh[2 * hsz + j]).tanh();
                h[j] = (1.0 - z) * n + z * h[j];
            }
            out[f * hsz..(f + 1) * hsz].copy_from_slice(&h);
        }
        out
    };
    let (fwd, bwd) = std::thread::scope(|s| {
        let a = s.spawn(|| run("", false));
        let b = s.spawn(|| run("_reverse", true));
        (a.join().unwrap(), b.join().unwrap())
    });
    // —— 两个输出头 ——
    let head = |name: &str, n: usize| -> Vec<f32> {
        let (w, b) = (m.tensor(&format!("{name}.weight")), m.tensor(&format!("{name}.bias")));
        let mut out = vec![0.0f32; t * n];
        par_rows(&mut out, n, |f, row| {
            let (a, bb) = (&fwd[f * hsz..(f + 1) * hsz], &bwd[f * hsz..(f + 1) * hsz]);
            for (o, r) in row.iter_mut().enumerate() {
                *r = b.data[o] + dot(&w.data[o * c..o * c + hsz], a) + dot(&w.data[o * c + hsz..(o + 1) * c], bb);
            }
        });
        out
    };
    (head("env", m.env), head("noise", m.noise))
}

/// 原位的复数 FFT（长度是 2 的幂）。`inverse` 不除以 n。
pub(crate) fn fft(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = 2.0 * PI / len as f64 * if inverse { 1.0 } else { -1.0 };
        let (wr, wi) = (ang.cos(), ang.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0, 0.0);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let (xr, xi) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - xr;
                im[b] = im[a] - xi;
                re[a] += xr;
                im[a] += xi;
                (cr, ci) = (cr * wr - ci * wi, cr * wi + ci * wr);
            }
        }
        len <<= 1;
    }
}

/// 泛音：每个泛音的音量到包络上查（比录过的最低音还低的地方照最低那个音的值），相位照最小相位排；帧之间连直线。
fn harmonics(m: &Model, env: &[f32], f0: &[f64], n: usize) -> Vec<f32> {
    let (t, ne, kmax, hop) = (f0.len(), m.env, m.harmonics, m.hop);
    let nyq = m.sr / 2.0;
    let warp_max = (nyq / m.env_break).ln_1p();
    let at_env = |hz: f64| ((hz.max(m.lowest_hz) / m.env_break).ln_1p() / warp_max * (ne - 1) as f64).clamp(0.0, (ne - 1) as f64 - 1e-4);
    // 每帧：各泛音的幅度和（最小相位的）相位。
    const M: usize = 1024;
    let bins: Vec<(usize, f64)> = (0..=M / 2)
        .map(|b| {
            let p = at_env(nyq * b as f64 / (M / 2) as f64);
            (p as usize, p.fract())
        })
        .collect();
    let mut amp = vec![0.0f32; t * kmax];
    let mut phs = vec![0.0f32; t * kmax];
    let per = t.div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get())).max(1);
    std::thread::scope(|s| {
        for (c, (ac, pc)) in amp.chunks_mut(per * kmax).zip(phs.chunks_mut(per * kmax)).enumerate() {
            let bins = &bins;
            let at_env = &at_env;
            s.spawn(move || {
                let (mut re, mut im) = (vec![0.0f64; M], vec![0.0f64; M]);
                let mut ph = vec![0.0f64; M / 2 + 1];
                for (r, (arow, prow)) in ac.chunks_mut(kmax).zip(pc.chunks_mut(kmax)).enumerate() {
                    let f = c * per + r;
                    let e = &env[f * ne..(f + 1) * ne];
                    // 对数幅度谱（513 点）→ 倒谱 → 折叠 → 最小相位。
                    for (b, (i0, w)) in bins.iter().enumerate() {
                        let v = f64::from(e[*i0]) * (1.0 - w) + f64::from(e[i0 + 1]) * w;
                        re[b] = v;
                        if b > 0 && b < M / 2 {
                            re[M - b] = v;
                        }
                    }
                    im.iter_mut().for_each(|v| *v = 0.0);
                    fft(&mut re, &mut im, true);
                    for i in 0..M {
                        let fold = if i == 0 || i == M / 2 {
                            1.0
                        } else if i < M / 2 {
                            2.0
                        } else {
                            0.0
                        };
                        re[i] = re[i] / M as f64 * fold;
                        im[i] = 0.0;
                    }
                    fft(&mut re, &mut im, false);
                    ph.copy_from_slice(&im[..=M / 2]);
                    for k in 0..kmax {
                        let fk = f0[f] * (k + 1) as f64;
                        if fk >= nyq - 200.0 {
                            break;
                        }
                        let p = at_env(fk);
                        let (i0, w) = (p as usize, p.fract());
                        arow[k] = (f64::from(e[i0]) * (1.0 - w) + f64::from(e[i0 + 1]) * w).exp() as f32;
                        let hp = (fk / nyq * (M / 2) as f64).clamp(0.0, (M / 2) as f64 - 1e-3);
                        let (h0, hw) = (hp as usize, hp.fract());
                        prow[k] = (ph[h0] * (1.0 - hw) + ph[(h0 + 1).min(M / 2)] * hw) as f32;
                    }
                }
            });
        }
    });
    // 相位：音高逐样本（帧之间连直线）累加。
    let at_frame = |j: usize| {
        let pos = ((j as f64 + 0.5) / hop as f64 - 0.5).clamp(0.0, (t - 1) as f64);
        (pos as usize, pos.fract())
    };
    let mut cycles = vec![0.0f64; n];
    let mut acc = 0.0f64;
    for (j, c) in cycles.iter_mut().enumerate() {
        let (i0, w) = at_frame(j);
        let f = f0[i0] * (1.0 - w) + f0[(i0 + 1).min(t - 1)] * w;
        acc += f / m.sr;
        acc -= acc.floor();
        *c = acc;
    }
    let mut y = vec![0.0f32; n];
    let per = n.div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get())).max(1);
    std::thread::scope(|s| {
        for (c, chunk) in y.chunks_mut(per).enumerate() {
            let (amp, phs, cycles) = (&amp, &phs, &cycles);
            s.spawn(move || {
                for (r, out) in chunk.iter_mut().enumerate() {
                    let j = c * per + r;
                    let (i0, w) = at_frame(j);
                    let i1 = (i0 + 1).min(t - 1);
                    let (a0, a1) = (&amp[i0 * kmax..(i0 + 1) * kmax], &amp[i1 * kmax..(i1 + 1) * kmax]);
                    let (p0, p1) = (&phs[i0 * kmax..(i0 + 1) * kmax], &phs[i1 * kmax..(i1 + 1) * kmax]);
                    let (w0, w1) = ((1.0 - w) as f32, w as f32);
                    let base = 2.0 * PI * cycles[j];
                    let mut sum = 0.0f32;
                    for k in 0..kmax {
                        let a = a0[k] * w0 + a1[k] * w1;
                        if a == 0.0 {
                            if a0[k] == 0.0 && a1[k] == 0.0 && k > 0 && a0[k - 1] == 0.0 && a1[k - 1] == 0.0 {
                                break;
                            }
                            continue;
                        }
                        let p = f64::from(p0[k] * w0 + p1[k] * w1);
                        sum += a * (base * (k + 1) as f64 + p).sin() as f32;
                    }
                    *out = sum;
                }
            });
        }
    });
    y
}

/// 气声：白噪声在频域里按带乘上增益（窗 `nfft`、每帧 `hop`，重叠相加）。
fn filtered_noise(m: &Model, noise: &[f32], t: usize, n: usize, seed: u64) -> Vec<f32> {
    let (nfft, hop, nb) = (m.nfft, m.hop, m.noise);
    let mel = |f: f64| 2595.0 * (1.0 + f / 700.0).log10();
    let mel_max = mel(m.sr / 2.0);
    let bins: Vec<(usize, f64)> = (0..=nfft / 2)
        .map(|b| {
            let p = (mel(m.sr / 2.0 * b as f64 / (nfft / 2) as f64) / mel_max * (nb - 1) as f64).clamp(0.0, (nb - 1) as f64 - 1e-4);
            (p as usize, p.fract())
        })
        .collect();
    let win: Vec<f64> = (0..nfft).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / nfft as f64).cos()).collect();
    let mut rng = Rng(seed ^ 0x004E_4F49_5345);
    let pad = nfft / 2;
    let white: Vec<f64> = (0..n + 2 * pad).map(|_| rng.uniform() * 2.0 - 1.0).collect();
    let frames = n / hop + 1;
    let (mut out, mut norm) = (vec![0.0f64; n + 2 * pad], vec![0.0f64; n + 2 * pad]);
    let (mut re, mut im) = (vec![0.0f64; nfft], vec![0.0f64; nfft]);
    for fr in 0..frames {
        // 这一帧的增益：网络的帧（t 个）到这里的帧（frames 个），连直线。
        let pos = ((fr as f64 + 0.5) * t as f64 / frames as f64 - 0.5).clamp(0.0, (t - 1) as f64);
        let (i0, w) = (pos as usize, pos.fract());
        let i1 = (i0 + 1).min(t - 1);
        let gain = |b: usize| f64::from(noise[i0 * nb + b]).exp() * (1.0 - w) + f64::from(noise[i1 * nb + b]).exp() * w;
        let at = fr * hop;
        for i in 0..nfft {
            re[i] = white[at + i] * win[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im, false);
        for (b, (b0, bw)) in bins.iter().enumerate() {
            let g = gain(*b0) * (1.0 - bw) + gain(b0 + 1) * bw;
            re[b] *= g;
            im[b] *= g;
            if b > 0 && b < nfft / 2 {
                re[nfft - b] *= g;
                im[nfft - b] *= g;
            }
        }
        fft(&mut re, &mut im, true);
        for i in 0..nfft {
            out[at + i] += re[i] / nfft as f64 * win[i];
            norm[at + i] += win[i] * win[i];
        }
    }
    (0..n).map(|i| (out[i + pad] / norm[i + pad].max(1e-8)) as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_round_trip_and_minimum_phase_of_a_flat_spectrum() {
        let (mut re, mut im) = ((0..64).map(|i| (i as f64 * 0.37).sin()).collect::<Vec<_>>(), vec![0.0; 64]);
        let orig = re.clone();
        fft(&mut re, &mut im, false);
        fft(&mut re, &mut im, true);
        assert!(re.iter().zip(&orig).all(|(a, b)| (a / 64.0 - b).abs() < 1e-12));
    }

    #[test]
    fn numpy_helpers() {
        assert!(hanning(5).iter().zip([0.0, 0.5, 1.0, 0.5, 0.0]).all(|(a, b)| (a - b).abs() < 1e-12));
        // np.convolve([1,2,3,4,5], [1,1,1]/3, "same") = [1, 2, 3, 4, 3]
        let y = conv_same(&[1.0, 2.0, 3.0, 4.0, 5.0], &[1.0 / 3.0; 3]);
        assert!(y.iter().zip([1.0, 2.0, 3.0, 4.0, 3.0]).all(|(a, b)| (a - b).abs() < 1e-12));
        let mut x = [f64::NAN, 1.0, f64::NAN, f64::NAN, 4.0, f64::NAN];
        fill_gaps(&mut x);
        assert_eq!(x, [1.0, 1.0, 2.0, 3.0, 4.0, 4.0]);
        assert!((erf(0.5) - 0.520_499_9).abs() < 1e-6 && (gelu(1.0) - 0.841_344_7).abs() < 1e-6);
    }

    /// 一个很小的假模型（宽 8，权重是固定的小数）：整条路走得通、出来的是有限的数、没唱的地方没有声音。
    fn tiny() -> Model {
        let (c, env, noise) = (8usize, 30usize, 64usize);
        let mut t = HashMap::new();
        let mut k = 0u32;
        let mut put = |name: &str, shape: &[usize], scale: f32| {
            let n: usize = shape.iter().product();
            let data = (0..n)
                .map(|_| {
                    k = k.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((k >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * scale
                })
                .collect();
            t.insert(name.to_string(), Tensor { shape: shape.to_vec(), data });
        };
        put("e_ini.weight", &[26, 16], 0.5);
        put("e_fin.weight", &[5, 32], 0.5);
        put("e_end.weight", &[12, 6], 0.5);
        put("e_nxt.weight", &[26, 8], 0.5);
        put("inp.weight", &[c, 80], 0.3);
        put("inp.bias", &[c], 0.1);
        for b in 0..6 {
            put(&format!("blocks.{b}.c1.weight"), &[c, c, 5], 0.3);
            put(&format!("blocks.{b}.c1.bias"), &[c], 0.1);
            put(&format!("blocks.{b}.c2.weight"), &[c, c, 1], 0.3);
            put(&format!("blocks.{b}.c2.bias"), &[c], 0.1);
            put(&format!("blocks.{b}.n.weight"), &[c], 1.0);
            put(&format!("blocks.{b}.n.bias"), &[c], 0.1);
        }
        for sfx in ["", "_reverse"] {
            put(&format!("gru.weight_ih_l0{sfx}"), &[3 * c / 2, c], 0.5);
            put(&format!("gru.weight_hh_l0{sfx}"), &[3 * c / 2, c / 2], 0.5);
            put(&format!("gru.bias_ih_l0{sfx}"), &[3 * c / 2], 0.1);
            put(&format!("gru.bias_hh_l0{sfx}"), &[3 * c / 2], 0.1);
        }
        put("env.weight", &[env, c], 1.0);
        put("env.bias", &[env], 0.1);
        put("noise.weight", &[noise, c], 1.0);
        put("noise.bias", &[noise], 0.1);
        let words = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let mut initials = vec![String::new()];
        initials.extend(words("b p m f d t n l g k h j q x zh ch sh r z c s y w"));
        Model {
            sr: 32000.0,
            hop: 160,
            env,
            noise,
            harmonics: 110,
            nfft: 512,
            env_break: 2000.0,
            width: c,
            numeric: 6,
            initials,
            finals: words("<sil> a i ang ou"),
            ends: vec![String::new(), "a".into(), "o".into(), "e".into(), "i".into(), "u".into(), "ü".into(), "n".into(), "ng".into(), "r".into()],
            pitch_input: true,
            pitch_range: Some((130.0, 330.0)),
            lowest_hz: 135.0,
            lead: HashMap::from([("sh".to_string(), 0.14), ("m".to_string(), 0.07)]),
            style: None,
            sung: false,
            t,
        }
    }

    #[test]
    fn sings_through_with_a_tiny_model() {
        let m = tiny();
        assert_eq!(m.split("shuang"), ("sh".into(), "uang".into()));
        assert_eq!((m.fin_id("ang"), m.fin_id("uang"), m.fin_id("ai")), (3, 3, 2), "an unseen final borrows one with the same ending");
        let syl = vec![
            Syllable { lyric: "ma".into(), start: 2.0, length: 0.4, pitches: vec![(0.0, 60.0)], text: String::new() },
            Syllable { lyric: "shou".into(), start: 2.4, length: 0.9, pitches: vec![(0.0, 62.0), (0.5, 64.0)], text: String::new() },
        ];
        let (y, t0) = sing(&m, &syl, &Params::default(), 1);
        assert!((t0 - 1.5).abs() < 1e-9 && y.len() == ((0.5 + 1.3 + 0.6) * 200.0) as usize * 160);
        assert!(y.iter().all(|v| v.is_finite()));
        let again = sing(&m, &syl, &Params::default(), 1).0;
        assert!(y == again, "the same seed sings the same samples");
        let plain = sing(&m, &syl, &Params { wobble: 0.0, breath: 0.0, ..Params::default() }, 1).0;
        assert!(plain != y);
    }

    #[test]
    fn spec_and_lyrics() {
        assert!(is_yssinger(" yssinger:cloudbeer") && !is_yssinger("ysvocal:cloudbeer"));
        assert!(is_pinyin("zhuang") && is_pinyin("lü") && !is_pinyin("+") && !is_pinyin("Hello") && !is_pinyin("か"));
        assert_eq!((ending("iang"), ending("an"), ending("ao"), ending("")), ("ng".into(), "n".into(), "o".into(), String::new()));
    }
}
