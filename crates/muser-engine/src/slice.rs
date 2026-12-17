//! 采样切片：一段录音（一个鼓 loop、一句人声、一段旋律）切成一片一片，每片一个键，重新排着弹
//!（`yinse:slice/<作者>/<名字>`，文件 `format: "muser-yinse-slice"`，录音就在文件旁边）。
//!
//! - 切法（[`cut`]）：照鼓点切（量每一小段的能量突然升起的地方），或者等分；录音是几拍由人说，或者照长度猜。
//! - 弹（[`Slicer`]）：第 `first_key + i` 个键放第 i 片。默认整片放完（`hold` 关），新的一片掐掉上一片（`choke`）。
//!   工程的速度和录音的不一样时：默认各片只是换了位置（原样放，快了被下一片掐掉、慢了后面空着——切片本来的玩法）；
//!   `stretch` 打开就把每一片拉长 / 压短到正好一样多的拍子，音高不变（重叠相加，找最像的接口——适合人声和旋律，鼓会有点糊）。
//!   `pitch`（半音）整个移调（放快 / 放慢）。
//! - 第 `first_key − 1` 个键放整段录音。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use manguebyte::prelude::{AudioBuffer, NoteRef, ProcessSpec};
use muser_core::InstrumentParams;
use serde::{Deserialize, Serialize};

use crate::instrument::Playable;

pub const FORMAT: &str = "muser-yinse-slice";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SliceFile {
    pub format: String,
    #[serde(default)]
    pub version: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub zh: String,
    #[serde(default)]
    pub description: String,
    /// 录音（相对这个文件）。
    pub audio: String,
    /// 整段录音是几拍（它原来的速度 = 拍数 ÷ 长度）。
    pub beats: f64,
    /// 每一片从第几秒起（最后一片到录音结尾）。
    pub slices: Vec<f64>,
    /// 第一片在哪个键上（默认 36 = C2）。
    #[serde(default = "c2")]
    pub first_key: u8,
    #[serde(default)]
    pub level_db: f64,
    /// 录音从哪来的、什么许可（自己留着看；库的规矩见 muser-yinse）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

fn c2() -> u8 {
    36
}

/// 读好的一套切片：录音在内存里（原来的采样率）。
pub struct Loaded {
    pub file: SliceFile,
    pub path: PathBuf,
    audio: [Vec<f32>; 2],
    sr: f64,
    /// 每一片的起止（帧）。
    bounds: Vec<(usize, usize)>,
    deps: Vec<(PathBuf, String)>,
}

fn stamp(path: &Path) -> String {
    std::fs::metadata(path).ok().map_or_else(|| "missing".into(), |m| format!("{}:{:?}", m.len(), m.modified().ok()))
}

pub fn is_slice(path: &str) -> bool {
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
        if let Some(l) = cache.get_or_insert_with(HashMap::new).get(&path).filter(|l| l.deps.iter().all(|(p, s)| stamp(p) == *s)) {
            return Ok(l);
        }
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read yinse slices '{}': {e}", path.display()))?;
    let file: SliceFile = serde_json::from_str(&text).map_err(|e| format!("'{}' is not a yinse slice file: {e}", path.display()))?;
    if file.format != FORMAT {
        return Err(format!("'{}' is not a yinse slice file (format {FORMAT})", path.display()));
    }
    let wav = path.parent().unwrap_or(Path::new(".")).join(&file.audio);
    let f = manguebyte::formats::read_file(&wav).map_err(|e| format!("'{}': its recording '{}': {e}", path.display(), wav.display()))?;
    let n = f.buffer.num_frames();
    let sr = f64::from(f.sample_rate);
    let ch = |c: usize| f.buffer.channel(c.min(f.buffer.num_channels().saturating_sub(1))).to_vec();
    if n == 0 || f.buffer.num_channels() == 0 || file.slices.is_empty() || file.slices.len() > 128 || !(file.beats > 0.0) {
        return Err(format!("'{}': needs a recording, 1 to 128 slices and its length in beats", path.display()));
    }
    if file.slices.windows(2).any(|w| w[1] <= w[0]) || file.slices[0] < 0.0 {
        return Err(format!("'{}': slices are the start of each slice in seconds, rising", path.display()));
    }
    let starts: Vec<usize> = file.slices.iter().map(|s| ((s * sr) as usize).min(n)).collect();
    let bounds = starts.iter().enumerate().map(|(i, s)| (*s, starts.get(i + 1).copied().unwrap_or(n))).collect();
    let loaded: &'static Loaded = Box::leak(Box::new(Loaded {
        audio: [ch(0), ch(1)],
        sr,
        bounds,
        deps: vec![(path.clone(), stamp(&path)), (wav.clone(), stamp(&wav))],
        path: path.clone(),
        file,
    }));
    CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(path, loaded);
    Ok(loaded)
}

