//! 歌声音源 ysvocal（`"instrument": "ysvocal:<音源目录>"`）：按每个音的 `lyric` 找到音源里录好的那一段，拼起来唱。
//!
//! 音源在磁盘上用的是 UTAU 的格式（只借了格式：现成的 UTAU 音源拿来就能唱，`muser voice record` 录的音源别的 UTAU 类软件也能读）；
//! 怎么唱（变调、拉长、字和字怎么连、技法）都是这里自己做的，没有用 UTAU 的程序。
//! 一个音源是一个目录（可以有子目录，每层一个 `oto.ini`）加 wav 录音；`oto.ini` 每行一段：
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

use manguebyte::dsp::fft::{Complex, RealFft};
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
    /// 读进来的录音，按（文件，采样率）记：同一个进程里可能用两种采样率（渲染 48 kHz；导出数据只排时间，用的是很低的那个）。
    samples: Mutex<HashMap<(PathBuf, u64), Arc<Sample>>>,
    /// presamp.ini（CVVC 音源的拼接表）：字 → 韵母类（`guang` → `ang`）、字 → 声母类（`guang` → `g`）
    vowel_of: HashMap<String, String>,
    consonant_of: HashMap<String, String>,
    /// prefix.map：唱这个音高（MIDI 整数）时用录在哪个音高上的那一套。音源作者定的分界（哪一套在哪个音区听着最好），
    /// 不一定是离得最近的那一套。
    prefer: HashMap<i32, f64>,
    /// 见 [`is_vcv`](Self::is_vcv)
    vcv: bool,
}

/// 读入的一个 wav（单声道），连同基音分析。
pub struct Sample {
    pub data: Vec<f32>,
    /// 分析标记：样本下标、半个粒长（样本数）、是否浊音。
    marks: Vec<(usize, usize, bool)>,
    /// 量过的韵尾起点：（元音段开始，结束）→ 韵尾从哪个样本开始。
    codas: Mutex<HashMap<(usize, usize), usize>>,
    /// 量过的"托平"曲线：（元音开始，韵尾开始）→ 每 10 ms 一个增益。
    flats: Mutex<HashMap<(usize, usize), Arc<Vec<f32>>>>,
}

impl Sample {
    /// 从 `from` 到 `to`（样本）声音起来了多少，每 10 ms 一个：那 20 ms 的响度比 `target`（要到的响度）的八成，
    /// 夹在 0 – 1 之间，只升不降（起来以后中间轻一下不算又落回去）。
    pub fn rise(&self, from: usize, to: usize, target: f64, sr: f64) -> Vec<f32> {
        let to = to.min(self.data.len());
        let hop = ((0.01 * sr) as usize).max(1);
        let mut top = 0f32;
        (from..to.max(from))
            .step_by(hop)
            .map(|at| {
                let seg = &self.data[at..(at + 2 * hop).min(self.data.len())];
                let rms = (seg.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / seg.len().max(1) as f64).sqrt();
                top = top.max((rms / (0.8 * target.max(1e-6))).min(1.0) as f32);
                top
            })
            .collect()
    }

    /// 把元音托平要乘的增益，每 10 ms 一个（从 `from` 元音开始，到 `to` 韵尾开始）。
    /// 录的时候一个字从静音起唱、托一两秒，气越来越少，元音到后面比开头轻五到八 dB；唱长音时把这一段拉长，
    /// 听起来就是每个长音都在往下掉、句子一截一截的。歌手在歌里托长音是托住的：这里按元音整段的平均响度，
    /// 轻下去的地方补回来（至多 +9.5 dB），开头冲得响的压一点（至多 -3 dB）；起音还没起来的那一小段不动。
    pub fn flatten(&self, from: usize, to: usize, sr: f64) -> Arc<Vec<f32>> {
        let to = to.min(self.data.len());
        if let Some(f) = self.flats.lock().unwrap().get(&(from, to)) {
            return f.clone();
        }
        let hop = ((0.01 * sr) as usize).max(1);
        let win = 3 * hop;
        let rms = |a: usize, b: usize| (self.data[a..b.min(self.data.len())].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / (b - a).max(1) as f64).sqrt();
        let mut out = Vec::new();
        if to > from + 6 * hop {
            let whole = rms(from, to);
            let frames: Vec<f64> = (from..to).step_by(hop).map(|at| rms(at.saturating_sub(hop), at + win - hop)).collect();
            // 起音：响度头一回到平均的七成之前不动
            let up = frames.iter().position(|r| *r >= 0.7 * whole).unwrap_or(0);
            let raw: Vec<f64> = frames.iter().enumerate().map(|(i, r)| if i < up || *r < 1e-5 { 1.0 } else { (whole / r).clamp(0.71, 3.0) }).collect();
            // 前后各两帧平均一下：增益不跟着一个个周期抖
            out = (0..raw.len())
                .map(|i| {
                    let (a, b) = (i.saturating_sub(2), (i + 3).min(raw.len()));
                    (raw[a..b].iter().sum::<f64>() / (b - a) as f64) as f32
                })
                .collect();
        }
        let out = Arc::new(out);
        self.flats.lock().unwrap().insert((from, to), out.clone());
        out
    }

    /// 一段元音（`from` … `to`，样本）里韵尾从哪里开始：鼻音韵尾（-n、-ng）、复韵母的后一半（ai 的 i、ao 的 o）、收声。
    /// 每 10 ms 一帧，看四个频带里能量怎么分（各带的 dB 减去这一帧的平均：只看音色，不看响度），和元音中段的中位数比；
    /// 从后往前找最后一个还像元音中段的帧（差 3 dB 以内、响度也没掉 6 dB 以上），它之后就是韵尾。
    /// 找不到（整段都一个样：a、i、u 这样的单韵母）时取最后两成、至多 80 ms（收声的那一下）。
    ///
    /// `nasal`：这个字的拼音以 -n / -ng 结尾。有的人唱这种字，元音只唱一两百毫秒就合上嘴哼了，哼的那一段占了大半
    ///（量过一个音源的 cheng、jing、ren、xing、feng：元音 150–600 ms，后面哼 550–1100 ms）——"中段"已经是鼻音，上面的办法
    /// 拿鼻音当元音去比，整段都"像"，就找不到韵尾；拉长的时候哼的那一段跟着拉长，cheng 唱出来是 chng。
    /// 知道它有鼻音韵尾，就直接找"前一段是元音、后一段是哼声"的那个分界（见 [`Self::find_nasal`]）。
    pub fn coda(&self, from: usize, to: usize, sr: f64, nasal: bool) -> usize {
        let to = to.min(self.data.len());
        if to <= from {
            return from;
        }
        if let Some(&k) = self.codas.lock().unwrap().get(&(from, to)) {
            return k;
        }
        let k = nasal.then(|| self.find_nasal(from, to, sr)).flatten().unwrap_or_else(|| self.find_coda(from, to, sr));
        self.codas.lock().unwrap().insert((from, to), k);
        k
    }

