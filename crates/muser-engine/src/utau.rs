//! UTAU 音源（`"instrument": "utau:<音源目录>"`）：按每个音的 `lyric` 找到音源里录好的那一段，
//! 拼起来唱。音源是一个目录（可以有子目录，每层一个 `oto.ini`）加 wav 录音；`oto.ini` 每行一段：
//!
//! ```text
//! 文件名.wav=别名,左边界,辅音,右边界,先行发声,重叠      （毫秒）
//! ```
//!
//! - 左边界：这一段从录音的哪里开始；右边界：正数是离录音结尾多远，负数是从左边界算起的长度。
//! - 辅音：从左边界起这么长的一段原样播放（辅音、起音），之后的元音可以拉长。
//! - 先行发声：从左边界起这么长之后，才是音符落在拍上的那一刻（辅音提前唱）。
//! - 重叠：和前一个字交叉淡化的长度。
//!
//! 唱法：辅音段原速，元音段拉长到音符的长度（太短就截断），音高用 TD-PSOLA 移到音符的音高：
//! 把录音按基音周期切成一粒一粒（两个周期长、汉宁窗），按目标周期重新排开叠加，
//! 每粒的形状（共振峰）不变，只是排得密或疏，所以音高变了而嗓音不变。清音（辅音的噪声）按原来的间距排。
//!
//! 一个音源里同一个字录了几个音高时（别名或目录名带音名，或 `prefix.map` 指定），选和音符最近的那个。
//! 音源只在本机，muser 不分发。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use manguebyte::midi::MidiMessage;
use manguebyte::prelude::{AudioBuffer, NoteRef, ProcessSpec};

/// `oto.ini` 的一行。时间都是毫秒。
#[derive(Clone, Debug)]
pub struct Entry {
    pub wav: PathBuf,
    pub alias: String,
    pub offset: f64,
    pub consonant: f64,
    pub cutoff: f64,
    pub preutter: f64,
    pub overlap: f64,
    /// 录这一段的音高（MIDI）：别名或目录名里写的音名，或 `prefix.map`；不知道时为 None。
    pub pitch: Option<f64>,
}

/// 一个音源。
pub struct Voicebank {
    pub root: PathBuf,
    pub name: String,
    pub entries: Vec<Entry>,
    /// 去掉音高标记后的别名 → 条目下标。
    by_alias: HashMap<String, Vec<usize>>,
    samples: Mutex<HashMap<PathBuf, Arc<Sample>>>,
}

/// 读入的一个 wav（单声道），连同基音分析。
pub struct Sample {
    pub data: Vec<f32>,
    /// 分析标记：样本下标、半个粒长（样本数）、是否浊音。
    marks: Vec<(usize, usize, bool)>,
}

fn cache() -> &'static Mutex<HashMap<PathBuf, Arc<Voicebank>>> {
    static C: OnceLock<Mutex<HashMap<PathBuf, Arc<Voicebank>>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// 音源目录：`~` 展开。
pub fn resolve(path: &str) -> PathBuf {
    let p = path.trim();
    match p.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest),
        None => PathBuf::from(p),
    }
}

/// 读一个音源（进程内缓存）。
pub fn load(path: &Path) -> Result<Arc<Voicebank>, String> {
    if let Some(v) = cache().lock().unwrap().get(path) {
        return Ok(v.clone());
    }
    let vb = Arc::new(Voicebank::read(path)?);
    cache().lock().unwrap().insert(path.to_path_buf(), vb.clone());
    Ok(vb)
}