pub fn version(path: &str) -> String {
    load(path).map_or_else(|e| e, |l| l.deps.iter().map(|(p, _)| stamp(p)).collect::<Vec<_>>().join(";"))
}

impl Loaded {
    /// 录音原来的速度。
    pub fn bpm(&self) -> f64 {
        self.file.beats * 60.0 / (self.audio[0].len() as f64 / self.sr)
    }
    pub fn seconds(&self) -> f64 {
        self.audio[0].len() as f64 / self.sr
    }
    pub fn range(&self) -> (u8, u8) {
        (self.file.first_key.saturating_sub(1), (usize::from(self.file.first_key) + self.file.slices.len() - 1).min(127) as u8)
    }
    pub fn summary(&self) -> String {
        format!(
            "{} slices of a {:.2} s recording ({} beats at {:.1} bpm), keys {} - {}",
            self.bounds.len(),
            self.seconds(),
            self.file.beats,
            self.bpm(),
            self.file.first_key,
            self.range().1
        )
    }
}

/// 弹的时候能调的。
#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// 拉长 / 压短到工程的速度（音高不变）。
    pub stretch: bool,
    /// 移调（半音）。
    pub pitch: f64,
    /// 按多久响多久（关着就是整片放完）。
    pub hold: bool,
    /// 新的一片掐掉上一片。
    pub choke: bool,
    pub reverse: bool,
    /// 每片开头、结尾各淡多少毫秒。
    pub fade_ms: f64,
    pub level_db: f64,
}

impl Default for Params {
    fn default() -> Self {
        Self { stretch: false, pitch: 0.0, hold: false, choke: true, reverse: false, fade_ms: 3.0, level_db: 0.0 }
    }
}

pub const PARAMS: &[(&str, f64, f64, &str)] = &[
    (
        "stretch",
        0.0,
        1.0,
        "1: every slice is stretched to the project's tempo, pitch unchanged (voices, melodies); 0: slices play as recorded and only their places change",
    ),
    ("pitch", -24.0, 24.0, "Transpose in semitones (plays faster / slower)"),
    ("hold", 0.0, 1.0, "1: a slice sounds as long as its note; 0: every slice plays to its end"),
    ("choke", 0.0, 1.0, "1: a new slice cuts the one before"),
    ("reverse", 0.0, 1.0, "1: slices play backwards"),
    ("fade_ms", 0.0, 200.0, "Fade at the start and the end of every slice, milliseconds"),
    ("level_db", -24.0, 12.0, "Level"),
];