    /// 每 10 ms 一帧：四个频带（100–500–1200–2500–5000 Hz）的形状（各带的 dB 减去这一帧的平均）和总响度（dB）。
    fn bands(&self, from: usize, to: usize, sr: f64) -> Vec<([f64; 4], f64)> {
        let (size, hop) = (1024usize, (0.01 * sr) as usize);
        let mut fft = RealFft::<f32>::new(size);
        let window: Vec<f32> = (0..size).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos()).collect();
        let edges = [100.0, 500.0, 1200.0, 2500.0, 5000.0].map(|hz: f64| (hz * size as f64 / sr) as usize);
        let (mut input, mut out) = (vec![0f32; size], vec![Complex::<f32>::ZERO; fft.spectrum_len()]);
        (from..to.saturating_sub(size))
            .step_by(hop.max(1))
            .map(|at| {
                input.iter_mut().zip(self.data[at..at + size].iter().zip(&window)).for_each(|(y, (x, w))| *y = x * w);
                fft.forward(&input, &mut out);
                let mut band = [0f64; 4];
                for b in 0..4 {
                    // 采样率很低的时候（只排时间、不出声的那种）高的几个带超出了频谱：当成没有能量
                    let (lo, hi) = (edges[b].min(out.len()), edges[b + 1].min(out.len()));
                    let e: f32 = out[lo..hi].iter().map(|c| c.norm_sqr()).sum();
                    band[b] = 10.0 * f64::from(e.max(1e-12)).log10();
                }
                let total = 10.0 * band.iter().map(|d| 10f64.powf(d / 10.0)).sum::<f64>().log10();
                let mean = band.iter().sum::<f64>() / 4.0;
                (band.map(|d| d - mean), total)
            })
            .collect()
    }

    /// 鼻音韵尾从哪儿开始：把这一段（去掉最后轻下去的收声）分成前后两截，取两截各自最"齐"的那个分法
    ///（每一帧到自己那一截平均形状的距离，平方和最小）。后一截要真的是哼声：能量比前一截更集中在最低的那个带，
    /// 两截的形状差 3 dB 以上；元音至少 50 ms，哼声至少 40 ms。不是这样的（没合嘴就收了）返回 None，照普通的办法找。
    fn find_nasal(&self, from: usize, to: usize, sr: f64) -> Option<usize> {
        let (size, hop) = (1024usize, (0.01 * sr) as usize);
        if to < from + size + 12 * hop {
            return None;
        }
        let mut frames = self.bands(from, to, sr);
        let mut levels: Vec<f64> = frames.iter().map(|f| f.1).collect();
        levels.sort_by(|a, b| a.total_cmp(b));
        let floor = levels[levels.len() / 2] - 10.0;
        while frames.last().is_some_and(|f| f.1 < floor) {
            frames.pop();
        }
        let n = frames.len();
        if n < 12 {
            return None;
        }
        // 前缀和：一截的平方和 = Σx² − (Σx)² / 个数
        let mut sum = vec![[0f64; 4]; n + 1];
        let mut sq = vec![0f64; n + 1];
        for (i, f) in frames.iter().enumerate() {
            sum[i + 1] = std::array::from_fn(|b| sum[i][b] + f.0[b]);
            sq[i + 1] = sq[i] + f.0.iter().map(|x| x * x).sum::<f64>();
        }
        let spread = |a: usize, b: usize| sq[b] - sq[a] - (0..4).map(|k| (sum[b][k] - sum[a][k]).powi(2)).sum::<f64>() / (b - a) as f64;
        let mean = |a: usize, b: usize| -> [f64; 4] { std::array::from_fn(|k| (sum[b][k] - sum[a][k]) / (b - a) as f64) };
        let k = (5..n - 4).min_by(|&a, &b| (spread(0, a) + spread(a, n)).total_cmp(&(spread(0, b) + spread(b, n))))?;
        let (vowel, hum) = (mean(0, k), mean(k, n));
        let apart = ((0..4).map(|b| (vowel[b] - hum[b]).powi(2)).sum::<f64>() / 4.0).sqrt();
        // 哼声：嘴合上了，能量落在最低的带里。形状是减过平均的——最低的带比前一截高出 3 dB 以上；或者（元音本来就低沉的 e、o：
        // 最低的带已经很强，高不出多少）500–1200 Hz 那一带相对最低的带掉下去 3 dB 以上
        let low = hum[0] - vowel[0];
        let first = (hum[0] - hum[1]) - (vowel[0] - vowel[1]);
        ((low >= 3.0 || first >= 3.0) && apart >= 3.0).then(|| from + k * hop + size / 2)
    }

    fn find_coda(&self, from: usize, to: usize, sr: f64) -> usize {
        let fallback = to - (((to - from) as f64 * 0.2).min(0.08 * sr) as usize);
        let (size, hop) = (1024usize, (0.01 * sr) as usize);
        if to < from + size + 8 * hop {
            return fallback;
        }
        let mut fft = RealFft::<f32>::new(size);
        let window: Vec<f32> = (0..size).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos()).collect();
        let edges = [100.0, 500.0, 1200.0, 2500.0, 5000.0].map(|hz: f64| (hz * size as f64 / sr) as usize);
        let (mut input, mut out) = (vec![0f32; size], vec![Complex::<f32>::ZERO; fft.spectrum_len()]);
        // 每帧：四个带的形状（dB，减去平均）和总响度（dB）
        let frames: Vec<([f64; 4], f64)> = (from..to - size)
            .step_by(hop)
            .map(|at| {
                input.iter_mut().zip(self.data[at..at + size].iter().zip(&window)).for_each(|(y, (x, w))| *y = x * w);
                fft.forward(&input, &mut out);
                let mut band = [0f64; 4];
                for b in 0..4 {
                    // 采样率很低的时候（只排时间、不出声的那种）高的几个带超出了频谱：当成没有能量
                    let (lo, hi) = (edges[b].min(out.len()), edges[b + 1].min(out.len()));
                    let e: f32 = out[lo..hi].iter().map(|c| c.norm_sqr()).sum();
                    band[b] = 10.0 * f64::from(e.max(1e-12)).log10();
                }
                let total = 10.0 * band.iter().map(|d| 10f64.powf(d / 10.0)).sum::<f64>().log10();
                let mean = band.iter().sum::<f64>() / 4.0;
                (band.map(|d| d - mean), total)
            })
            .collect();
        let n = frames.len();
        let mid = &frames[n * 3 / 10..(n * 6 / 10).max(n * 3 / 10 + 1)];
        let median = |mut v: Vec<f64>| {
            v.sort_by(|a, b| a.total_cmp(b));
            v[v.len() / 2]
        };
        let shape: Vec<f64> = (0..4).map(|b| median(mid.iter().map(|f| f.0[b]).collect())).collect();
        let level = median(mid.iter().map(|f| f.1).collect());
        let like = |f: &([f64; 4], f64)| {
            let d = ((0..4).map(|b| (f.0[b] - shape[b]).powi(2)).sum::<f64>() / 4.0).sqrt();
            d < 3.0 && level - f.1 < 6.0
        };
        // 最后一个还像元音的帧（连着两帧都像，免得韵尾里偶尔一帧碰巧像）
        let last = (1..n).rev().find(|&i| like(&frames[i]) && like(&frames[i - 1]));
        match last {
            Some(i) if i + 1 < n => {
                let k = from + (i + 1) * hop + size / 2;
                // 韵尾至少 40 ms，至多占这一段的六成
                if to.saturating_sub(k) as f64 >= 0.04 * sr {
                    k.max(from + (to - from) * 4 / 10)
                } else {
                    fallback
                }
            }
            _ => fallback,
        }
    }
}

type Stamp = (usize, Option<std::time::SystemTime>);

type Cached = (Stamp, std::time::Instant, Arc<Voicebank>);

fn cache() -> &'static Mutex<HashMap<PathBuf, Cached>> {
    static C: OnceLock<Mutex<HashMap<PathBuf, Cached>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// 放音源的文件夹：`$MUSER_YSVOCAL_PATH`（路径分隔符隔开）。里面每个子文件夹是一个音源，`ysvocal:<名字>` 就找得到。
pub fn roots() -> Vec<PathBuf> {
    std::env::var_os("MUSER_YSVOCAL_PATH")
        .map(|v| std::env::split_paths(&v).filter(|r| !r.as_os_str().is_empty()).map(|r| resolve_home(&r.to_string_lossy())).collect())
        .unwrap_or_default()
}

fn resolve_home(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(rest),
        None => PathBuf::from(p),
    }
}

/// 这个文件夹是不是一个音源：里面有 `oto.ini`，或者按音高分的子文件夹里有。
pub fn is_voicebank(dir: &Path) -> bool {
    dir.join("oto.ini").exists() || std::fs::read_dir(dir).is_ok_and(|d| d.flatten().take(64).any(|e| e.path().join("oto.ini").exists()))
}

/// `$MUSER_YSVOCAL_PATH` 里的音源：（名字，文件夹），按名字排。
pub fn library() -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for root in roots() {
        let mut found: Vec<PathBuf> =
            std::fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir() && is_voicebank(p)).collect();
        found.sort();
        for p in found {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // 前面的文件夹里已经有同名的：先找到的算
            if !out.iter().any(|(n, _)| *n == name) {
                out.push((name, p));
            }
        }
    }
    out
}

/// 音源目录：`~` 展开；只写了名字（`ysvocal:panlm`）、当前目录下又没有这个文件夹的，到 `$MUSER_YSVOCAL_PATH` 里找。
pub fn resolve(path: &str) -> PathBuf {
    let p = resolve_home(path.trim());
    if p.is_relative() && !p.exists() {
        if let Some(found) = roots().into_iter().map(|r| r.join(&p)).find(|d| d.is_dir()) {
            return found;
        }
    }
    p
}

/// 音源现在的样子：有几个 `oto.ini` 和录音、最晚的一个是什么时候改的。录了新的字、重录了、调过响度都会变。
fn stamp(path: &Path) -> Stamp {
    let mut files = 0;
    let mut latest = None;
    let mut look = |dir: &Path| {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            if name == "oto.ini" || name.ends_with(".wav") {
                files += 1;
                latest = latest.max(e.metadata().ok().and_then(|m| m.modified().ok()));
            }
        }
    };
    look(path);
    for e in std::fs::read_dir(path).into_iter().flatten().flatten().filter(|e| e.path().is_dir()) {
        look(&e.path());
    }
    (files, latest)
}

/// 音源现在的版本（`ysvocal:` 后面写的那个路径）：录了新的字、重录、调了响度就变。渲染缓存和混音页靠它知道要重算。
pub fn version(path: &str) -> String {
    format!("{:?}", stamp(&resolve(path)))
}

/// 读一个音源（进程内缓存）。音源变了（录了新的字、重录、调了响度）就重新读：录字的页面、歌词编辑、混音页是各自开着的
/// 进程，不重读的话新录的字在它们那里一直没有声音。
pub fn load(path: &Path) -> Result<Arc<Voicebank>, String> {
    // 有没有变要把音源里的文件挨个看一遍（一两百次系统调用）：排一首歌的音符时每个音符都要来问好几回，
    // 每回都看的话一个音符就是几十毫秒。一秒之内看过的不再看。
    if let Some((_, seen, v)) = cache().lock().unwrap().get(path) {
        if seen.elapsed().as_secs_f64() < 1.0 {
            return Ok(v.clone());
        }
    }
    let now = stamp(path);
    if let Some((then, seen, v)) = cache().lock().unwrap().get_mut(path) {
        if *then == now {
            *seen = std::time::Instant::now();
            return Ok(v.clone());
        }
    }
    let vb = Arc::new(Voicebank::read(path)?);
    cache().lock().unwrap().insert(path.to_path_buf(), (now, std::time::Instant::now(), vb.clone()));
    Ok(vb)
}

/// 歌词里的借音：`jie>ye` 是"声母和字头照 jie 唱，元音和韵尾借 ye 的"。有的音源某个字的元音录得不准
///（筆墨クミ的 jie 开口太大，听着像 jia；它的 ye 是准的），换一个元音一样、录得好的字来接。返回（字头，借的字）。
pub fn borrowed(lyric: &str) -> (&str, Option<&str>) {
    match lyric.split_once('>') {
        Some((head, body)) if !body.trim().is_empty() => (head.trim(), Some(body.trim())),
        _ => (lyric.trim(), None),
    }
}