/// "A3"、"C#4"、"Db5" → MIDI 音高。
fn note_name(s: &str) -> Option<f64> {
    let s = s.trim();
    let (head, oct) = s.split_at(s.find(|c: char| c.is_ascii_digit() || c == '-')?);
    let oct: i32 = oct.parse().ok()?;
    let mut chars = head.chars();
    let base = match chars.next()? {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let acc = match chars.as_str() {
        "" => 0,
        "#" | "♯" => 1,
        "b" | "♭" => -1,
        _ => return None,
    };
    (0..=9).contains(&oct).then(|| f64::from((oct + 1) * 12 + base + acc))
}

/// 别名里的音高标记：`ba_A3`、`ba A3`、`A3_ba` → ("ba", 57)。音名要大写（免得把拼音 `ba4` 当成音名）。
fn split_pitch(alias: &str) -> (String, Option<f64>) {
    for sep in ['_', ' ', '↑', '↓'] {
        if let Some((a, b)) = alias.rsplit_once(sep) {
            if let Some(p) = note_name(b) {
                return (a.trim().to_string(), Some(p));
            }
            if let Some(p) = note_name(a) {
                return (b.trim().to_string(), Some(p));
            }
        }
    }
    (alias.to_string(), None)
}

/// 文本解码：UTF-8（可带 BOM）；不是 UTF-8 时只认 ASCII 部分，别的字节换成 `?`。
/// shortcut: 不解 Shift-JIS / GBK，这种音源的非 ASCII 文件名找不到；遇到再加编码表（或先用 iconv 转成 UTF-8）。
fn decode(bytes: &[u8]) -> (String, bool) {
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(b) {
        Ok(s) => (s.to_string(), true),
        Err(_) => (b.iter().map(|&c| if c.is_ascii() { c as char } else { '?' }).collect(), false),
    }
}

impl Voicebank {
    fn read(root: &Path) -> Result<Voicebank, String> {
        if !root.is_dir() {
            return Err(format!("UTAU voicebank '{}' is not a directory", root.display()));
        }
        let mut otos = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let mut kids: Vec<_> = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten().map(|e| e.path()).collect();
            kids.sort();
            for p in kids {
                if p.is_dir() {
                    stack.push(p);
                } else if p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("oto.ini")) {
                    otos.push(p);
                }
            }
        }
        if otos.is_empty() {
            return Err(format!("UTAU voicebank '{}': no oto.ini found", root.display()));
        }
        // prefix.map：每行 `音名<TAB>前缀<TAB>后缀`，后缀（前缀）标出这个音高录的那一套
        let mut affixes: Vec<(String, String, f64)> = Vec::new();
        if let Ok(b) = std::fs::read(root.join("prefix.map")) {
            for line in decode(&b).0.lines() {
                let f: Vec<&str> = line.split('\t').collect();
                if f.len() >= 3 && (!f[1].is_empty() || !f[2].is_empty()) {
                    if let Some(p) = note_name(f[0]) {
                        affixes.push((f[1].to_string(), f[2].to_string(), p));
                    }
                }
            }
        }
        let mut entries = Vec::new();
        let mut lossy = false;
        for oto in &otos {
            let dir = oto.parent().unwrap_or(root);
            let dir_pitch = dir.file_name().and_then(|n| n.to_str()).and_then(|n| note_name(n).or_else(|| split_pitch(n).1));
            let (text, utf8) = decode(&std::fs::read(oto).map_err(|e| format!("{}: {e}", oto.display()))?);
            lossy |= !utf8;
            for line in text.lines() {
                let Some((file, rest)) = line.trim().split_once('=') else { continue };
                let f: Vec<&str> = rest.split(',').collect();
                if f.len() < 6 {
                    continue;
                }
                let num = |i: usize| f[i].trim().parse::<f64>().unwrap_or(0.0);
                let alias = if f[0].trim().is_empty() { file.trim().trim_end_matches(".wav").to_string() } else { f[0].trim().to_string() };
                let (mut base, mut pitch) = split_pitch(&alias);
                // prefix.map 列的是"唱这个音高时用哪一套后缀"，好几个音高共用一套：后缀里写着录的音名（_A3）时用那个，
                // 没写时取用这一套的那些音高的中间
                if let Some((pre, suf)) = affixes
                    .iter()
                    .find(|(pre, suf, _)| (!pre.is_empty() || !suf.is_empty()) && alias.starts_with(pre.as_str()) && alias.ends_with(suf.as_str()))
                    .map(|(pre, suf, _)| (pre.clone(), suf.clone()))
                {
                    base = alias[pre.len()..alias.len() - suf.len()].trim().to_string();
                    if pitch.is_none() {
                        let set: Vec<f64> = affixes.iter().filter(|a| a.0 == pre && a.1 == suf).map(|a| a.2).collect();
                        pitch = Some(set.iter().sum::<f64>() / set.len() as f64);
                    }
                }
                entries.push(Entry {
                    wav: dir.join(file.trim()),
                    alias: base,
                    offset: num(1),
                    consonant: num(2),
                    cutoff: num(3),
                    preutter: num(4),
                    overlap: num(5),
                    pitch: pitch.or(dir_pitch),
                });
            }
        }
        if entries.is_empty() {
            return Err(format!("UTAU voicebank '{}': oto.ini has no entries", root.display()));
        }
        if lossy && entries.iter().all(|e| !e.wav.exists()) {
            return Err(format!(
                "UTAU voicebank '{}': oto.ini is not UTF-8 (probably Shift-JIS or GBK) and its file names cannot be read; convert it first, e.g. `iconv -f GBK -t UTF-8`",
                root.display()
            ));
        }
        let mut by_alias: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            by_alias.entry(e.alias.clone()).or_default().push(i);
        }
        let name = std::fs::read(root.join("character.txt"))
            .ok()
            .map(|b| decode(&b))
            .filter(|(_, utf8)| *utf8) // Shift-JIS 的名字读不出来：用目录名
            .and_then(|(t, _)| t.lines().find_map(|l| l.strip_prefix("name=").map(|s| s.trim().to_string())))
            .unwrap_or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        Ok(Voicebank { root: root.to_path_buf(), name, entries, by_alias, samples: Mutex::new(HashMap::new()) })
    }

    /// 有几个不同的字（去掉音高标记）。
    pub fn aliases(&self) -> usize {
        self.by_alias.len()
    }

    /// 一个字（拼音，可带声调数字）在 `key` 上唱哪一段：先找原样的别名，再试 `- 字`（CVVC 的词首）、去掉声调数字。
    pub fn find(&self, lyric: &str, key: f64) -> Option<&Entry> {
        let l = lyric.trim();
        // `- ba`（一句开头）在只录了单独音的音源里没有：退回 `ba`
        let core = l.trim_start_matches('-').trim();
        let plain: String = l.chars().filter(|c| !c.is_ascii_digit()).collect();
        let core_plain: String = core.chars().filter(|c| !c.is_ascii_digit()).collect();
        let tries = [
            l.to_string(),
            format!("- {l}"),
            format!("-{l}"),
            plain.clone(),
            format!("- {plain}"),
            format!("-{plain}"),
            core.to_string(),
            core_plain,
            l.to_lowercase(),
        ];
        let idx = tries.iter().find_map(|a| self.by_alias.get(a))?;
        idx.iter().map(|&i| &self.entries[i]).min_by(|a, b| {
            let d = |e: &Entry| e.pitch.map_or(100.0, |p| (p - key).abs());
            d(a).total_cmp(&d(b))
        })
    }

    /// 一个 wav，读入并做基音分析（缓存），重采样到 `sr`。
    pub fn sample(&self, wav: &Path, sr: f64) -> Result<Arc<Sample>, String> {
        if let Some(s) = self.samples.lock().unwrap().get(wav) {
            return Ok(s.clone());
        }
        let f = manguebyte::formats::read_file(wav).map_err(|e| format!("failed to read '{}': {e}", wav.display()))?;
        let src = &f.buffer;
        let mut mono = vec![0f32; src.num_frames()];
        for c in 0..src.num_channels() {
            for (m, x) in mono.iter_mut().zip(src.channel(c)) {
                *m += *x / src.num_channels() as f32;
            }
        }
        let mono = if (f64::from(f.sample_rate) - sr).abs() > 0.5 {
            let mut b = AudioBuffer::<f32>::new(1, mono.len());
            b.channel_mut(0).copy_from_slice(&mono);
            manguebyte::dsp::resample(&b, f64::from(f.sample_rate), sr).channel(0).to_vec()
        } else {
            mono
        };
        let s = Arc::new(Sample { marks: pitch_marks(&mono, sr), data: mono });
        self.samples.lock().unwrap().insert(wav.to_path_buf(), s.clone());
        Ok(s)
    }
}