impl Params {
    pub fn apply(&mut self, params: &InstrumentParams) -> Result<(), String> {
        for (k, v) in params {
            if k.starts_with('@') {
                continue;
            }
            let (_, lo, hi, _) = PARAMS
                .iter()
                .find(|p| p.0 == k)
                .ok_or_else(|| format!("unknown parameter '{k}' of a slice instrument ({})", PARAMS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")))?;
            let x = v.as_f64().or_else(|| v.as_bool().map(f64::from)).ok_or_else(|| format!("{k}: a number"))?;
            if !(*lo..=*hi).contains(&x) {
                return Err(format!("{k}: {x} is outside {lo} … {hi}"));
            }
            self.set(k, x);
        }
        Ok(())
    }
    fn set(&mut self, name: &str, x: f64) {
        match name {
            "stretch" => self.stretch = x >= 0.5,
            "pitch" => self.pitch = x,
            "hold" => self.hold = x >= 0.5,
            "choke" => self.choke = x >= 0.5,
            "reverse" => self.reverse = x >= 0.5,
            "fade_ms" => self.fade_ms = x,
            "level_db" => self.level_db = x,
            _ => {}
        }
    }
    pub fn value(&self, name: &str) -> Option<(f64, f64, f64)> {
        let (_, lo, hi, _) = PARAMS.iter().find(|p| p.0 == name)?;
        let v = match name {
            "stretch" => f64::from(self.stretch),
            "pitch" => self.pitch,
            "hold" => f64::from(self.hold),
            "choke" => f64::from(self.choke),
            "reverse" => f64::from(self.reverse),
            "fade_ms" => self.fade_ms,
            _ => self.level_db,
        };
        Some((v, *lo, *hi))
    }
}

/// 把一段声音拉长 / 压短到 `ratio` 倍长，音高不变：一窗一窗重叠着接，每个接口在附近找和上一窗最像的地方（WSOLA）。
pub fn stretch(x: &[f32], ratio: f64, sr: f64) -> Vec<f32> {
    let n = x.len();
    if n < 64 || (ratio - 1.0).abs() < 1e-3 {
        return x.to_vec();
    }
    let win = (((0.04 * sr) as usize) & !1).clamp(64, n);
    let hop_out = win / 2;
    let hop_in = hop_out as f64 / ratio;
    let search = ((0.012 * sr) as usize).min(win / 2);
    let out_len = (n as f64 * ratio) as usize;
    let mut out = vec![0f32; out_len + win];
    let mut norm = vec![0f32; out_len + win];
    let hann: Vec<f32> = (0..win).map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / win as f64).cos()) as f32).collect();
    // 上一窗后半段接下去"本来该是"的样子：下一窗要和它最像
    let mut expect: Option<usize> = None;
    let mut k = 0usize;
    loop {
        let at_out = k * hop_out;
        if at_out >= out_len {
            break;
        }
        let ideal = (k as f64 * hop_in) as usize;
        let mut from = ideal.min(n.saturating_sub(1));
        if let Some(e) = expect.filter(|e| *e + hop_out <= n) {
            let (lo, hi) = (ideal.saturating_sub(search), (ideal + search).min(n.saturating_sub(hop_out)));
            let mut best = f32::MIN;
            let mut c = lo;
            while c <= hi {
                // 隔几个样本比一次就够了
                let score: f32 = (0..hop_out).step_by(4).map(|i| x[c + i] * x[e + i]).sum();
                if score > best {
                    (best, from) = (score, c);
                }
                c += 2;
            }
        }
        for i in 0..win {
            let s = x.get(from + i).copied().unwrap_or(0.0);
            out[at_out + i] += s * hann[i];
            norm[at_out + i] += hann[i];
        }
        expect = Some(from + hop_out);
        k += 1;
    }
    out.truncate(out_len);
    for (o, w) in out.iter_mut().zip(&norm) {
        if *w > 1e-3 {
            *o /= w;
        }
    }
    out
}

struct Voice {
    /// 这一片的声音（已经拉过、倒过），两个声道。
    data: Arc<[Vec<f32>; 2]>,
    /// 读到哪了（可以带小数）、每个输出样本走多少。
    at: f64,
    step: f64,
    gain: f32,
    key: u8,
    /// 松开以后还剩多少帧（淡出）；None = 还按着或者不管松开。
    releasing: Option<usize>,
    fade: usize,
    age: usize,
}

pub struct Slicer {
    loaded: &'static Loaded,
    params: Params,
    sr: f64,
    bpm: f64,
    voices: Vec<Voice>,
    /// 拉好的片（片号、速度、倒不倒）→ 声音。
    made: HashMap<(usize, u64, bool), Arc<[Vec<f32>; 2]>>,
}

impl Slicer {
    pub fn new(loaded: &'static Loaded, params: Params) -> Self {
        Self { loaded, params, sr: 48_000.0, bpm: loaded.bpm(), voices: Vec::new(), made: HashMap::new() }
    }

    /// 第 i 片（`usize::MAX` = 整段）现在该放的声音。
    fn slice(&mut self, i: usize) -> Arc<[Vec<f32>; 2]> {
        let l = self.loaded;
        let ratio = if self.params.stretch { l.bpm() / self.bpm } else { 1.0 };
        let key = (i, (ratio * 1e6) as u64, self.params.reverse);
        if let Some(d) = self.made.get(&key) {
            return d.clone();
        }
        let (a, b) = if i == usize::MAX { (0, l.audio[0].len()) } else { l.bounds[i] };
        let mut data = [l.audio[0][a..b].to_vec(), l.audio[1][a..b].to_vec()];
        if (ratio - 1.0).abs() > 1e-3 {
            data = [stretch(&data[0], ratio, l.sr), stretch(&data[1], ratio, l.sr)];
        }
        if self.params.reverse {
            data.iter_mut().for_each(|d| d.reverse());
        }
        let data = Arc::new(data);
        self.made.insert(key, data.clone());
        data
    }
}