/// 这个字（拼音）开头是不是"软"的：浊声母 m n l r，零声母，y / w。嗓子不停，前一个字的元音可以一直连到它。
pub fn soft_initial(lyric: &str) -> bool {
    let s = borrowed(lyric).0.split('@').next().unwrap_or_default().trim_start_matches('-').trim().to_lowercase();
    let hard = ["zh", "ch", "sh", "b", "p", "f", "d", "t", "g", "k", "h", "j", "q", "x", "z", "c", "s"];
    !s.is_empty() && !hard.iter().any(|h| s.starts_with(h))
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

/// 文本解码：UTF-8（可带 BOM）；不是 UTF-8 的按 Shift-JIS 读（日语音源的 oto.ini、character.txt 多半是它）。
/// Shift-JIS 只认假名、长音符号、全角字母数字这些——音源里录音的名字和别名用的就是它们；汉字（多在音源的名字里）换成 `?`。
/// 第二个值：是不是全都认出来了。
/// shortcut: GBK 不解（中文的 UTAU 音源有用它的）；遇到再加，或先用 iconv 转成 UTF-8。
fn decode(bytes: &[u8]) -> (String, bool) {
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(b) {
        return (s.to_string(), true);
    }
    let (mut out, mut whole, mut i) = (String::with_capacity(b.len()), true, 0);
    while i < b.len() {
        let c = b[i];
        if c.is_ascii() {
            out.push(c as char);
            i += 1;
        } else if (0xA1..=0xDF).contains(&c) {
            // 半角片假名
            out.push(char::from_u32(0xFF61 + u32::from(c - 0xA1)).unwrap_or('?'));
            i += 1;
        } else {
            let t = b.get(i + 1).copied().unwrap_or(0);
            let ch = match (c, t) {
                (0x82, 0x9F..=0xF1) => char::from_u32(0x3041 + u32::from(t - 0x9F)),
                (0x83, 0x40..=0x7E) => char::from_u32(0x30A1 + u32::from(t - 0x40)),
                (0x83, 0x80..=0x96) => char::from_u32(0x30A1 + u32::from(t - 0x41)),
                (0x82, 0x4F..=0x58) => char::from_u32(0xFF10 + u32::from(t - 0x4F)),
                (0x82, 0x60..=0x79) => char::from_u32(0xFF21 + u32::from(t - 0x60)),
                (0x82, 0x81..=0x9A) => char::from_u32(0xFF41 + u32::from(t - 0x81)),
                (0x81, 0x5B) => Some('ー'),
                (0x81, 0x40) => Some('　'),
                (0x81, 0x45) => Some('・'),
                (0x81, 0x60) => Some('〜'),
                (0x81, 0x7C) => Some('－'),
                _ => None,
            };
            whole &= ch.is_some();
            out.push(ch.unwrap_or('?'));
            i += 2;
        }
    }
    (out, whole)
}

impl Voicebank {
    fn read(root: &Path) -> Result<Voicebank, String> {
        if !root.is_dir() {
            // 只写了名字的（`ysvocal:panlm`）：说清楚去哪儿找过、怎么设
            if root.is_relative() {
                let looked = roots();
                return Err(if looked.is_empty() {
                    format!(
                        "voicebank '{}' not found: MUSER_YSVOCAL_PATH is not set in this shell. Set it to the folder that holds your voicebanks (export MUSER_YSVOCAL_PATH=/path/to/voices) and start muser again, or write the full path (ysvocal:/path/to/voices/{})",
                        root.display(),
                        root.display()
                    )
                } else {
                    format!(
                        "voicebank '{}' not found in MUSER_YSVOCAL_PATH ({}): there is no folder of that name there",
                        root.display(),
                        looked.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
                    )
                });
            }
            return Err(format!("voicebank '{}' is not a directory", root.display()));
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
            return Err(format!("voicebank '{}': no oto.ini found", root.display()));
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
            return Err(format!("voicebank '{}': oto.ini has no entries", root.display()));
        }
        if lossy && entries.iter().all(|e| !e.wav.exists()) {
            return Err(format!(
                "voicebank '{}': oto.ini is not UTF-8 (probably Shift-JIS or GBK) and its file names cannot be read; convert it first, e.g. `iconv -f GBK -t UTF-8`",
                root.display()
            ));
        }
        // oto.ini 里列了、文件夹里没有的录音（只装了音源的一部分）不要：同一个字别的录音在的话用在的那条，不然这个字就是没录
        if entries.iter().any(|e| e.wav.exists()) {
            entries.retain(|e| e.wav.exists());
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
        // prefix.map 指的那一套录在哪个音高：后缀（前缀）里写着的音名，没写时取用这一套的那些音高的中间（和上面条目的音高一个算法）
        let mut prefer = HashMap::new();
        for (pre, suf, key) in &affixes {
            let named = [suf, pre].iter().find_map(|a| note_name(a.trim_matches(|c: char| c == '_' || c == ' ' || c == '-')));
            let set: Vec<f64> = affixes.iter().filter(|a| &a.0 == pre && &a.1 == suf).map(|a| a.2).collect();
            prefer.insert(*key as i32, named.unwrap_or(set.iter().sum::<f64>() / set.len() as f64));
        }
        let vcv = by_alias.keys().any(|a| is_link_alias(a));
        Ok(Voicebank { root: root.to_path_buf(), name, entries, by_alias, samples: Mutex::new(HashMap::new()), vowel_of, consonant_of, prefer, vcv })
    }

    /// 一个字（拼音）接到下一个字时的过渡（CVVC 的 VC 段）：这个字的韵母类 + 下一个字的声母类（`guang` 接 `zai`：`ang z`），
    /// 下一个字没有声母时接它的韵母（`ang ai`）；`next` 为 None 时是收尾（`ang R`）。音源里没有这一段时为 None。
    pub fn transition(&self, lyric: &str, next: Option<&str>) -> Option<String> {
        let syl = |l: &str| l.trim().trim_start_matches('-').trim().chars().filter(|c| !c.is_ascii_digit()).collect::<String>();
        let v = self.vowel_of.get(&syl(borrowed(lyric).1.unwrap_or(borrowed(lyric).0)))?;
        let alias = match next {
            Some(n) => {
                let n = syl(borrowed(n).0);
                format!("{v} {}", self.consonant_of.get(&n).or_else(|| self.vowel_of.get(&n))?)
            }
            None => format!("{v} R"),
        };
        self.by_alias.contains_key(&alias).then_some(alias)
    }

    /// 是不是 CVVC 音源（带 presamp.ini：字和字之间有录好的过渡段）。不是的话每个字只有从静音起唱的一遍，字和字怎么连由引擎来做。
    pub fn is_cvvc(&self) -> bool {
        !self.vowel_of.is_empty()
    }

    /// 是不是连续音的音源（VCV）：有 `a か` 这样"前一拍的元音 + 空格 + 假名"的别名。
    pub fn is_vcv(&self) -> bool {
        self.vcv
    }

    /// 这个字照写的那样有没有录（唱法 `ni@breathy` 没录时 [`find`](Self::find) 会退回平常唱的 `ni`，这里不退）。
    pub fn has(&self, lyric: &str, key: f64) -> bool {
        let l = borrowed(lyric).0;
        match l.split_once('@') {
            Some((_, style)) => self.find(l, key).is_some_and(|e| e.alias.contains(&format!("@{style}"))),
            None => self.find(l, key).is_some(),
        }
    }

    /// 有几个不同的字（去掉音高标记）。
    pub fn aliases(&self) -> usize {
        self.by_alias.len()
    }

    /// 一个字（拼音，可带声调数字）在 `key` 上唱哪一段：先找原样的别名，再试 `- 字`（CVVC 的词首）、去掉声调数字。
    pub fn find(&self, lyric: &str, key: f64) -> Option<&Entry> {
        let l = borrowed(lyric).0;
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
            // ü 的几种写法（lü、lu:、lv）：录音清单里写 lv
            core_plain.replace('ü', "v").replace("u:", "v"),
            format!("- {}", core_plain.replace('ü', "v").replace("u:", "v")),
            core_plain,
            l.to_lowercase(),
        ];
        let Some(idx) = tries.iter().find_map(|a| self.by_alias.get(a)) else {
            // 唱法（`ni@breathy`）没录：用平常唱的那一条
            return l.split_once('@').and_then(|(word, _)| self.find(word, key));
        };
        // 有 prefix.map 时按它指的那一套；没有（或这个音高它没列）时取录音音高离得最近的
        let want = self.prefer.get(&(key.round() as i32)).copied().unwrap_or(key);
        idx.iter().map(|&i| &self.entries[i]).min_by(|a, b| {
            let d = |e: &Entry| e.pitch.map_or(100.0, |p| (p - want).abs());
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
        let core = borrowed(lyric).0.trim_start_matches('-').trim();
        match self.find(&format!("{core}+"), key) {
            Some(long) if need_ms - e.consonant > 2.0 * avail(e) && avail(long) > avail(e) => Some(long),
            _ => Some(e),
        }
    }

    /// 一个 wav，读入并做基音分析（缓存），重采样到 `sr`。
    pub fn sample(&self, wav: &Path, sr: f64) -> Result<Arc<Sample>, String> {
        if let Some(s) = self.samples.lock().unwrap().get(&(wav.to_path_buf(), sr.to_bits())) {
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
        let s = Arc::new(Sample { marks: cached_marks(wav, &mono, sr), data: mono, codas: Mutex::new(HashMap::new()), flats: Mutex::new(HashMap::new()) });
        self.samples.lock().unwrap().insert((wav.to_path_buf(), sr.to_bits()), s.clone());
        Ok(s)
    }
}

/// 基音标记的算法改了就加一：以前存下来的就不认了。
const MARKS_VERSION: u32 = 1;

/// 一条录音的基音标记存在哪儿：本机的缓存目录里，按录音的路径、大小、改动时间、采样率起名（录音重录了、调了响度就是另一个名字）。
fn marks_file(wav: &Path, sr: f64) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let meta = std::fs::metadata(wav).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (std::path::absolute(wav).ok()?, meta.len(), meta.modified().ok()?, sr.to_bits(), MARKS_VERSION).hash(&mut h);
    Some(crate::plugin::cache_dir().join("ysvocal-marks").join(format!("{:016x}.bin", h.finish())))
}

/// 基音标记：找每个周期要对整条录音做几百次自相关，一条两三秒的录音约 0.3 秒——一首歌七八十个字就是二十多秒，
/// 每次打开混音页、每次渲染都要等。算过的存在本机的缓存目录里，下次直接读。
fn cached_marks(wav: &Path, mono: &[f32], sr: f64) -> Vec<(usize, usize, bool)> {
    let file = marks_file(wav, sr);
    if let Some(bytes) = file.as_ref().and_then(|f| std::fs::read(f).ok()) {
        let marks: Vec<(usize, usize, bool)> = bytes
            .as_chunks::<9>()
            .0
            .iter()
            .map(|b| (u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize, u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize, b[8] != 0))
            .collect();
        // 对不上这条录音的（文件坏了）不用
        if !marks.is_empty() && bytes.len() % 9 == 0 && marks.iter().all(|m| m.0 < mono.len()) {
            return marks;
        }
    }
    let marks = pitch_marks(mono, sr);
    if let Some(file) = file {
        let mut bytes = Vec::with_capacity(marks.len() * 9);
        for &(at, half, voiced) in &marks {
            bytes.extend_from_slice(&(at as u32).to_le_bytes());
            bytes.extend_from_slice(&(half as u32).to_le_bytes());
            bytes.push(u8::from(voiced));
        }
        // 先写到旁边再改名：几个线程、几个进程同时算同一条也不会读到半截
        let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
        if file.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &file);
        }
    }
    marks
}

/// 一条轨要唱的字先一起读进来：每条录音各算各的，几个线程分着做（头一回用这个音源时不用一个字一个字地等）。
pub fn warm(instrument: &str, lyrics: &[(String, u8)], sr: f64) {
    let Some(vb) = instrument.trim().strip_prefix("ysvocal:").and_then(|p| load(&resolve(p)).ok()) else { return };
    let mut wavs: Vec<PathBuf> = lyrics.iter().filter_map(|(l, k)| vb.find(l, f64::from(*k))).map(|e| e.wav.clone()).collect();
    wavs.sort();
    wavs.dedup();
    wavs.retain(|w| !vb.samples.lock().unwrap().contains_key(&(w.clone(), sr.to_bits())));
    if wavs.len() < 2 {
        return;
    }
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(wavs.len()).min(8);
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(wav) = wavs.get(i) else { break };
                let _ = vb.sample(wav, sr);
            });
        }
    });
}