/// 基音周期（样本数）：归一化自相关，40 ms 窗，70–1000 Hz；不够像周期（清音、静音）返回 None。
fn period_at(x: &[f32], at: usize, sr: f64) -> Option<usize> {
    let w = (0.04 * sr) as usize;
    let (lo, hi) = ((sr / 1000.0) as usize, (sr / 70.0) as usize);
    if at + w + hi >= x.len() {
        return None;
    }
    let seg = &x[at..at + w + hi];
    let e0: f32 = seg[..w].iter().map(|v| v * v).sum();
    if e0 < 1e-7 * w as f32 {
        return None;
    }
    let rs: Vec<f32> = (lo..hi)
        .map(|lag| {
            let (mut num, mut e1) = (0.0f32, 0.0f32);
            for i in 0..w {
                num += seg[i] * seg[i + lag];
                e1 += seg[i + lag] * seg[i + lag];
            }
            num / (e0 * e1).sqrt().max(1e-12)
        })
        .collect();
    let max = rs.iter().copied().fold(0.0f32, f32::max);
    if max < 0.6 {
        return None;
    }
    // 两倍、三倍周期上的自相关也一样高：取第一个够高的局部峰（最短的周期）
    (1..rs.len() - 1).find(|&i| rs[i] >= 0.9 * max && rs[i] >= rs[i - 1] && rs[i] >= rs[i + 1]).map(|i| i + lo)
}