impl Playable for Slicer {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        self.voices.clear();
    }

    fn set_tempo(&mut self, bpm: f64) {
        if bpm > 0.0 {
            self.bpm = bpm;
        }
    }

    fn note_on(&mut self, note: NoteRef, velocity: f32, _accent: bool) {
        let first = self.loaded.file.first_key;
        let i = if note.key + 1 == first {
            usize::MAX
        } else if note.key >= first && usize::from(note.key - first) < self.loaded.bounds.len() {
            usize::from(note.key - first)
        } else {
            return;
        };
        let fade = ((self.params.fade_ms / 1000.0 * self.sr) as usize).max(8);
        if self.params.choke {
            // 上一片很快地淡掉（不是一刀切）
            for v in &mut self.voices {
                if v.releasing.is_none() {
                    v.releasing = Some(fade.min(256));
                    v.fade = fade.min(256);
                }
            }
        }
        let data = self.slice(i);
        let step = self.loaded.sr / self.sr * 2f64.powf(self.params.pitch / 12.0);
        let gain = 10f32.powf((self.loaded.file.level_db + self.params.level_db) as f32 / 20.0) * (0.35 + 0.65 * velocity.clamp(0.0, 1.0));
        self.voices.push(Voice { data, at: 0.0, step, gain, key: note.key, releasing: None, fade, age: 0 });
        if self.voices.len() > 32 {
            self.voices.remove(0);
        }
    }

    fn note_off(&mut self, note: NoteRef, _velocity: f32) {
        if !self.params.hold {
            return;
        }
        for v in &mut self.voices {
            if v.key == note.key && v.releasing.is_none() {
                v.releasing = Some(v.fade);
            }
        }
    }

    fn set_param(&mut self, name: &str, value: f64) {
        self.params.set(name, value);
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let frames = buffer.num_frames();
        for c in 0..buffer.num_channels() {
            buffer.channel_mut(c).iter_mut().for_each(|v| *v = 0.0);
        }
        let stereo = buffer.num_channels() > 1;
        for v in &mut self.voices {
            let n = v.data[0].len();
            for j in 0..frames {
                let i = v.at as usize;
                if i + 1 >= n {
                    v.releasing = Some(0);
                    break;
                }
                let f = (v.at - i as f64) as f32;
                // 开头淡入、结尾淡出、松开 / 被掐以后淡出
                let left = ((n - i) as f64 / v.step) as usize;
                // 开头只淡不到一毫秒（去掉咔哒声就够了——再长就把鼓点的头吃掉了）
                // 放到头的那一头也一样短：下一片正好从这里接上，两头一淡出一淡入，合起来和原来一样
                let mut g = v.gain * (v.age as f32 / 32.0).min(1.0) * (left as f32 / 32.0).min(1.0);
                if let Some(r) = &mut v.releasing {
                    g *= *r as f32 / v.fade.max(1) as f32;
                    if *r == 0 {
                        break;
                    }
                    *r -= 1;
                }
                let l = v.data[0][i] * (1.0 - f) + v.data[0][i + 1] * f;
                let r = v.data[1][i] * (1.0 - f) + v.data[1][i + 1] * f;
                buffer.channel_mut(0)[j] += l * g;
                if stereo {
                    buffer.channel_mut(1)[j] += r * g;
                }
                v.at += v.step;
                v.age += 1;
            }
        }
        self.voices.retain(|v| v.releasing != Some(0));
    }
}

// —— 切 ——

/// 切出来的结果。
#[derive(Debug, Clone, Serialize)]
pub struct Cut {
    pub seconds: f64,
    pub beats: f64,
    pub bpm: f64,
    /// 拍数是不是猜的（人没说）。
    pub guessed: bool,
    pub slices: Vec<f64>,
    /// 每一片在第几拍上（照录音原来的速度）。
    pub at_beats: Vec<f64>,
}

