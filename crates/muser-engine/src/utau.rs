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
    /// presamp.ini（CVVC 音源的拼接表）：字 → 韵母类（`guang` → `ang`）、字 → 声母类（`guang` → `g`）
    vowel_of: HashMap<String, String>,
    consonant_of: HashMap<String, String>,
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
        let (mut vowel_of, mut consonant_of) = (HashMap::new(), HashMap::new());
        if let Ok(b) = std::fs::read(root.join("presamp.ini")) {
            let mut section = String::new();
            for line in decode(&b).0.lines() {
                let line = line.trim();
                if line.starts_with('[') {
                    section = line.to_string();
                    continue;
                }
                let f: Vec<&str> = line.split('=').collect();
                match (section.as_str(), f.as_slice()) {
                    ("[VOWEL]", [class, _, list, ..]) => {
                        for w in list.split(',') {
                            vowel_of.entry(w.trim().to_string()).or_insert_with(|| class.to_string());
                        }
                    }
                    ("[CONSONANT]", [class, list, ..]) if *class != "R" => {
                        for w in list.split(',') {
                            consonant_of.entry(w.trim().to_string()).or_insert_with(|| class.to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(Voicebank { root: root.to_path_buf(), name, entries, by_alias, samples: Mutex::new(HashMap::new()), vowel_of, consonant_of })
    }

    /// 一个字（拼音）接到下一个字时的过渡（CVVC 的 VC 段）：这个字的韵母类 + 下一个字的声母类（`guang` 接 `zai`：`ang z`），
    /// 下一个字没有声母时接它的韵母（`ang ai`）；`next` 为 None 时是收尾（`ang R`）。音源里没有这一段时为 None。
    pub fn transition(&self, lyric: &str, next: Option<&str>) -> Option<String> {
        let syl = |l: &str| l.trim().trim_start_matches('-').trim().chars().filter(|c| !c.is_ascii_digit()).collect::<String>();
        let v = self.vowel_of.get(&syl(lyric))?;
        let alias = match next {
            Some(n) => {
                let n = syl(n);
                format!("{v} {}", self.consonant_of.get(&n).or_else(|| self.vowel_of.get(&n))?)
            }
            None => format!("{v} R"),
        };
        self.by_alias.contains_key(&alias).then_some(alias)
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

    /// 同 [`find`](Self::find)，再看音符要唱多长（毫秒）：音源给同一个字录了长短两段时（CVVC 的 `ba` 与 `ba+`），
    /// 音符比短的那段的元音长一倍以上就用长的那段，免得一小段元音被拉得太长、听起来发直发怪。
    pub fn find_for(&self, lyric: &str, key: f64, need_ms: f64) -> Option<&Entry> {
        let e = self.find(lyric, key)?;
        // 一句开头的 `- ba` 是从静音起唱的那一遍，长的 `ba+` 是同一个录音里接着唱的第二遍：
        // 换成它会丢掉起头的声母，段首还带着前一遍的余音，所以句首不换
        if e.alias.starts_with('-') {
            return Some(e);
        }
        let avail = |e: &Entry| if e.cutoff < 0.0 { -e.cutoff - e.consonant } else { 300.0 };
        let core = lyric.trim().trim_start_matches('-').trim();
        match self.find(&format!("{core}+"), key) {
            Some(long) if need_ms - e.consonant > 2.0 * avail(e) && avail(long) > avail(e) => Some(long),
            _ => Some(e),
        }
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
        // 去掉直流：有的音源录音带着直流偏移（筆墨クミ约 -21 dBFS）。偏移在 PSOLA 里也被一粒一粒叠起来，粒距随音高变，
        // 就成了低频的嗡声，填满了塞音前的那一下静（g、d、b 的成阻），声母听不出来；静音段也被当成浊音
        let mut mono = mono;
        let r = (1.0 - std::f64::consts::TAU * 20.0 / sr) as f32; // 20 Hz 的一阶高通
                                                                  // 从开头的偏移起步，免得高通自己在开头冲一下
        let head = (0.05 * sr).min(mono.len() as f64).max(1.0) as usize;
        let (mut prev_x, mut prev_y) = (mono.iter().take(head).sum::<f32>() / head as f32, 0f32);
        for v in mono.iter_mut() {
            let y = *v - prev_x + r * prev_y;
            prev_x = *v;
            prev_y = y;
            *v = y;
        }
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
    let mean = x[at..at + w + hi].iter().sum::<f32>() / (w + hi) as f32;
    let seg: Vec<f32> = x[at..at + w + hi].iter().map(|v| v - mean).collect();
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
    /// 尾段（韵尾、收音）在源里从哪里开始：原速唱在音符的最后，只拉长它前面的元音
    tail_start: f64,
    /// 从哪个音高滑进来（上一个字的音高），滑多久（样本）
    from_key: Option<f64>,
    glide: f64,
    gain: f32,
    /// 淡入长度、松开的时刻（样本，相对于这一段）。
    fade_in: f64,
    release: Option<f64>,
    /// 松开后淡出多久（样本）：被下一个字接上时和下一个字的淡入一样长（交叉淡化），自己收尾时 60 ms
    release_len: f64,
    /// 颤音按这个字从哪一刻算起（长音接力的后一段从字的中间开始）
    vib_offset: f64,
    done: bool,
}

const RELEASE_S: f64 = 0.06;

impl Segment {
    /// 输出时刻 `t`（这一段内）对应源里的哪里：辅音段原速；元音拉长（或稍微压缩）到音符的长度；
    /// 尾段（韵尾 -n / -ng、复韵母的后一半）原速唱在最后。整个元音一起拉长的话，"光""风""乡"的 ng 也被拉长，
    /// 听起来鼻音拖成一大片；音符短时只截断的话，又唱不到韵尾（"光"成了"瓜"）。
    fn source_at(&self, t: f64) -> f64 {
        let fixed = self.fixed_end - self.start;
        if t < fixed {
            return self.start + t;
        }
        let steady_src = (self.tail_start - self.fixed_end).max(1.0);
        let tail_src = self.end - self.tail_start;
        let steady_out = self.stretch_to - tail_src;
        let u = t - fixed;
        if steady_out <= 1.0 {
            // 音符比尾段还短：从元音开头原速唱，到时截断
            return (self.fixed_end + u).min(self.end - 1.0);
        }
        if u < steady_out {
            // 至多压缩到两倍快；再短就让尾段晚一点开始
            let rate = (steady_src / steady_out).min(2.0);
            return (self.fixed_end + u * rate).min(self.tail_start);
        }
        (self.tail_start + (u - steady_out)).min(self.end - 1.0)
    }

    /// 输出时刻 `t` 的音高（MIDI，带小数）：滑进来、颤音。
    fn pitch_at(&self, t: f64, p: &UtauParams, sr: f64) -> f64 {
        let mut k = self.key;
        if let Some(from) = self.from_key {
            if t < self.glide {
                let x = t / self.glide;
                let s = x * x * (3.0 - 2.0 * x);
                k = from + (self.key - from) * s;
            } else if t < self.glide * 2.5 {
                // 到了以后稍微冲过一点再回来（往上滑冲高、往下滑冲低），约八分之一的音程，最多 30 音分
                let x = (t - self.glide) / (self.glide * 1.5);
                let over = ((self.key - from) * 0.12).clamp(-0.3, 0.3);
                k += over * (std::f64::consts::PI * x).sin();
            }
        }
        let delay = p.vibrato_delay * sr;
        let t = t + self.vib_offset;
        if p.vibrato_depth > 0.0 && t > delay {
            let fade = ((t - delay) / (0.3 * sr)).min(1.0);
            let phase = std::f64::consts::TAU * p.vibrato_rate * (t - delay) / sr;
            k += p.vibrato_depth / 100.0 * fade * phase.sin();
        }
        k
    }
}

/// UTAU 声部的唱法参数（`instrument_params`）。
#[derive(Clone, Copy, Debug)]
pub struct UtauParams {
    /// 相邻两个字之间滑音的时间（秒）；0 不滑。
    pub glide: f64,
    /// 颤音深度（音分，单边）、速度（Hz）、长音从开始多久之后才颤（秒）。
    pub vibrato_depth: f64,
    pub vibrato_rate: f64,
    pub vibrato_delay: f64,
}

impl Default for UtauParams {
    fn default() -> Self {
        Self { glide: 0.07, vibrato_depth: 28.0, vibrato_rate: 5.6, vibrato_delay: 0.35 }
    }
}

/// 参数说明（`muser instruments` 和校验用）。
pub const PARAMS: &[(&str, f64, f64, &str)] = &[
    ("glide", 0.0, 0.4, "Seconds the pitch takes to slide from the previous syllable into this one (a small overshoot follows); 0 jumps"),
    ("vibrato_depth", 0.0, 150.0, "Vibrato depth in cents either way on held notes; 0 none"),
    ("vibrato_rate", 2.0, 9.0, "Vibrato rate in Hz"),
    ("vibrato_delay", 0.0, 3.0, "Seconds a note is held straight before the vibrato fades in"),
];

impl UtauParams {
    pub fn apply(&mut self, params: &muser_core::InstrumentParams) -> Result<(), String> {
        for (k, v) in params {
            let Some(&(_, lo, hi, _)) = PARAMS.iter().find(|p| p.0 == k.as_str()) else {
                return Err(format!("'{k}' is not a parameter of UTAU voicebanks (they have: {})", PARAMS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")));
            };
            let x = v.as_f64().ok_or_else(|| format!("{k}: expected a number"))?;
            if !(lo..=hi).contains(&x) {
                return Err(format!("{k}: {x} is out of range {lo} – {hi}"));
            }
            match k.as_str() {
                "glide" => self.glide = x,
                "vibrato_depth" => self.vibrato_depth = x,
                "vibrato_rate" => self.vibrato_rate = x,
                _ => self.vibrato_delay = x,
            }
        }
        Ok(())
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
    params: UtauParams,
    /// 上一个字的音高和它停在哪一刻（样本，绝对）：紧接着的下一个字从这里滑进来。
    last: Option<(f64, f64)>,
    clock: f64,
    /// 按下还没松开的键（按先后）
    downs: Vec<u8>,
}

impl UtauVoice {
    pub fn new(bank: Arc<Voicebank>) -> Self {
        Self {
            bank,
            sr: 48_000.0,
            pending: None,
            segments: Vec::new(),
            key: None,
            bend: 0.0,
            tuning: None,
            acc: Vec::new(),
            params: UtauParams::default(),
            last: None,
            clock: 0.0,
            downs: Vec::new(),
        }
    }

    pub(crate) fn lyric(&mut self, text: &str, frames: u64, lead: u64) {
        self.pending = Some((text.to_string(), frames, lead));
    }

    pub(crate) fn note_on(&mut self, note: NoteRef, velocity: f32) {
        let Some((text, frames, lead)) = self.pending.take() else { return };
        let key = f64::from(note.key);
        let need_ms = (lead + frames) as f64 / self.sr * 1000.0;
        let Some(e) = self.bank.find_for(&text, key, need_ms).cloned() else {
            crate::trace(|| format!("utau: '{text}' is not in the voicebank"));
            return;
        };
        crate::trace(|| format!("utau: '{text}' on {key} for {need_ms:.0} ms -> {} ({})", e.alias, e.wav.display()));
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
        // 尾段：元音段的最后三成，至多 0.15 秒
        let tail_start = end - ((end - fixed_end) * 0.3).min(0.15 * self.sr);
        let total = (lead + frames) as f64;
        // 紧接着上一个字（中间空不到 0.15 秒）：从上一个字的音高滑进来
        let from_key = self.last.filter(|&(_, at)| self.clock - at < 0.15 * self.sr).map(|(k, _)| k).filter(|&k| (k - key).abs() > 0.01);
        // 重叠是和上一个字交叉淡化的长度：前面没有还在响的字（一句的开头）就不淡入，免得把开头的声母（x、s、sh 这些擦音）压掉
        let crossing = self.segments.iter().any(|s| s.release.is_none() || s.release.is_some_and(|r0| s.t - r0 < s.release_len));
        // 从静音起唱的那一遍（`- ba`）：不淡入（不然声母被压掉），前一个字在它开始时 30 ms 收掉
        let from_silence = e.alias.starts_with('-');
        let fade = if crossing && !from_silence { (e.overlap.max(10.0) * ms).min(total * 0.5) } else { 0.003 * self.sr };
        let hand_over = if from_silence { 0.03 * self.sr } else { fade };
        for s in &mut self.segments {
            if s.release.is_none() {
                s.release = Some(s.t);
                s.release_len = hand_over;
            }
        }
        // 长音接力：从静音起唱的那一遍（`- ba`）元音很短，硬拉到几秒，介音和元音的过渡（liang 的 i→a、guang 的 u→a）
        // 被拉得又慢又糊，字听不清。音源有同一个字的长录音（`ba+`）时：起头这一遍原速唱到它的韵尾之前，
        // 再交叉淡化到长录音的元音里接着唱、拉长，最后唱长录音自己的韵尾
        let relay = from_silence
            .then(|| {
                let core = text.trim().trim_start_matches('-').trim();
                let natural = tail_start - start;
                (total > natural * 1.6).then(|| self.bank.find(&format!("{core}+"), key).cloned()).flatten()
            })
            .flatten()
            .and_then(|e2| self.bank.sample(&e2.wav, self.sr).ok().map(|s2| (e2, s2)));
        let xfade = 0.06 * self.sr;
        let (stretch_to, preset_release) = match &relay {
            Some(_) => ((end - fixed_end).max(1.0), Some((tail_start - start - xfade).max(fixed_end - start + 1.0))),
            None => ((total - (fixed_end - start)).max(1.0), None),
        };
        self.segments.push(Segment {
            stretch_to,
            sample,
            start,
            fixed_end,
            end,
            t: 0.0,
            next_mark: 0.0,
            key,
            tail_start,
            from_key,
            glide: (self.params.glide * self.sr).max(1.0),
            gain: velocity.clamp(0.0, 1.0).powf(0.8),
            fade_in: fade,
            release: preset_release,
            release_len: if preset_release.is_some() { xfade } else { RELEASE_S * self.sr },
            vib_offset: 0.0,
            done: false,
        });
        if let (Some((e2, s2)), Some(t1)) = (relay, preset_release) {
            crate::trace(|| format!("utau:   relay into {} after {:.0} ms", e2.alias, t1 / ms));
            let len2 = s2.data.len() as f64;
            let a2 = (e2.offset * ms).min(len2 - 1.0).max(0.0);
            let end2 = (if e2.cutoff < 0.0 { a2 - e2.cutoff * ms } else { len2 - e2.cutoff * ms }).clamp(a2 + 1.0, len2);
            let vowel2 = (a2 + e2.consonant * ms).min(end2 - 1.0);
            // 从长录音元音里相当于唱到哪儿接上：起头那一遍元音已经唱了的那一段
            let into = (t1 - (fixed_end - start)).max(0.0).min((end2 - vowel2) * 0.4);
            let s0 = vowel2 + into;
            self.segments.push(Segment {
                stretch_to: (total - t1).max(1.0),
                sample: s2,
                start: s0,
                fixed_end: s0,
                end: end2,
                t: -t1,
                next_mark: 0.0,
                key,
                tail_start: end2 - ((end2 - s0) * 0.3).min(0.15 * self.sr),
                from_key: None,
                glide: 1.0,
                gain: velocity.clamp(0.0, 1.0).powf(0.8),
                fade_in: xfade,
                release: None,
                release_len: RELEASE_S * self.sr,
                vib_offset: t1,
                done: false,
            });
        }
        self.key = Some(note.key);
        self.downs.push(note.key);
        self.last = Some((key, f64::MAX));
    }

    pub(crate) fn note_off(&mut self, note: NoteRef) {
        // 辅音提前时，同一个音高的下一个字会在上一个字松开之前开始：上一个字的松开不能把下一个字关掉。
        // 按下的键按顺序记着，松开一个就划掉最早的那个；这个键还有没松开的（下一个字），就不关
        if let Some(i) = self.downs.iter().position(|&k| k == note.key) {
            self.downs.remove(i);
        }
        if self.key == Some(note.key) && !self.downs.contains(&note.key) {
            self.last = Some((f64::from(note.key), self.clock));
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
        let bend = self.bend;
        let sr = self.sr;
        for si in 0..self.segments.len() {
            let params = self.params;
            let tuning = self.tuning.clone();
            let hz = move |k: f64| match &tuning {
                Some(t) => t.frequency(k),
                None => 440.0 * 2f64.powf((k - 69.0) / 12.0),
            };
            let s = &mut self.segments[si];
            let base = s.t;
            while s.next_mark < base + n as f64 + look && !s.done {
                let tm = s.next_mark;
                let rel = s.release_len.max(1.0);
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
                // 下一粒：浊音按这一刻的目标周期排（滑音、颤音），清音按原来的间距
                let period_out = sr / hz(s.pitch_at(tm, &params, sr) + bend);
                s.next_mark += if voiced { period_out } else { half as f64 }.max(1.0);
            }
            s.t += n as f64;
        }
        out.copy_from_slice(&self.acc[..n]);
        self.acc.drain(..n);
        self.acc.resize(keep, 0.0);
        self.segments.retain(|s| !s.done);
        self.clock += n as f64;
    }
}

/// 音轨乐器：`utau:<目录>`。
pub(crate) struct Utau {
    voice: UtauVoice,
    mono: Vec<f32>,
}

impl Utau {
    pub fn new(bank: Arc<Voicebank>, params: UtauParams) -> Self {
        let mut voice = UtauVoice::new(bank);
        voice.params = params;
        Self { voice, mono: Vec::new() }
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

/// CVVC：相邻两个字怎么接。下一个字是零声母或 y / w 开头时，插进录好的过渡段（`ai y`、`ou w`），占前一个字最后的 0.1 秒
/// （再往前是它的先行发声）；下一个字有声母时，它改用从静音起唱的那一遍（`- ba`），声母完整。鼻韵母后面、放不下过渡段的短字不加过渡。
/// `spb` 给出某一拍上每拍多少秒。音源没有 presamp.ini（或没有这些段）时什么也不加。
pub fn add_transitions(instrument: &str, notes: &mut Vec<muser_core::Note>, spb: impl Fn(f64) -> f64) {
    let Some(vb) = instrument.trim().strip_prefix("utau:").and_then(|p| load(&resolve(p)).ok()) else { return };
    if vb.vowel_of.is_empty() {
        return;
    }
    notes.sort_by(|a, b| a.start.0.total_cmp(&b.start.0));
    let mut extra = Vec::new();
    let count = notes.len();
    for i in 0..count {
        let Some(lyric) = notes[i].lyric.clone() else { continue };
        let end = notes[i].start.0 + notes[i].length.0;
        let j = notes[i + 1..].iter().position(|m| m.start.0 > notes[i].start.0 + 1e-9).map(|k| i + 1 + k);
        let tied = j.map(|j| &notes[j]).filter(|m| m.start.0 - end <= 0.25 + 1e-9 && m.lyric.is_some()).cloned();
        // 句中的 `ba` 是录音里接着唱的第二遍，声母靠前面的过渡段（`a b`）带出来，自己几乎没有声母：
        // 前面没插过渡段时，下一个字改用从静音起唱的那一遍（`- ba`），不然"光"唱成"uang"
        let mut bridged = false;
        // 鼻韵母（-n / -ng）不加过渡：录的过渡里韵尾被后面的声母同化（ang q 听起来像 an q，"窗前"成了"船前"），
        // 留着这个字自己的韵尾更清楚
        let nasal = vb
            .vowel_of
            .get(&lyric.trim().trim_start_matches('-').trim().chars().filter(|c| !c.is_ascii_digit()).collect::<String>())
            .is_some_and(|v| v.ends_with('n') || v.ends_with("ng"));
        // 下一个字有真正的声母（b p m f d t n l g k h j q x zh ch sh r z c s）时也不加过渡：过渡段里的声母在它的末尾，
        // 下一个字一开始，过渡段就和它交叉淡出，声母只剩个头（"故乡"的 x 听不见）；改用下一个字从静音起唱的那一遍，声母完整。
        // 过渡只用在零声母和 y / w 开头的字前面（元音接元音，连得最顺）
        let consonant_next = tied.as_ref().and_then(|m| m.lyric.as_deref()).is_some_and(|l| {
            let core: String = l.trim().trim_start_matches('-').trim().chars().filter(|c| !c.is_ascii_digit()).collect();
            vb.consonant_of.get(&core).is_some_and(|c| c != "y" && c != "w" && c != "yu")
        });
        match &tied {
            Some(_) if nasal || consonant_next => {}
            Some(m) => 'vc: {
                let Some(alias) = vb.transition(&lyric, m.lyric.as_deref()) else { break 'vc };
                let s = spb(m.start.0);
                let g = 0.1 / s;
                let at = m.start.0 - g;
                // 过渡段从它的先行发声之前就开始（录的是前一个字的韵母滑到下一个字的声母）：
                // 前一个字要放得下它，再留 0.12 秒给自己的声母和元音；字太短就不加（快的句子里直接接）
                let pre = vb.find(&alias, f64::from(notes[i].pitch)).map_or(0.0, |e| e.preutter / 1000.0);
                if at - pre / s < notes[i].start.0 + 0.12 / s + vb.find(&lyric, f64::from(notes[i].pitch)).map_or(0.0, |e| e.preutter / 1000.0) / s {
                    break 'vc;
                }
                let mut vc = notes[i].clone();
                vc.start.0 = at;
                vc.length.0 = g;
                vc.lyric = Some(alias);
                vc.velocity *= 0.9;
                notes[i].length.0 = at - notes[i].start.0;
                extra.push(vc);
                bridged = true;
            }
            // 句尾不接收尾段：录的收尾从元音重新唱起，会把这个字自己唱完的韵尾切断（"光"的 ng 断开）；
            // 这个字原速唱完韵尾、再淡出，已经是自然的收尾
            None => {}
        }
        if let (Some(j), Some(m)) = (j, tied.as_ref()) {
            let next = m.lyric.as_deref().unwrap_or_default().trim();
            let core: String = next.chars().filter(|c| !c.is_ascii_digit()).collect();
            // 零声母的字（ai、ou…）不换：从静音起唱会多一个喉塞，连着唱更顺
            let real = vb.consonant_of.get(&core).is_some_and(|c| c != "y" && c != "w" && c != "yu");
            if !bridged && real && !next.starts_with('-') && vb.find(&format!("- {next}"), f64::from(m.pitch)).is_some() {
                notes[j].lyric = Some(format!("- {next}"));
            }
        }
    }
    notes.extend(extra);
    notes.sort_by(|a, b| a.start.0.total_cmp(&b.start.0));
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

    #[test]
    fn same_pitch_next_syllable_survives_the_previous_release() {
        // 下一个字因辅音提前在上一个字松开前开始、音高又相同：上一个字的松开不能把它关掉
        let dir = std::env::temp_dir().join(format!("muser-utau-same-{}", std::process::id()));
        let root = bank(&dir);
        let sr = 48_000.0;
        let mut v = UtauVoice::new(Arc::new(Voicebank::read(&root).unwrap()));
        v.sr = sr;
        v.params.vibrato_depth = 0.0;
        let k = NoteRef::new(0, 60);
        v.lyric("ba", (0.3 * sr) as u64, 0);
        v.note_on(k, 0.8);
        let mut out = vec![0f32; (1.2 * sr) as usize];
        for (i, c) in out.chunks_mut(480).enumerate() {
            match i {
                25 => {
                    v.lyric("ba", (0.8 * sr) as u64, (0.04 * sr) as u64);
                    v.note_on(k, 0.8); // 0.25 s：第二个字开始
                }
                30 => v.note_off(k), // 0.30 s：第一个字松开
                _ => {}
            }
            v.render(c);
        }
        let mid: f32 = out[(0.7 * sr) as usize..(0.8 * sr) as usize].iter().map(|x| x * x).sum();
        assert!(mid > 1e-4, "the second syllable is still sounding ({mid})");
        let _ = std::fs::remove_dir_all(dir);
    }
}