/// 分析标记：浊音处按基音周期一个一个排（对到这个周期里最大的峰上），清音处每 5 ms 一个。
fn pitch_marks(x: &[f32], sr: f64) -> Vec<(usize, usize, bool)> {
    let unv = (0.005 * sr) as usize;
    let back = (0.02 * sr) as usize;
    let mut marks: Vec<(usize, usize, bool)> = Vec::new();
    let mut t = 0usize;
    let mut cur: Option<usize> = None;
    let mut next_check = 0usize;
    while t < x.len() {
        if t >= next_check {
            cur = period_at(x, t.saturating_sub(back), sr);
            next_check = t + unv;
        }
        match cur {
            Some(p) => {
                let end = (t + p).min(x.len());
                let peak = (t..end).max_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs())).unwrap_or(t);
                // 浊音段里一个接一个按周期排，只有一段浊音的第一个标记对到峰上：每个周期都重新找峰的话，
                // 一个周期里有两个差不多高的峰时会来回跳，粒和粒对不齐，合出来带次谐波
                let m = match marks.last() {
                    Some(&(l, _, true)) if t <= l + p => l + p,
                    _ => peak,
                };
                marks.push((m, p, true));
                t = m + 1;
            }
            None => {
                marks.push((t, unv, false));
                t += unv;
            }
        }
    }
    marks
}

/// 一个字正在唱的一段。
struct Segment {
    sample: Arc<Sample>,
    /// 源里的位置（样本）：开始、辅音段结束、可用到哪里。
    start: f64,
    fixed_end: f64,
    end: f64,
    /// 元音段在输出里要多长（样本）。
    stretch_to: f64,
    /// 这一段已经输出到哪里（样本，相对于这一段的开始），下一粒放在哪里。
    t: f64,
    next_mark: f64,
    key: f64,
    gain: f32,
    /// 淡入长度、松开的时刻（样本，相对于这一段）。
    fade_in: f64,
    release: Option<f64>,
    done: bool,
}

const RELEASE_S: f64 = 0.06;

impl Segment {
    /// 输出时刻 `t`（这一段内）对应源里的哪里。
    fn source_at(&self, t: f64) -> f64 {
        let fixed = self.fixed_end - self.start;
        if t < fixed {
            return self.start + t;
        }
        let avail = (self.end - self.fixed_end).max(1.0);
        // 元音比录音长：拉长；比录音短：原速播放、到时截断（不压缩，免得元音被挤快）
        let rate = (avail / self.stretch_to.max(1.0)).min(1.0);
        (self.fixed_end + (t - fixed) * rate).min(self.end - 1.0)
    }
}

/// UTAU 音源的一个声部（单音：新字来了，上一个字淡出）。
pub struct UtauVoice {
    bank: Arc<Voicebank>,
    sr: f64,
    pending: Option<(String, u64, u64)>,
    segments: Vec<Segment>,
    key: Option<u8>,
    bend: f64,
    tuning: Option<manguebyte::dsp::Tuning>,
    /// 叠加用的缓冲：一粒会跨到下一块，先叠在这里，送出一块就往前挪一块。
    acc: Vec<f32>,
}

impl UtauVoice {
    pub fn new(bank: Arc<Voicebank>) -> Self {
        Self { bank, sr: 48_000.0, pending: None, segments: Vec::new(), key: None, bend: 0.0, tuning: None, acc: Vec::new() }
    }

    fn hz(&self, key: f64) -> f64 {
        match &self.tuning {
            Some(t) => t.frequency(key),
            None => 440.0 * 2f64.powf((key - 69.0) / 12.0),
        }
    }

    pub(crate) fn lyric(&mut self, text: &str, frames: u64, lead: u64) {
        self.pending = Some((text.to_string(), frames, lead));
    }