/// 照长度猜一段 loop 是几拍：4、8、16、32 拍里速度落在 70…180 之间、离 110 最近的那个。
pub fn guess_beats(seconds: f64) -> f64 {
    [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0]
        .into_iter()
        .filter(|b| (70.0..=180.0).contains(&(b * 60.0 / seconds)))
        .min_by(|a, b| ((a * 60.0 / seconds).ln() - 110f64.ln()).abs().total_cmp(&((b * 60.0 / seconds).ln() - 110f64.ln()).abs()))
        .unwrap_or_else(|| (seconds * 110.0 / 60.0).round().max(1.0))
}

/// 量一段单声道的声音哪里有新的一下（鼓点、字头）：每 5.8 毫秒看一次各个频带的能量比刚才涨了多少，
/// 涨得比周围明显多的地方算一下；两下之间至少隔 `gap` 秒。`sensitivity` 0…1，大了切得碎。返回秒。
pub fn onsets(x: &[f32], sr: f64, sensitivity: f64, gap: f64) -> Vec<f64> {
    const N: usize = 1024;
    const HOP: usize = 256;
    if x.len() < N * 2 {
        return vec![0.0];
    }
    let win: Vec<f64> = (0..N).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N as f64).cos()).collect();
    // 八个频带（每个倍频程一个，从 60 Hz 起）：低鼓和镲各有各的带，不互相盖住
    let band = |k: usize| -> usize {
        let f = k as f64 * sr / N as f64;
        ((f / 60.0).max(1.0).log2().floor() as usize).min(7)
    };
    let frames = (x.len() - N) / HOP + 1;
    let mut prev = [0f64; 8];
    let mut flux = vec![0f64; frames];
    let (mut re, mut im) = (vec![0f64; N], vec![0f64; N]);
    for (t, fl) in flux.iter_mut().enumerate() {
        for i in 0..N {
            re[i] = f64::from(x[t * HOP + i]) * win[i];
            im[i] = 0.0;
        }
        crate::yssinger::fft(&mut re, &mut im, false);
        let mut e = [0f64; 8];
        for k in 1..N / 2 {
            e[band(k)] += re[k] * re[k] + im[k] * im[k];
        }
        for b in 0..8 {
            let v = (1.0 + 1000.0 * e[b]).ln();
            *fl += (v - prev[b]).max(0.0);
            prev[b] = v;
        }
    }
    flux[0] = 0.0;
    // 比前后半秒里的中位数高出一截、又是附近最高的
    let half = (0.5 * sr / HOP as f64) as usize;
    let top = flux.iter().copied().fold(0.0, f64::max).max(1e-9);
    let need = 0.02 + 0.30 * (1.0 - sensitivity.clamp(0.0, 1.0));
    let min_gap = ((gap * sr / HOP as f64) as usize).max(1);
    let mut out = vec![0.0];
    let mut last = 0usize;
    for t in 1..frames.saturating_sub(1) {
        let (a, b) = (t.saturating_sub(half), (t + half).min(frames));
        let mut around: Vec<f64> = flux[a..b].to_vec();
        around.sort_by(f64::total_cmp);
        let median = around[around.len() / 2];
        let peak = flux[t] >= flux[t - 1] && flux[t] > flux[t + 1] && (t.saturating_sub(2)..(t + 3).min(frames)).all(|j| flux[j] <= flux[t]);
        if peak && flux[t] - median > need * top && t - last >= min_gap && t * HOP > (0.03 * sr) as usize {
            // 这一帧比上一帧多看到的是窗尾新进来的那一小段：这一下就起在那附近。
            // 在那一段里找"后面 1.5 毫秒比前面 1.5 毫秒响得最多"的地方
            let w = ((0.0015 * sr) as usize).max(8);
            let (from, to) = ((t * HOP + N).saturating_sub(3 * HOP).max(w), (t * HOP + N).min(x.len().saturating_sub(w)));
            let energy = |a: usize, b: usize| x[a..b].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
            let quiet = (from..to)
                .step_by(4)
                .max_by(|p, q| (energy(*p, *p + w) / (energy(*p - w, *p) + 1e-7)).total_cmp(&(energy(*q, *q + w) / (energy(*q - w, *q) + 1e-7))))
                .unwrap_or(from);
            out.push(quiet as f64 / sr);
            last = t;
        }
    }
    out
}