/// 基音周期（样本数）：归一化自相关，40 ms 窗，70–1000 Hz；不够像周期（清音、静音）返回 None。
pub(crate) fn period_at(x: &[f32], at: usize, sr: f64) -> Option<usize> {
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
    /// 输出时刻（样本，相对于这一段）→ 源里的位置：几个拐点，中间连直线。辅音段原速；元音拉长或压短；韵尾原速唱在最后。
    map: Vec<(f64, f64)>,
    /// 源里能用到哪里。
    end: f64,
    /// 这一段已经输出到哪里（样本，相对于这一段的开始），下一粒放在哪里。
    t: f64,
    next_mark: f64,
    key: f64,
    /// 从哪个音高滑进来（上一个字的音高），滑多久（样本）
    from_key: Option<f64>,
    glide: f64,
    /// 滑音（音符写了 `slide`）：从这一刻起滑（元音落拍的时候，不在声母里滑），滑完不冲过头
    glide_at: f64,
    slow: bool,
    /// 这个音自己的揉音深度（音分；音符写了 `vibrato`），没写用音轨的
    vib: Option<f64>,
    /// 滑出（`slide_out`）：从这一刻起、这么长的时间里，音高再挪这么多半音（滑到下一个字的音高上）
    out: Option<(f64, f64, f64)>,
    /// 这之前已经滑完的那些（一个字唱几个音时，一段接一段地滑）：半音。
    out_base: f64,
    gain: f32,
    /// 把元音托平：从源里的这个位置起，每 10 ms 一个增益（见 [`Sample::flatten`]）；过了最后一个就一直用最后那个（韵尾、收声跟着元音末尾走）。
    flat: (f64, Arc<Vec<f32>>),
    /// 淡入长度、松开的时刻（样本，相对于这一段）。
    fade_in: f64,
    release: Option<f64>,
    /// 松开后淡出多久（样本）：被下一个字接上时和下一个字的淡入一样长（交叉淡化），自己收尾时 60 ms
    release_len: f64,
    /// 颤音按这个字从哪一刻算起（长音接力的后一段从字的中间开始）
    vib_offset: f64,
    /// 排完以后停在最后那个位置上（连着唱下一个字时：元音托住，等下一个字接过去），不往收声里走
    hold: bool,
    /// 把声音交给下一个字（见 [`Handoff`]）。
    handoff: Option<Handoff>,
    /// 这一段是什么时候开始的（样本，声部自己的钟）：音高的慢漂按这个钟走，换了字也接得上。
    born: f64,
    /// 一句的头一个字从低处唱上来：（元音落拍的时刻，低多少半音，用多久唱到）。见 [`YsvocalParams::onset`]。
    rise: Option<(f64, f64, f64)>,
    done: bool,
}

/// 音高的慢漂（半音）：人唱一个长音，音高不是一条直线——量真人唱的长音，去掉揉音以后还在慢慢地走，中位每秒 50 音分上下、
/// 起伏十来个音分；录的音源照谱子的音高一丝不动地唱（每秒 9 音分）。三条很慢的正弦（0.47、1.13、2.3 Hz，合起来约 ±12 音分）加在一起，
/// 按声部自己的钟走，不跟着字重新开始。
fn wander(clock: f64, sr: f64) -> f64 {
    let t = clock / sr * std::f64::consts::TAU;
    0.075 * (0.47 * t + 0.6).sin() + 0.05 * (1.13 * t + 2.1).sin() + 0.03 * (2.3 * t + 4.4).sin()
}

/// 浊音接浊音（下一个字是 y w m n l r、零声母）：嗓子不停，这个字的元音一直托到下一个字的声音真的起来为止，
/// 它起来多少、这边让出多少（两边的功率加起来不变），不按固定的时间淡出——每个字录的时候起得快慢不一
///（有的"问"要七八十毫秒才到元音的响度），按固定时间交的话中间就是一个洞。
struct Handoff {
    /// 下一个字从这一段的哪一刻开始（样本，这一段自己的时间）。
    at: f64,
    /// 下一个字的时间映射（它自己的时间 → 它的录音里的位置）。
    map: Vec<(f64, f64)>,
    /// 下一个字的声音起来了多少（0 – 1，只升不降），每 10 ms 一个，从它录音里的 `from` 起。
    from: f64,
    rise: Arc<Vec<f32>>,
    /// 最晚到这一刻（这一段自己的时间）一定交完：还没起来就照平常那样 40 ms 淡出。
    limit: f64,
    /// 到了 `limit` 时让出了多少（之后不再变）。
    frozen: Option<f32>,
}

const RELEASE_S: f64 = 0.06;

/// 一段录音里的几个位置（样本）：开始、先行发声（辅音完、元音落拍的那一刻）、固定段结束、韵尾开始、结束。
#[derive(Clone, Copy, Debug)]
struct Span {
    start: f64,
    beat: f64,
    fixed: f64,
    coda: f64,
    end: f64,
    /// 收声从哪里开始：最后那一下轻下去（比元音轻 6 dB 以上）的地方。连着唱下一个字时不唱这一段。
    release: f64,
    /// 声母那一段几乎没声（比元音轻 12 dB 以上）：有的人唱 m n l r、零声母的字，开口前有一百多毫秒很轻的哼声。
    quiet_onset: bool,
    /// 声母真正听得见是从哪里开始：左边界之后常有一段几乎没声的（塞音成阻的那一下静、开口前的气声），
    /// 比元音轻 26 dB 以上的不算。接在别的字后面唱时从这里起，前面那段空白不放进去（放进去就是字和字之间的一个洞）。
    audible: f64,
    /// 把这一段的元音拉到同一个响度要乘多少：音源里各个字、同一条录音里的前后两遍录得轻重不一（差得出十来 dB），
    /// 不拉平的话一句里有的字突然轻下去。
    level: f32,
}

/// 元音的均方根拉到这么大（约 -11 dBFS，和这类音源原来的录音差不多）。
const VOWEL_RMS: f64 = 0.28;

impl Span {
    fn of(e: &Entry, sample: &Sample, sr: f64) -> Span {
        let ms = sr / 1000.0;
        let len = sample.data.len() as f64;
        let start = (e.offset * ms).min(len - 1.0).max(0.0);
        let end = (if e.cutoff < 0.0 { start - e.cutoff * ms } else { len - e.cutoff * ms }).clamp(start + 1.0, len);
        let fixed = (start + e.consonant * ms).min(end);
        let beat = (start + e.preutter.max(0.0) * ms).min(fixed);
        // 拼音以 -n / -ng 结尾的字（别名里的字母部分；`- ba`、`ren_C4`、`ni@breathy` 这些标记不算）
        let letters: String = e.alias.trim_start_matches(['-', ' ']).chars().take_while(char::is_ascii_lowercase).collect();
        let nasal = letters.len() > 1 && (letters.ends_with('n') || letters.ends_with("ng"));
        let coda = sample.coda(fixed as usize, end as usize, sr, nasal) as f64;
        let coda = coda.clamp(fixed, end);
        let vowel = &sample.data[fixed as usize..(coda.max(fixed + 0.03 * sr).min(end)) as usize];
        let rms = (vowel.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / vowel.len().max(1) as f64).sqrt();
        // 至多减 9 dB、加 20 dB：整个音源录得轻的（话筒离得远、输入音量小，元音在 -30 dBFS 上下）也拉到一样响
        let level = if rms > 1e-4 { (VOWEL_RMS / rms).clamp(0.35, 10.0) } else { 1.0 } as f32;
        // 收声：最后轻下去到没声的那一下，连着唱下一个字时不唱它。
        // 没量到韵尾的字（a、i、u、e 这样一个元音到底的）：`coda` 就是最后那一小段收声的起点。
        // 有韵尾的（-n、-ng、复韵母的后一半）：韵尾要唱，只去掉它最后轻下去的那一截——和韵尾自己最响的地方比
        //（鼻音韵尾本来就比元音轻十来 dB，和元音比的话整个韵尾都被当成收声切掉了），从结尾往前找到响度回到七成（-3 dB）以上的地方。
        let hop = (0.01 * sr) as usize;
        let loud = |at: usize| (sample.data[at..(at + hop).min(sample.data.len())].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / hop as f64).sqrt();
        let plain = (coda - (end - ((end - fixed) * 0.2).min(0.08 * sr)).floor()).abs() < 2.0;
        let release = if plain {
            coda
        } else {
            // 韵尾那一段每 10 ms 的响度。最响处连元音的两成（-14 dB）都不到：那不是韵尾，是唱完以后的底噪，整段不要。
            // 否则从结尾往前找到响度回到最响处七成（-3 dB）以上的地方：前面是韵尾（鼻音平平地哼着的那一段），后面是收声。
            // 一上来就往下掉、没有平的一段（找到的地方离开头不到 40 ms）：整段就是收声。
            // （原来用"中位数不到最响处的一半就整段算收声"来分：鼻音哼一会儿再慢慢收掉的字——圆、人、间、黄——中位数落在收声里，
            //   鼻音被整个当成收声，连着唱的时候就没有了。）
            let top = (coda as usize..(end as usize).saturating_sub(hop)).step_by(hop).map(loud).fold(0.0, f64::max);
            if top < 0.2 * rms {
                coda
            } else {
                let mut release = end;
                while release - hop as f64 > coda && loud((release as usize).saturating_sub(hop)) < 0.7 * top {
                    release -= hop as f64;
                }
                // 找到的那一段比元音轻一半以上、响度还忽高忽低（相邻两帧差出好几 dB）：是唱完以后嗓子里剩的那点气声、
                // 挤出来的尾巴，不是平平哼着的鼻音，也不要
                let frames: Vec<f64> =
                    (coda as usize..(release as usize).saturating_sub(hop)).step_by(hop).map(|at| 20.0 * loud(at).max(1e-9).log10()).collect();
                let mean = frames.iter().sum::<f64>() / frames.len().max(1) as f64;
                let wobble = (frames.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / frames.len().max(1) as f64).sqrt();
                if release - coda < 0.04 * sr || (top < 0.5 * rms && wobble > 2.5) {
                    coda
                } else {
                    release
                }
            }
        };
        let onset = &sample.data[start as usize..(beat.max(start + 1.0)) as usize];
        let onset_rms = (onset.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / onset.len().max(1) as f64).sqrt();
        let quiet_onset = beat - start > 0.03 * sr && onset_rms < 0.25 * rms;
        // 从元音落拍的那一刻往前找：一直有声的那一段是声母；碰到没声的地方就到头了（再往前偶尔有一下咂嘴、吸气，不算）
        let mut audible = beat;
        while audible - hop as f64 >= start && loud((audible - hop as f64) as usize) >= 0.05 * rms {
            audible -= hop as f64;
        }
        // 留 10 ms 的起头
        let audible = (audible - 0.01 * sr).max(start);
        Span { start, beat, fixed, coda, end, release, quiet_onset, audible, level }
    }
}