    pub(crate) fn note_on(&mut self, note: NoteRef, velocity: f32) {
        let Some((text, frames, lead)) = self.pending.take() else { return };
        let key = f64::from(note.key);
        let Some(e) = self.bank.find(&text, key).cloned() else {
            crate::trace(|| format!("utau: '{text}' is not in the voicebank"));
            return;
        };
        let sample = match self.bank.sample(&e.wav, self.sr) {
            Ok(s) => s,
            Err(err) => {
                crate::trace(|| format!("utau: {err}"));
                return;
            }
        };
        let ms = self.sr / 1000.0;
        let len = sample.data.len() as f64;
        let start = (e.offset * ms).min(len - 1.0).max(0.0);
        let end = if e.cutoff < 0.0 { start - e.cutoff * ms } else { len - e.cutoff * ms };
        let end = end.clamp(start + 1.0, len);
        let fixed_end = (start + e.consonant * ms).min(end);
        let total = (lead + frames) as f64;
        let fade = (e.overlap.max(10.0) * ms).min(total * 0.5);
        for s in &mut self.segments {
            s.release.get_or_insert(s.t);
        }
        self.segments.push(Segment {
            stretch_to: (total - (fixed_end - start)).max(1.0),
            sample,
            start,
            fixed_end,
            end,
            t: 0.0,
            next_mark: 0.0,
            key,
            gain: velocity.clamp(0.0, 1.0).powf(0.8),
            fade_in: fade,
            release: None,
            done: false,
        });
        self.key = Some(note.key);
    }

    pub(crate) fn note_off(&mut self, note: NoteRef) {
        if self.key == Some(note.key) {
            if let Some(s) = self.segments.last_mut() {
                s.release.get_or_insert(s.t);
            }
            self.key = None;
        }
    }

    pub(crate) fn render(&mut self, out: &mut [f32]) {
        let n = out.len();
        // 一粒以它的标记为中心、左右各半粒长：中心落在下一块的粒，左半边落在这一块里，所以要往前多合成一段
        // （最长的半粒，70 Hz 的一个周期）；不然那半边被丢掉，每块的开头都是一个断点，听起来"滋啦滋啦"
        let look = (self.sr / 70.0).ceil();
        let keep = n + 3 * look as usize;
        if self.acc.len() < keep {
            self.acc.resize(keep, 0.0);
        }
        let rel = RELEASE_S * self.sr;
        let bend = self.bend;
        let sr = self.sr;
        for si in 0..self.segments.len() {
            let period_out = sr / self.hz(self.segments[si].key + bend);
            let s = &mut self.segments[si];
            let base = s.t;
            while s.next_mark < base + n as f64 + look && !s.done {
                let tm = s.next_mark;
                if s.release.is_some_and(|r0| tm - r0 > rel) {
                    s.done = true;
                    break;
                }
                let src = s.source_at(tm);
                if src >= s.end - 2.0 {
                    s.done = true;
                    break;
                }
                // 源里这个位置前后的两个分析标记，按离得远近混合两粒：只取最近的一粒的话，
                // 拉长时一会儿重复、一会儿跳到下一粒，这种交替本身带出低八度的次谐波
                let m = &s.sample.marks;
                let i = m.partition_point(|x| (x.0 as f64) <= src).clamp(1, m.len() - 1);
                let (m0, m1) = (m[i - 1], m[i]);
                let w1 = ((src - m0.0 as f64) / (m1.0 - m0.0).max(1) as f64).clamp(0.0, 1.0) as f32;
                let voiced = if w1 < 0.5 { m0.2 } else { m1.2 };
                let fade = (tm / s.fade_in.max(1.0)).clamp(0.0, 1.0);
                let release = s.release.map_or(1.0, |r0| (1.0 - (tm - r0) / rel).clamp(0.0, 1.0));
                let env = (fade * release) as f32 * s.gain;
                let data = &s.sample.data;
                for (mark, half, weight) in [(m0.0, m0.1, 1.0 - w1), (m1.0, m1.1, w1)] {
                    if weight <= 0.001 {
                        continue;
                    }
                    // 粒放在小数位置上（两个样本之间按比例分）：取整的话目标周期不是整数时，粒距一长一短交替，也带次谐波
                    let pos = tm - base - half as f64;
                    let (at, frac) = (pos.floor() as isize, (pos - pos.floor()) as f32);
                    for j in 0..2 * half {
                        let src_i = mark as isize - half as isize + j as isize;
                        let o = at + j as isize;
                        if src_i < 0 || src_i as usize >= data.len() || o < 0 || o as usize + 1 >= self.acc.len() {
                            continue;
                        }
                        let w = 0.5 - 0.5 * (std::f64::consts::TAU * j as f64 / (2 * half) as f64).cos();
                        let v = data[src_i as usize] * w as f32 * env * weight;
                        self.acc[o as usize] += v * (1.0 - frac);
                        self.acc[o as usize + 1] += v * frac;
                    }
                }
                let half = if w1 < 0.5 { m0.1 } else { m1.1 };
                // 下一粒：浊音按目标周期排，清音按原来的间距
                s.next_mark += if voiced { period_out } else { half as f64 }.max(1.0);
            }
            s.t += n as f64;
        }
        out.copy_from_slice(&self.acc[..n]);
        self.acc.drain(..n);
        self.acc.resize(keep, 0.0);
        self.segments.retain(|s| !s.done);
    }
}