/// 切一段录音。`slices`：等分成几片（None = 照鼓点切）；`beats`：整段是几拍（None = 猜）。
pub fn cut(x: &[f32], sr: f64, slices: Option<usize>, beats: Option<f64>, sensitivity: f64) -> Cut {
    let seconds = x.len() as f64 / sr;
    let (beats, guessed) = beats.map_or((guess_beats(seconds), true), |b| (b, false));
    let starts: Vec<f64> = match slices {
        Some(n) => (0..n.clamp(1, 128)).map(|i| seconds * i as f64 / n.clamp(1, 128) as f64).collect(),
        None => {
            let mut s = onsets(x, sr, sensitivity, 0.06);
            s.truncate(128);
            s
        }
    };
    let round = |v: f64| (v * 100_000.0).round() / 100_000.0;
    Cut {
        seconds: round(seconds),
        beats,
        bpm: (beats * 60.0 / seconds * 100.0).round() / 100.0,
        guessed,
        at_beats: starts.iter().map(|s| round(s / seconds * beats)).collect(),
        slices: starts.into_iter().map(round).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一秒四下的"鼓"（短促的衰减噪声加一个低音），每下在整拍上。
    fn clicks(sr: f64, at: &[f64], seconds: f64) -> Vec<f32> {
        let mut x = vec![0f32; (seconds * sr) as usize];
        let mut seed = 9u32;
        for (k, t) in at.iter().enumerate() {
            let from = (t * sr) as usize;
            for i in 0..((0.12 * sr) as usize).min(x.len() - from) {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
                let env = (-(i as f64) / (0.025 * sr)).exp() as f32;
                let tone = (std::f64::consts::TAU * (60.0 + 40.0 * (k % 2) as f64) * i as f64 / sr).sin() as f32;
                x[from + i] += env * (0.5 * noise * (k % 2) as f32 + 0.6 * tone);
            }
        }
        x
    }

    #[test]
    fn cuts_at_the_hits_and_guesses_the_length() {
        let sr = 44_100.0;
        let at = [0.0, 0.5, 1.0, 1.25, 1.5];
        let x = clicks(sr, &at, 2.0);
        let c = cut(&x, sr, None, None, 0.5);
        assert_eq!(c.slices.len(), at.len(), "{:?}", c.slices);
        for (got, want) in c.slices.iter().zip(at) {
            assert!((got - want).abs() < 0.015, "{got} against {want}");
        }
        // 2 秒：4 拍（120）比 2 拍（60）、8 拍（240）像
        assert!(c.guessed && c.beats == 4.0 && (c.bpm - 120.0).abs() < 0.01);
        assert_eq!(c.at_beats.iter().map(|b| (b * 4.0).round() / 4.0).collect::<Vec<_>>(), [0.0, 1.0, 2.0, 2.5, 3.0]);
        // 等分
        let even = cut(&x, sr, Some(8), Some(8.0), 0.5);
        assert_eq!(even.slices.len(), 8);
        assert!((even.slices[3] - 0.75).abs() < 1e-6 && !even.guessed && (even.bpm - 240.0).abs() < 0.01);
        assert_eq!(guess_beats(4.0), 8.0);
    }

    #[test]
    fn stretching_keeps_the_pitch_and_changes_the_length() {
        let sr = 44_100.0;
        let x: Vec<f32> = (0..44_100).map(|i| (std::f64::consts::TAU * 220.0 * i as f64 / sr).sin() as f32 * 0.5).collect();
        for ratio in [0.7, 1.5] {
            let y = stretch(&x, ratio, sr);
            assert!((y.len() as f64 - 44_100.0 * ratio).abs() < 2.0);
            // 中间一段：过零的次数还是每秒 220 次，响度差不多
            let mid = &y[y.len() / 4..y.len() * 3 / 4];
            let crossings = mid.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() as f64 / (mid.len() as f64 / sr);
            let rms = (mid.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / mid.len() as f64).sqrt();
            assert!((crossings - 220.0).abs() < 4.0, "ratio {ratio}: {crossings} Hz");
            assert!((rms - 0.3536).abs() < 0.03, "ratio {ratio}: rms {rms}");
        }
    }
}