/// 把一段元音和它的韵尾排进 `room` 这么长的输出里（样本）：韵尾原速唱在最后（放不下时至多快到一倍半、再不够就只留它的后一段），
/// 前面的元音拉长或压短（至多三倍快）。返回从 `at`（输出时刻）、`from`（源位置）接着排的拐点。
fn lay_vowel(map: &mut Vec<(f64, f64)>, at: f64, from: f64, coda: f64, end: f64, room: f64) {
    let tail = end - coda;
    // 韵尾至多占一半（很短的字：四成五），原速；放不下就压到一倍半快
    let tail_out = tail.min((room * 0.5).max(tail / 1.5).min(room * 0.6));
    let body = (room - tail_out).max(0.0);
    let have = (coda - from).max(1.0);
    // 元音压得太狠（三倍快以上）不如少唱一截：从开头唱 body 那么长的三倍，然后直接接韵尾
    let reach = from + have.min(body * 3.0);
    map.push((at + body, reach.min(coda)));
    // 元音没唱完就接韵尾：中间跳过的那一截在几粒之内滑过去（粒是按源位置取的，跳一下不会咔嗒，只是音色变得快）
    if reach < coda - 1.0 {
        map.push((at + body + 1.0, coda));
    }
    map.push((at + room.max(body + 2.0), end - 1.0));
}

impl Segment {
    /// 输出时刻 `t`（这一段内）对应源里的哪里。
    fn source_at(&self, t: f64) -> f64 {
        let m = &self.map;
        let i = m.partition_point(|p| p.0 <= t);
        if i == 0 {
            return m[0].1;
        }
        if i == m.len() {
            // 排完以后原速往下，到头为止；托住的就停在那儿
            return if self.hold { m[i - 1].1 } else { (m[i - 1].1 + (t - m[i - 1].0)).min(self.end - 1.0) };
        }
        let ((t0, s0), (t1, s1)) = (m[i - 1], m[i]);
        s0 + (s1 - s0) * (t - t0) / (t1 - t0).max(1e-9)
    }

    /// 正在滑出去的那一段，在时刻 `t` 滑了多少（半音）。
    fn out_now(&self, t: f64) -> f64 {
        self.out.map_or(0.0, |(at, len, semis)| {
            let x = ((t - at) / len.max(1.0)).clamp(0.0, 1.0);
            semis * x * x * (3.0 - 2.0 * x)
        })
    }

    /// 输出时刻 `t` 的音高（MIDI，带小数）：滑进来、颤音。
    fn pitch_at(&self, t: f64, p: &YsvocalParams, sr: f64) -> f64 {
        let mut k = self.key;
        if let Some(from) = self.from_key {
            let u = t - self.glide_at;
            if u < self.glide {
                let x = (u / self.glide).max(0.0);
                let s = x * x * (3.0 - 2.0 * x);
                k = from + (self.key - from) * s;
            } else if u < self.glide * 2.5 && !self.slow {
                // 到了以后稍微冲过一点再回来（往上滑冲高、往下滑冲低），约八分之一的音程，最多 30 音分
                let x = (u - self.glide) / (self.glide * 1.5);
                let over = ((self.key - from) * 0.12).clamp(-0.3, 0.3);
                k += over * (std::f64::consts::PI * x).sin();
            }
        }
        k += self.out_base + self.out_now(t);
        k += p.drift * wander(self.born + t, sr);
        if let Some((at, semis, len)) = self.rise {
            // 落拍之前（声母里）在低处，落拍以后唱上来
            let x = ((t - at) / len.max(1.0)).clamp(0.0, 1.0);
            k -= semis * (1.0 - x * x * (3.0 - 2.0 * x));
        }
        let delay = p.vibrato_delay * sr;
        let t = t + self.vib_offset;
        let depth = self.vib.unwrap_or(p.vibrato_depth);
        if depth > 0.0 && t > delay {
            // 揉音不是一条齐整的正弦：0.3 秒里起到六成，再用一秒多慢慢到满（越唱越深）；快慢、深浅各自慢慢地晃
            //（按声部的钟，两个音不会晃得一样）。量过的真人（没学过声乐）长音里基本不揉，只有慢漂——"晃多少"没有他的数可照，
            // 取的是声乐文献里常说的量级：一个音里快慢差百分之五六，深浅差一两成。
            let u = (t - delay) / sr;
            let grow = 0.6 * (u / 0.3).min(1.0) + 0.4 * ((u - 0.3) / 1.2).clamp(0.0, 1.0);
            let c = (self.born + t) / sr * std::f64::consts::TAU;
            let uneven = 1.0 + 0.15 * (0.31 * c + 1.3).sin();
            // 快慢的晃动加在相位上：相位多走、少走 0.05 × 速度 ÷ 0.7 Hz 的一小段，相当于速度 ±5%
            let phase = std::f64::consts::TAU * p.vibrato_rate * u + 0.05 * p.vibrato_rate / 0.7 * (0.7 * c + 0.4).sin();
            k += depth / 100.0 * grow * uneven * phase.sin();
        }
        k
    }
}

/// 一句的头一个字用多久从低处唱到音上（秒）。量真人唱的 37 处句首：嗓音一出来低一两个全音，0.2 秒时还差 40 音分，0.25 秒到。
const ONSET_S: f64 = 0.25;

/// 歌声音源声部的唱法参数（`instrument_params`）。
#[derive(Clone, Copy, Debug)]
pub struct YsvocalParams {
    /// 相邻两个字之间滑音的时间（秒）；0 不滑。
    pub glide: f64,
    /// 颤音深度（音分，单边）、速度（Hz）、长音从开始多久之后才颤（秒）。
    pub vibrato_depth: f64,
    pub vibrato_rate: f64,
    pub vibrato_delay: f64,
    /// 音高的慢漂有多大（1 = 照真人量的那么多，0 = 一丝不动）。
    pub drift: f64,
    /// 一句的头一个字从低多少半音的地方唱上来（0 = 直接唱在音上）。
    pub onset: f64,
}

impl Default for YsvocalParams {
    fn default() -> Self {
        Self { glide: 0.07, vibrato_depth: 28.0, vibrato_rate: 5.6, vibrato_delay: 0.35, drift: 1.0, onset: 1.2 }
    }
}

/// 参数说明（`muser instruments` 和校验用）。
pub const PARAMS: &[(&str, f64, f64, &str)] = &[
    ("glide", 0.0, 0.4, "Seconds the pitch takes to slide from the previous syllable into this one (a small overshoot follows); 0 jumps"),
    ("vibrato_depth", 0.0, 150.0, "Vibrato depth in cents either way on held notes; 0 none"),
    ("vibrato_rate", 2.0, 9.0, "Vibrato rate in Hz"),
    ("vibrato_delay", 0.0, 3.0, "Seconds a note is held straight before the vibrato fades in"),
    (
        "onset",
        0.0,
        4.0,
        "Semitones below the note that the first syllable of a phrase starts from, rising to the note in a quarter of a second, as singers do (measured on a singer: 1.2 to 2.6); 0 starts on the note. A note with its own scoop, bend or slide is left alone",
    ),
    (
        "phrasing",
        0.0,
        2.0,
        "How much a phrase is shaped in loudness as a singer shapes it: about 1 dB up through its first half, easing down over its last third and into its last note (1 = as measured on a singer, 0 = every note as written)",
    ),
    (
        "drift",
        0.0,
        3.0,
        "How much the pitch wanders slowly inside a note, as a singer's does (1 = as measured on a singer, about 12 cents either way; 0 = dead straight)",
    ),
];

impl YsvocalParams {
    pub fn apply(&mut self, params: &muser_core::InstrumentParams) -> Result<(), String> {
        for (k, v) in params {
            let Some(&(_, lo, hi, _)) = PARAMS.iter().find(|p| p.0 == k.as_str()) else {
                return Err(format!(
                    "'{k}' is not a parameter of ysvocal voicebanks (they have: {})",
                    PARAMS.iter().map(|p| p.0).collect::<Vec<_>>().join(", ")
                ));
            };
            let x = v.as_f64().ok_or_else(|| format!("{k}: expected a number"))?;
            if !(lo..=hi).contains(&x) {
                return Err(format!("{k}: {x} is out of range {lo} – {hi}"));
            }
            match k.as_str() {
                "glide" => self.glide = x,
                "vibrato_depth" => self.vibrato_depth = x,
                "vibrato_rate" => self.vibrato_rate = x,
                "drift" => self.drift = x,
                "onset" => self.onset = x,
                // 句子的强弱走向在渲染器里做（它看得见整句）
                "phrasing" => {}
                _ => self.vibrato_delay = x,
            }
        }
        Ok(())
    }
}

/// 歌声音源的一个声部（单音：新字来了，上一个字淡出）。
pub struct YsvocalVoice {
    bank: Arc<Voicebank>,
    sr: f64,
    pending: Option<(String, u64, u64)>,
    segments: Vec<Segment>,
    key: Option<u8>,
    /// 下一个要唱的字后面紧接着另一个字（渲染器在 lyric 之前给）
    joins: bool,
    bend: f64,
    tuning: Option<manguebyte::dsp::Tuning>,
    /// 叠加用的缓冲：一粒会跨到下一块，先叠在这里，送出一块就往前挪一块。
    acc: Vec<f32>,
    params: YsvocalParams,
    /// 上一个字的音高和它停在哪一刻（样本，绝对）：紧接着的下一个字从这里滑进来。
    last: Option<(f64, f64)>,
    clock: f64,
    /// 按下还没松开的键（按先后）
    downs: Vec<u8>,
    /// 上一个字滑出去（`slide_out`）滑到了哪个音高：下一个字从那儿起
    slid_to: Option<f64>,
    /// 下一个音揉多深（音分；CC1，起音之前给）
    vib_next: Option<f64>,
    /// 表情（CC11）：要去的增益、现在的增益。一个音之内的渐强渐弱。
    expression: (f32, f32),
}