/// 音轨乐器：`utau:<目录>`。
pub(crate) struct Utau {
    voice: UtauVoice,
    mono: Vec<f32>,
}

impl Utau {
    pub fn new(bank: Arc<Voicebank>) -> Self {
        Self { voice: UtauVoice::new(bank), mono: Vec::new() }
    }
}

impl crate::instrument::Playable for Utau {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.voice.sr = spec.sample_rate;
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, _accent: bool) {
        self.voice.note_on(note, velocity);
    }
    fn note_off(&mut self, note: NoteRef, _velocity: f32) {
        self.voice.note_off(note);
    }
    fn lyric(&mut self, text: &str, frames: u64, lead: u64) {
        self.voice.lyric(text, frames, lead);
    }
    fn midi(&mut self, message: MidiMessage) {
        if let MidiMessage::PitchBend { value, .. } = message {
            self.voice.bend = f64::from(value) / 8192.0 * 2.0;
        }
    }
    fn set_tuning(&mut self, tuning: &manguebyte::dsp::Tuning) {
        self.voice.tuning = Some(tuning.clone());
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let n = buffer.num_frames();
        self.mono.resize(n, 0.0);
        self.voice.render(&mut self.mono);
        for c in 0..buffer.num_channels() {
            buffer.channel_mut(c).copy_from_slice(&self.mono);
        }
    }
}

/// 音轨的乐器是不是 UTAU 音源。
pub fn is_utau(instrument: &str) -> bool {
    instrument.trim().starts_with("utau:")
}