impl YsvocalVoice {
    pub fn new(bank: Arc<Voicebank>) -> Self {
        Self {
            bank,
            sr: 48_000.0,
            pending: None,
            segments: Vec::new(),
            key: None,
            joins: false,
            bend: 0.0,
            tuning: None,
            acc: Vec::new(),
            params: YsvocalParams::default(),
            last: None,
            clock: 0.0,
            downs: Vec::new(),
            slid_to: None,
            vib_next: None,
            expression: (1.0, 1.0),
        }
    }

    pub(crate) fn lyric(&mut self, text: &str, frames: u64, lead: u64) {
        self.pending = Some((text.to_string(), frames, lead));
    }

    pub(crate) fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        let Some((text, frames, lead)) = self.pending.take() else { return };
        let key = f64::from(note.key);
        let need_ms = (lead + frames) as f64 / self.sr * 1000.0;
        let Some(e) = self.bank.find_for(&text, key, need_ms).cloned() else {
            crate::trace(|| format!("ysvocal: '{text}' is not in the voicebank"));
            return;
        };
        crate::trace(|| format!("ysvocal: '{text}' on {key} for {need_ms:.0} ms -> {} ({})", e.alias, e.wav.display()));
        let sample = match self.bank.sample(&e.wav, self.sr) {
            Ok(s) => s,
            Err(err) => {
                crate::trace(|| format!("ysvocal: {err}"));
                return;
            }
        };
        let ms = self.sr / 1000.0;
        let mut a = Span::of(&e, &sample, self.sr);
        let flat_a = (a.fixed, sample.flatten(a.fixed as usize, a.coda as usize, self.sr));
        crate::trace(|| {
            format!(
                "ysvocal:   span (ms in the recording): start {:.0} audible {:.0} beat {:.0} fixed {:.0} coda {:.0} release {:.0} end {:.0}; level x{:.2}, quiet onset {}",
                a.start / ms, a.audible / ms, a.beat / ms, a.fixed / ms, a.coda / ms, a.release / ms, a.end / ms, a.level, a.quiet_onset
            )
        });
        // 每个字只有从静音起唱的一遍的音源（不是 CVVC）：声母前面那段空白不唱（见 Span::audible），渲染器给的提前量也是按这个算的
        // 连续音的那一段（`a か`）也这样：清辅音成阻的那一下静之前是前一拍的元音，留着它的话前一个字要提早让出来、
        // 一个字里多一次换录音（量过：响度一下跳 3 dB 以上的从每秒 1.0 次到 2.4 次）；浊辅音、元音开头的没有那一下静，前一拍的元音本来就留着
        if !self.bank.is_cvvc() {
            a.start = a.audible;
        }
        let total = (lead + frames) as f64;
        // 辅音在输出里多长：录音里的长度；渲染器给的提前量比它短（唱得快，见渲染器）就唱快一点，至多快到两倍半
        let cons = if lead > 0 { (a.beat - a.start).min((lead as f64).max((a.beat - a.start) / 2.5)) } else { a.beat - a.start };
        // 紧接着上一个字（中间空不到 0.15 秒）：从上一个字的音高滑进来
        // 上一个字滑出去过（`slide_out`）：已经滑到的那个音高就是起点
        let fresh = self.slid_to.is_none() && !self.last.is_some_and(|(_, at)| self.clock - at < 0.15 * self.sr);
        let from_key = match self.slid_to.take() {
            Some(k) => Some(k),
            None => self.last.filter(|&(_, at)| self.clock - at < 0.15 * self.sr).map(|(k, _)| k),
        }
        .filter(|&k| (k - key).abs() > 0.01);
        // 重叠是和上一个字交叉淡化的长度：前面没有还在响的字（一句的开头）就不淡入，免得把开头的声母（x、s、sh 这些擦音）压掉
        let crossing = self.segments.iter().any(|s| s.release.is_none() || s.release.is_some_and(|r0| s.t - r0 < s.release_len));
        // 从静音起唱的那一遍（`- ba`）：不淡入（不然声母被压掉），前一个字在它开始时 30 ms 收掉
        let from_silence = e.alias.starts_with('-');
        let fade = if crossing && !from_silence { (e.overlap.max(10.0) * ms).min(total * 0.5) } else { 0.003 * self.sr };
        // 软的声母（m n l r、零声母、y w）：前一个字的元音托到这个字的声母唱完，再在 40 ms 里交给它的元音，中间不留空
        // 只在这个字的声母那一段真的没什么声的时候这样做：声母录得实的（哼声够响），托着前面的元音反倒把它盖住了
        // CVVC 音源（有 presamp.ini）字和字之间有自己录的过渡，不用这一套
        let plain_bank = !self.bank.is_cvvc();
        let soft = plain_bank && from_silence && soft_initial(&text) && a.quiet_onset;
        let hand_over = if soft {
            0.05 * self.sr
        } else if from_silence {
            0.03 * self.sr
        } else {
            fade
        };
        // 后面紧接着另一个字：不唱收声的那一下（轻下去到没声），唱到收声之前，由下一个字接过去
        let joins = std::mem::take(&mut self.joins) && plain_bank;
        // 浊音接浊音（这个字开头是软的，前面有还在唱的字）：前面的字不按时间淡出，看着这个字起来多少让多少（见 Handoff）
        let yielding = plain_bank && from_silence && soft_initial(&text) && crossing;
        let mut givers: Vec<usize> = Vec::new();
        for (i, s) in self.segments.iter_mut().enumerate() {
            if s.release.is_none() {
                if yielding {
                    givers.push(i);
                } else {
                    s.release = Some(s.t + if soft { cons } else { 0.0 });
                    s.release_len = hand_over;
                }
            }
        }
        let born = self.segments.len();
        // 接力：从静音起唱的那一遍（`- ba`）是两个字连着录的头一个，后面紧跟着第二个字的声母——它的元音短，
        // 韵尾（-n、-ng、复韵母的后一半）也被后面的声母带跑了（shang 听着是 sha，gen 是 ge）。音源有同一个字的长录音（`ba+`，
        // 第二个字，一直唱到收声）时：起头这一遍唱声母和元音的开头（介音到元音的过渡 i→a、u→a 在这里，原速），
        // 再交叉淡化到长录音的元音里接着唱、拉长或压短，最后是长录音自己完整的韵尾。长音、短音都这样接；
        // 只有短到放不下（声母之后不到 0.1 秒）才只唱起头这一遍。（让语音识别听写 488 个字比过：短音不接力错 163 个，接力错 129 个；
        // 原来只给长音接力时，其中 242 个字错 90 个，现在 58 个。韵尾占一半左右，占三成五或六成五都差不多。）
        let xfade = (0.05 * self.sr).min((total - cons) * 0.3).max(0.01 * self.sr);
        let relay = from_silence
            .then(|| {
                // 借音（`jie>ye`）：接到借的那个字的长录音上（没有长的就用它句中的那一遍）
                let (head, body) = borrowed(&text);
                let core = body.unwrap_or(head).trim_start_matches('-').trim();
                (total - cons > 0.1 * self.sr)
                    .then(|| {
                        self.bank
                            .find(&format!("{core}+"), key)
                            .or_else(|| body.and_then(|_| self.bank.find(core, key)).filter(|e| !e.alias.starts_with('-')))
                            .cloned()
                    })
                    .flatten()
            })
            .flatten()
            .and_then(|e2| self.bank.sample(&e2.wav, self.sr).ok().map(|s2| (Span::of(&e2, &s2, self.sr), e2, s2)));
        let vib = self.vib_next.take();
        // 重音（`accent`）：这个字响两分贝
        let gain = velocity.clamp(0.0, 1.0).powf(0.8) * if accent { 1.26 } else { 1.0 };
        let glide = (self.params.glide * self.sr).max(1.0);
        match relay {
            Some((b, e2, s2)) => {
                let flat_b = (b.fixed, s2.flatten(b.fixed as usize, b.coda as usize, self.sr));
                // 声母之后还有多少：一半以内给长录音的韵尾，起头这一遍的元音开头至多唱到它自己的韵尾之前
                let room = total - cons;
                let tail = (b.end - b.coda).min((room * 0.5).max((b.end - b.coda) / 1.5).min(room * 0.6));
                let head = (a.coda - a.beat - xfade).min(room - tail - xfade).max(0.02 * self.sr);
                // 借音：起头这一遍的元音是不要的那个，只唱声母和刚出元音的那一下就接过去
                let head = if borrowed(&text).1.is_some() { head.min(0.04 * self.sr) } else { head };
                let t1 = cons + head;
                crate::trace(|| format!("ysvocal:   relay into {} after {:.0} ms (coda {:.0} ms)", e2.alias, t1 / ms, (b.end - b.coda) / ms));
                self.segments.push(Segment {
                    sample,
                    map: vec![(0.0, a.start), (cons, a.beat), (t1 + xfade, a.beat + head + xfade)],
                    end: a.end,
                    t: 0.0,
                    next_mark: 0.0,
                    key,
                    from_key,
                    glide,
                    glide_at: 0.0,
                    slow: false,
                    vib,
                    out: None,
                    out_base: 0.0,
                    gain: gain * a.level,
                    flat: flat_a.clone(),
                    fade_in: fade,
                    release: Some(t1),
                    release_len: xfade,
                    vib_offset: 0.0,
                    hold: false,
                    handoff: None,
                    born: self.clock,
                    rise: None,
                    done: false,
                });
                // 从长录音元音里相当于唱到哪儿接上：起头那一遍元音已经唱了的那一段（至多到它元音的四成）
                let vowel = b.fixed.min(b.coda - 1.0);
                let s0 = vowel + head.min((b.coda - vowel) * 0.4);
                let mut map = vec![(0.0, s0)];
                let b_end = if joins { b.release } else { b.end };
                lay_vowel(&mut map, 0.0, s0, b.coda.min(b_end - 1.0), b_end, (total - t1).max(2.0));
                self.segments.push(Segment {
                    sample: s2,
                    map,
                    end: b.end,
                    t: -t1,
                    next_mark: 0.0,
                    key,
                    from_key: None,
                    glide: 1.0,
                    glide_at: 0.0,
                    slow: false,
                    vib,
                    out: None,
                    out_base: 0.0,
                    gain: gain * b.level,
                    flat: flat_b,
                    fade_in: xfade,
                    release: None,
                    release_len: RELEASE_S * self.sr,
                    vib_offset: t1,
                    hold: joins,
                    handoff: None,
                    born: self.clock,
                    rise: None,
                    done: false,
                });
            }
            None => {
                // 一段唱完：固定段（声母、元音的开头）原速，放不下时声母之后的那一小段压短；然后元音、韵尾
                let fixed = (cons + a.fixed - a.beat).min(cons + (total - cons) * 0.5).max(cons);
                let mut map = vec![(0.0, a.start), (cons, a.beat)];
                if fixed > cons + 1.0 {
                    map.push((fixed, a.fixed));
                }
                let a_end = if joins { a.release } else { a.end };
                lay_vowel(&mut map, fixed, a.fixed, a.coda.max(a.fixed).min(a_end - 1.0), a_end, (total - fixed).max(2.0));
                self.segments.push(Segment {
                    sample,
                    map,
                    end: a.end,
                    t: 0.0,
                    next_mark: 0.0,
                    key,
                    from_key,
                    glide,
                    glide_at: 0.0,
                    slow: false,
                    vib,
                    out: None,
                    out_base: 0.0,
                    gain: gain * a.level,
                    flat: flat_a.clone(),
                    fade_in: fade,
                    release: None,
                    release_len: RELEASE_S * self.sr,
                    vib_offset: 0.0,
                    hold: joins,
                    handoff: None,
                    born: self.clock,
                    rise: None,
                    done: false,
                });
            }
        }
        // 一句的头一个字（前面 0.15 秒以上没有声音）：从低处唱上来。音符自己写了上滑、画了弯音、写了滑音的不加（见 process / slide）
        if fresh && self.params.onset > 0.0 && self.bend.abs() < 0.01 {
            let len = (ONSET_S * self.sr).min((total - cons) * 0.4);
            for s in &mut self.segments[born..] {
                // 接力的后一段从字的中间开始（它的 t 是负的）：按同一个时刻算
                s.rise = Some((cons + s.t, self.params.onset, len));
            }
        }
        if !givers.is_empty() {
            // 这个字要到的响度：声母哼得实的（m n l r 录得响）到哼声的响度就算起来了，不然到元音的响度
            let vowel = VOWEL_RMS / f64::from(a.level).max(1e-6);
            let onset = &self.segments[born].sample.data[a.start as usize..(a.beat.max(a.start + 1.0)) as usize];
            let hum = (onset.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / onset.len().max(1) as f64).sqrt();
            let target = if !a.quiet_onset && a.beat - a.start > 0.03 * self.sr { hum.min(vowel) } else { vowel };
            let to = (a.fixed + 0.3 * self.sr).min(a.coda.max(a.fixed + 1.0));
            let rise = Arc::new(self.segments[born].sample.rise(a.start as usize, to as usize, target, self.sr));
            let map = self.segments[born].map.clone();
            for i in givers {
                let s = &mut self.segments[i];
                s.handoff = Some(Handoff { at: s.t, map: map.clone(), from: a.start, rise: rise.clone(), limit: s.t + cons + 0.25 * self.sr, frozen: None });
            }
        }
        self.key = Some(note.key);
        self.downs.push(note.key);
        self.last = Some((key, f64::MAX));
    }

    /// 滑音。`key` 就是刚起的这个字的音高：滑进来（音符写了 `slide`）——从上一个字的音高起，元音落拍以后用 `frames` 这么长慢慢滑到，
    /// 不冲过头。`key` 是别的音高：滑出去（`slide_out`）——正在唱的字在最后 `frames` 里滑到那个音高上，下一个字从那儿接着唱，不再滑一遍。
    pub(crate) fn slide(&mut self, key: u8, frames: u64) {
        let key = f64::from(key);
        let frames = (frames as f64).max(1.0);
        if self.key.is_some_and(|k| (f64::from(k) - key).abs() < 0.01) && self.segments.last().is_some_and(|s| s.t <= 1.0) {
            // 刚起的这个字的各段（接力的两段都算）
            let born = self.segments.iter().rev().take_while(|s| s.t <= 1.0).count();
            let n = self.segments.len();
            let from = self.segments[n - born].from_key;
            // 落拍的时刻：头一段的声母有多长（它的时间映射的第二个拐点）
            let beat = self.segments[n - born].map.get(1).map_or(0.0, |p| p.0);
            for s in &mut self.segments[n - born..] {
                s.rise = None;
                s.from_key = from;
                s.glide = frames;
                // 接力的后一段从字的中间开始（它的 t 是负的）：按同一个时刻算
                s.glide_at = beat - s.vib_offset;
                s.slow = true;
            }
        } else {
            // `frames` 是 0：照平常换音的快慢（`glide`）。前面已经滑过的（一个字唱几个音）记下来，从现在的音高接着滑。
            let frames = if frames < 1.5 { (self.params.glide * self.sr).max(1.0) } else { frames };
            for s in self.segments.iter_mut().filter(|s| s.release.is_none() || s.release.is_some_and(|r| r > s.t)) {
                s.out_base += s.out_now(s.t);
                s.out = Some((s.t, frames, key - s.key - s.out_base));
            }
            if let Some(last) = &mut self.last {
                last.0 = key;
            }
            self.slid_to = Some(key);
        }
    }

    /// 往下一个字的音高靠过去一小段（往上两成半、往下一成，照真人量的），用 `frames` 这么长；下一个字从靠到的地方接着滑。
    pub(crate) fn lean(&mut self, key: u8, frames: u64) {
        let (key, frames) = (f64::from(key), (frames as f64).max(1.0));
        let mut reached = None;
        for s in self.segments.iter_mut().filter(|s| s.release.is_none()) {
            s.out_base += s.out_now(s.t);
            let gap = key - s.key - s.out_base;
            let step = gap * if gap > 0.0 { 0.25 } else { 0.1 };
            s.out = Some((s.t, frames, step));
            reached = Some(s.key + s.out_base + step);
        }
        if let Some(k) = reached {
            self.slid_to = Some(k);
        }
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
        if bend.abs() >= 0.01 {
            // 这个音自己有弯音（写了上滑、画了曲线）：照它的走，不再加"从低处唱上来"
            self.segments.iter_mut().for_each(|s| s.rise = None);
        }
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
                let lift = {
                    let (from, curve) = (&s.flat.0, &s.flat.1);
                    let x = (src - from) / (0.01 * sr);
                    if curve.is_empty() || x <= 0.0 {
                        1.0
                    } else {
                        let i = (x.floor() as usize).min(curve.len() - 1);
                        let j = (i + 1).min(curve.len() - 1);
                        curve[i] + (curve[j] - curve[i]) * (x - x.floor()).min(1.0) as f32
                    }
                };
                // 正在把声音交给下一个字：它起来多少，这边让出多少
                let mut give = 1f32;
                let mut timed_out = false;
                if let Some(h) = &s.handoff {
                    let local = tm - h.at;
                    if let Some(f) = h.frozen {
                        give = f;
                    } else if local >= 0.0 {
                        let k = h.map.partition_point(|p| p.0 <= local);
                        let src = if k == 0 {
                            h.map[0].1
                        } else if k == h.map.len() {
                            h.map[k - 1].1 + (local - h.map[k - 1].0)
                        } else {
                            let ((t0, s0), (t1, s1)) = (h.map[k - 1], h.map[k]);
                            s0 + (s1 - s0) * (local - t0) / (t1 - t0).max(1e-9)
                        };
                        let x = ((src - h.from) / (0.01 * sr)).max(0.0);
                        let up = if h.rise.is_empty() || x >= (h.rise.len() - 1) as f64 {
                            1.0
                        } else {
                            let i = x.floor() as usize;
                            h.rise[i] + (h.rise[i + 1] - h.rise[i]) * (x - x.floor()) as f32
                        };
                        give = (1.0 - up * up).max(0.0).sqrt();
                        if up >= 0.995 {
                            s.done = true;
                            break;
                        }
                        timed_out = local + h.at > h.limit;
                    }
                }
                if timed_out {
                    if let Some(h) = &mut s.handoff {
                        h.frozen = Some(give);
                    }
                    s.release.get_or_insert(tm);
                    s.release_len = 0.04 * sr;
                }
                let env = (fade * release) as f32 * s.gain * lift * give;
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
        // 表情：十毫秒上下跟过去（一下子变会咔嗒）
        let k = (1.0 - (-1.0 / (0.01 * self.sr)).exp()) as f32;
        for v in out.iter_mut() {
            self.expression.1 += (self.expression.0 - self.expression.1) * k;
            *v *= self.expression.1;
        }
        self.acc.drain(..n);
        self.acc.resize(keep, 0.0);
        self.segments.retain(|s| !s.done);
        self.clock += n as f64;
    }
}