/// 唱 `lyric` 时辅音提前多久（秒）：那一段的先行发声。找不到音源或这个字时为 0。
pub fn lead_seconds(instrument: &str, lyric: &str, key: u8) -> f64 {
    let Some(path) = instrument.trim().strip_prefix("utau:") else { return 0.0 };
    load(&resolve(path)).ok().and_then(|vb| vb.find(lyric, f64::from(key)).map(|e| e.preutter.max(0.0) / 1000.0)).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一个假音源：前 50 ms 噪声当辅音，之后是 220 Hz 的脉冲串过两个共振峰（像"a"），共 1 秒。
    fn bank(dir: &Path) -> PathBuf {
        let sr = 44_100u32;
        let n = sr as usize;
        let cons = (0.05 * f64::from(sr)) as usize;
        let mut x = vec![0f32; n];
        let mut seed = 1u32;
        for v in x.iter_mut().take(cons) {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *v = ((seed >> 16) as f32 / 32768.0 - 1.0) * 0.1;
        }
        let res = |f: f64, bw: f64| {
            let r = (-std::f64::consts::PI * bw / f64::from(sr)).exp();
            (2.0 * r * (std::f64::consts::TAU * f / f64::from(sr)).cos(), -r * r)
        };
        let ((a1, a2), (b1, b2)) = (res(800.0, 80.0), res(1200.0, 100.0));
        let (mut y1, mut y2, mut z1, mut z2) = (0f64, 0f64, 0f64, 0f64);
        let period = f64::from(sr) / 220.0;
        let mut next = cons as f64;
        for (i, v) in x.iter_mut().enumerate().skip(cons) {
            let e = if i as f64 >= next {
                next += period;
                1.0
            } else {
                0.0
            };
            let y = e + a1 * y1 + a2 * y2;
            (y2, y1) = (y1, y);
            let z = y + b1 * z1 + b2 * z2;
            (z2, z1) = (z1, z);
            *v += (z * 0.02) as f32;
        }
        let root = dir.join("bank");
        std::fs::create_dir_all(&root).unwrap();
        let mut b = AudioBuffer::<f32>::new(1, n);
        b.channel_mut(0).copy_from_slice(&x);
        manguebyte::prelude::wav::write_file(root.join("ba_A3.wav"), &b, sr, manguebyte::prelude::WavFormat::Float32).unwrap();
        std::fs::write(root.join("oto.ini"), "ba_A3.wav=ba_A3,0,50,-900,40,10\n").unwrap();
        root
    }

    fn f0(x: &[f32], sr: f64) -> f64 {
        sr / period_at(x, 0, sr).expect("voiced") as f64
    }

    #[test]
    fn reads_oto_and_pitch_marks() {
        let dir = std::env::temp_dir().join(format!("muser-utau-oto-{}", std::process::id()));
        let vb = Voicebank::read(&bank(&dir)).unwrap();
        let e = vb.find("ba", 60.0).expect("ba");
        assert_eq!(e.pitch, Some(57.0));
        assert_eq!((e.consonant, e.preutter, e.cutoff), (50.0, 40.0, -900.0));
        assert!(vb.find("ba4", 60.0).is_some(), "tone digits are ignored");
        assert!(vb.find("ma", 60.0).is_none());
        assert_eq!(note_name("C#4"), Some(61.0));
        assert_eq!(note_name("ba4"), None);
        assert_eq!(split_pitch("ba A3"), ("ba".into(), Some(57.0)));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn psola_moves_pitch_and_stretches() {
        let dir = std::env::temp_dir().join(format!("muser-utau-psola-{}", std::process::id()));
        let root = bank(&dir);
        let vb = Arc::new(Voicebank::read(&root).unwrap());
        let sr = 48_000.0;
        let src = vb.sample(&root.join("ba_A3.wav"), sr).unwrap();
        let hz = f0(&src.data[(0.2 * sr) as usize..], sr);
        assert!((hz - 220.0).abs() < 3.0, "source analysed at {hz} Hz");
        let mut v = UtauVoice::new(vb);
        v.sr = sr;
        // 2 秒的音（录音里元音只有不到 1 秒）：唱到 E4（329.6 Hz）
        v.lyric("ba", (2.0 * sr) as u64, (0.04 * sr) as u64);
        v.note_on(NoteRef::new(0, 64), 0.8);
        let mut out = vec![0f32; (2.4 * sr) as usize];
        for (k, chunk) in out.chunks_mut(512).enumerate() {
            if k * 512 >= (2.04 * sr) as usize {
                v.note_off(NoteRef::new(0, 64));
            }
            v.render(chunk);
        }
        let hz = f0(&out[(1.0 * sr) as usize..(1.3 * sr) as usize], sr);
        assert!((hz - 329.6).abs() < 6.0, "sung at {hz} Hz");
        let late: f32 = out[(1.8 * sr) as usize..(1.9 * sr) as usize].iter().map(|x| x * x).sum();
        assert!(late > 1e-4, "the vowel is held to the end of the note ({late})");
        let tail: f32 = out[(2.3 * sr) as usize..].iter().map(|x| x * x).sum();
        assert!(tail < 1e-8, "released ({tail})");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn output_does_not_depend_on_the_block_size() {
        // 每块开头丢了半粒的话，块越小断点越多：小块和大块合出来的应当一样
        let dir = std::env::temp_dir().join(format!("muser-utau-blocks-{}", std::process::id()));
        let root = bank(&dir);
        let sr = 48_000.0;
        let render = |block: usize| {
            let vb = Arc::new(Voicebank::read(&root).unwrap());
            let mut v = UtauVoice::new(vb);
            v.sr = sr;
            v.lyric("ba", (1.0 * sr) as u64, (0.04 * sr) as u64);
            v.note_on(NoteRef::new(0, 61), 0.8);
            let mut out = vec![0f32; (1.2 * sr) as usize];
            for c in out.chunks_mut(block) {
                v.render(c);
            }
            out
        };
        let (a, b) = (render(64), render(4096));
        let diff = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        let peak = a.iter().map(|x| x.abs()).fold(0.0f32, f32::max);
        assert!(peak > 0.01 && diff < peak * 1e-3, "block size changes the output: diff {diff}, peak {peak}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