/// 音轨乐器：`ysvocal:<目录>`。
pub(crate) struct Ysvocal {
    voice: YsvocalVoice,
    mono: Vec<f32>,
}

impl Ysvocal {
    pub fn new(bank: Arc<Voicebank>, params: YsvocalParams) -> Self {
        let mut voice = YsvocalVoice::new(bank);
        voice.params = params;
        Self { voice, mono: Vec::new() }
    }
}

impl crate::instrument::Playable for Ysvocal {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.voice.sr = spec.sample_rate;
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        self.voice.note_on(note, velocity, accent);
    }
    fn slide(&mut self, key: u8, frames: u64) {
        self.voice.slide(key, frames);
    }
    fn lean(&mut self, key: u8, frames: u64) {
        self.voice.lean(key, frames);
    }
    fn note_off(&mut self, note: NoteRef, _velocity: f32) {
        self.voice.note_off(note);
    }
    fn lyric(&mut self, text: &str, frames: u64, lead: u64) {
        self.voice.lyric(text, frames, lead);
    }
    fn lyric_joins(&mut self, next: bool) {
        self.voice.joins = next;
    }
    fn midi(&mut self, message: MidiMessage) {
        match message {
            MidiMessage::PitchBend { value, .. } => self.voice.bend = f64::from(value) / 8192.0 * 2.0,
            // CC1：下一个音揉多深（音分）；CC11：表情，100 是原来的响度，增益按 (值/100)² 走
            MidiMessage::ControlChange { controller: 1, value, .. } => self.voice.vib_next = Some(f64::from(value)),
            MidiMessage::ControlChange { controller: 11, value, .. } => self.voice.expression.0 = (f32::from(value) / 100.0).powi(2),
            _ => {}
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

/// 音轨的乐器是不是歌声音源（`ysvocal:`）。
pub fn is_ysvocal(instrument: &str) -> bool {
    instrument.trim().starts_with("ysvocal:")
}

/// CVVC：相邻两个字怎么接。下一个字是零声母或 y / w 开头时，插进录好的过渡段（`ai y`、`ou w`），占前一个字最后的 0.1 秒
/// （再往前是它的先行发声）；下一个字有声母时，它改用从静音起唱的那一遍（`- ba`），声母完整。鼻韵母后面、放不下过渡段的短字不加过渡。
/// `spb` 给出某一拍上每拍多少秒。音源没有 presamp.ini（或没有这些段）时什么也不加。
pub fn add_transitions(instrument: &str, notes: &mut Vec<muser_core::Note>, spb: impl Fn(f64) -> f64) {
    let Some(vb) = instrument.trim().strip_prefix("ysvocal:").and_then(|p| load(&resolve(p)).ok()) else { return };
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
            .get(&borrowed(&lyric).1.unwrap_or(borrowed(&lyric).0).trim_start_matches('-').trim().chars().filter(|c| !c.is_ascii_digit()).collect::<String>())
            .is_some_and(|v| v.ends_with('n') || v.ends_with("ng"));
        // 下一个字有真正的声母（b p m f d t n l g k h j q x zh ch sh r z c s）时也不加过渡：过渡段里的声母在它的末尾，
        // 下一个字一开始，过渡段就和它交叉淡出，声母只剩个头（"故乡"的 x 听不见）；改用下一个字从静音起唱的那一遍，声母完整。
        // 过渡只用在零声母和 y / w 开头的字前面（元音接元音，连得最顺）
        let consonant_next = tied.as_ref().and_then(|m| m.lyric.as_deref()).is_some_and(|l| {
            let core: String = borrowed(l).0.trim_start_matches('-').trim().chars().filter(|c| !c.is_ascii_digit()).collect();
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
            let core: String = borrowed(next).0.chars().filter(|c| !c.is_ascii_digit()).collect();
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

/// 是不是连续音的那种别名：前一拍的元音（a i u e o n）+ 空格 + 假名（`a か`）。
fn is_link_alias(alias: &str) -> bool {
    let mut c = alias.chars();
    matches!((c.next(), c.next(), c.next()), (Some(v), Some(' '), Some(k)) if "aiueon".contains(v) && ('\u{3041}'..='\u{3096}').contains(&k))
}

/// 连续音的音源（日语 VCV：别名 `a か`，录的是从前一拍的元音唱进这一拍）：紧接着前一拍唱的假名改用这一段，
/// 前一拍的元音到这一拍的辅音是录下来的过渡，不是两段从静音起唱的录音硬接。前面是空的（一句的开头、促音之后）、
/// 或音源没录这一对的，照旧用从静音起唱的那一遍（`- か` / `か`）。`gap` 是"紧接着"至多隔多少拍。
pub fn add_vcv(instrument: &str, notes: &mut [muser_core::Note], gap: f64) {
    let Some(vb) = instrument.trim().strip_prefix("ysvocal:").and_then(|p| load(&resolve(p)).ok()) else { return };
    if !vb.is_vcv() {
        return;
    }
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by(|&a, &b| notes[a].start.0.total_cmp(&notes[b].start.0));
    // 前一拍：唱到哪儿（拍）、它的元音
    let mut prev: Option<(f64, char)> = None;
    for i in order {
        let Some(l) = notes[i].lyric.clone() else { continue };
        let end = notes[i].start.0 + notes[i].length.0;
        if l.trim() == "+" {
            if let Some(p) = prev.as_mut() {
                p.0 = p.0.max(end);
            }
            continue;
        }
        let vowel = crate::japanese::morae(&l).filter(|m| m.len() == 1 && crate::japanese::kana_morae(&l).is_some()).and_then(|m| m[0].chars().last());
        if let (Some((at, v)), Some(_)) = (prev, vowel) {
            let alias = format!("{v} {}", l.trim());
            if notes[i].start.0 - at <= gap + 1e-9 && vb.by_alias.contains_key(&alias) {
                notes[i].lyric = Some(alias);
            }
        }
        prev = vowel.filter(|c| "aiueon".contains(*c)).map(|c| (end, c));
    }
}

/// `lyric` 这个字是不是软声母、而且录音里声母那一段几乎没声（见 [`Span`]）：接在别的字后面时，它的声母只占几十毫秒。
pub fn quiet_onset(instrument: &str, lyric: &str, key: u8, sr: f64) -> bool {
    if !soft_initial(lyric) {
        return false;
    }
    let Some(vb) = instrument.trim().strip_prefix("ysvocal:").and_then(|p| load(&resolve(p)).ok()) else { return false };
    let Some(e) = vb.find(lyric, f64::from(key)).filter(|_| !vb.is_cvvc()) else { return false };
    vb.sample(&e.wav, sr).is_ok_and(|s| Span::of(e, &s, sr).quiet_onset)
}

/// 唱 `lyric` 时辅音提前多久（秒）：那一段的先行发声；不是 CVVC 的音源里去掉声母前面几乎没声的那一段（见 [`Span`]）。
/// 找不到音源或这个字时为 0。
pub fn lead_seconds(instrument: &str, lyric: &str, key: u8, sr: f64) -> f64 {
    let Some(vb) = instrument.trim().strip_prefix("ysvocal:").and_then(|p| load(&resolve(p)).ok()) else { return 0.0 };
    let Some(e) = vb.find(lyric, f64::from(key)) else { return 0.0 };
    if !vb.is_cvvc() {
        if let Ok(s) = vb.sample(&e.wav, sr) {
            let a = Span::of(e, &s, sr);
            return (a.beat - a.audible).max(0.0) / sr;
        }
    }
    e.preutter.max(0.0) / 1000.0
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
    fn finds_where_the_coda_begins() {
        // 0.5 秒的 "a"（共振峰 800、1200 Hz），接 0.25 秒的鼻音（只剩 250 Hz 附近、轻一半）：韵尾应当找在 0.5 秒附近
        let sr = 48_000.0;
        let n = (0.75 * sr) as usize;
        let res = |f: f64, bw: f64| {
            let r = (-std::f64::consts::PI * bw / sr).exp();
            (2.0 * r * (std::f64::consts::TAU * f / sr).cos(), -r * r)
        };
        let voice = |formants: &[(f64, f64)], gain: f64| {
            let mut y = vec![0f64; n];
            let period = sr / 220.0;
            let mut next = 0.0;
            for (i, v) in y.iter_mut().enumerate() {
                if i as f64 >= next {
                    next += period;
                    *v = 1.0;
                }
            }
            for &(f, bw) in formants {
                let (a1, a2) = res(f, bw);
                let (mut y1, mut y2) = (0f64, 0f64);
                for v in y.iter_mut() {
                    let o = *v + a1 * y1 + a2 * y2;
                    (y2, y1) = (y1, o);
                    *v = o;
                }
            }
            let peak = y.iter().fold(0f64, |m, v| m.max(v.abs()));
            y.into_iter().map(|v| v / peak * gain).collect::<Vec<f64>>()
        };
        let (a, ng) = (voice(&[(800.0, 80.0), (1200.0, 100.0)], 0.5), voice(&[(250.0, 60.0)], 0.25));
        let turn = (0.5 * sr) as usize;
        let ramp = (0.03 * sr) as usize;
        let data: Vec<f32> = (0..n)
            .map(|i| {
                let x = ((i as f64 - turn as f64) / ramp as f64).clamp(0.0, 1.0);
                (a[i] * (1.0 - x) + ng[i] * x) as f32
            })
            .collect();
        let sample = Sample { marks: pitch_marks(&data, sr), data, codas: Mutex::new(HashMap::new()), flats: Mutex::new(HashMap::new()) };
        let k = sample.coda(0, n, sr, false) as f64 / sr;
        assert!((k - 0.5).abs() < 0.05, "coda found at {k:.3} s");
        // 整段一个样的元音：没有韵尾，只留最后一小段收声
        let flat: Vec<f32> = a.iter().map(|v| *v as f32).collect();
        let plain = Sample { marks: pitch_marks(&flat, sr), data: flat, codas: Mutex::new(HashMap::new()), flats: Mutex::new(HashMap::new()) };
        let k = plain.coda(0, n, sr, false) as f64 / sr;
        assert!(k > 0.6, "a plain vowel keeps a short ending only ({k:.3} s)");
    }

    #[test]
    fn reads_oto_and_pitch_marks() {
        let dir = std::env::temp_dir().join(format!("muser-ysvocal-oto-{}", std::process::id()));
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
        let dir = std::env::temp_dir().join(format!("muser-ysvocal-psola-{}", std::process::id()));
        let root = bank(&dir);
        let vb = Arc::new(Voicebank::read(&root).unwrap());
        let sr = 48_000.0;
        let src = vb.sample(&root.join("ba_A3.wav"), sr).unwrap();
        let hz = f0(&src.data[(0.2 * sr) as usize..], sr);
        assert!((hz - 220.0).abs() < 3.0, "source analysed at {hz} Hz");
        let mut v = YsvocalVoice::new(vb);
        v.sr = sr;
        // 2 秒的音（录音里元音只有不到 1 秒）：唱到 E4（329.6 Hz）
        v.lyric("ba", (2.0 * sr) as u64, (0.04 * sr) as u64);
        v.note_on(NoteRef::new(0, 64), 0.8, false);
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
        let dir = std::env::temp_dir().join(format!("muser-ysvocal-blocks-{}", std::process::id()));
        let root = bank(&dir);
        let sr = 48_000.0;
        let render = |block: usize| {
            let vb = Arc::new(Voicebank::read(&root).unwrap());
            let mut v = YsvocalVoice::new(vb);
            v.sr = sr;
            v.lyric("ba", (1.0 * sr) as u64, (0.04 * sr) as u64);
            v.note_on(NoteRef::new(0, 61), 0.8, false);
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
        let dir = std::env::temp_dir().join(format!("muser-ysvocal-same-{}", std::process::id()));
        let root = bank(&dir);
        let sr = 48_000.0;
        let mut v = YsvocalVoice::new(Arc::new(Voicebank::read(&root).unwrap()));
        v.sr = sr;
        v.params.vibrato_depth = 0.0;
        let k = NoteRef::new(0, 60);
        v.lyric("ba", (0.3 * sr) as u64, 0);
        v.note_on(k, 0.8, false);
        let mut out = vec![0f32; (1.2 * sr) as usize];
        for (i, c) in out.chunks_mut(480).enumerate() {
            match i {
                25 => {
                    v.lyric("ba", (0.8 * sr) as u64, (0.04 * sr) as u64);
                    v.note_on(k, 0.8, false); // 0.25 s：第二个字开始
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
