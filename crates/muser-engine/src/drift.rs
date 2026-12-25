//! 层间飘荡（`osc[].drift`）：一个振荡器里叠着几张波表，读到的那一帧在这些层之间飘。
//!
//! 每一层先拆成泛音，相位全部对齐，再画回来：层和层之间过渡的时候不会互相抵消，一圈的开头都从零起，换层也不会"咔"。

use std::collections::HashMap;
use std::sync::Mutex;

use manguebyte::dsp::wavetable::Wavetable;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::blend::around;
use crate::yssinger::fft;

/// 最多几层（连振荡器自己的 `table`）、每层最多留几帧、几个泛音。
pub const MAX_SHEETS: usize = 8;
const FRAMES: usize = 8;
const K: usize = 512;
const SIZE: usize = 2048;
/// 波纹：隔多久重画一次周期（秒）；高一个八度的泛音晚多少圈。
const HOP: f64 = 0.01;
const LAG: f64 = 0.55;

/// 怎么飘。`none` 不自己飘（用调制去推 `oscN.layer`）；`wander` 随机漫步；`orbit` 匀速来回；`spin` 来回，越转越快（两秒快一倍，到每秒 12 趟为止）；
/// `ripple` 每个泛音各飘各的，一道波纹从低往高传；`hop` 波形每转一圈换一层，几圈一个花样；`inside` 一圈里面就飘几个来回；`chaos` 绕着一头转几圈，突然甩到另一头。
pub const DRIFTS: &[&str] = &["none", "wander", "orbit", "spin", "ripple", "hop", "inside", "chaos"];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Drift {
    /// 叠在 `table`（第一层）上面的波表，从下往上：`"saw"` 这样的、`"yinse:wavetable/…"`，或者一份文字的描述。
    pub tables: Vec<Value>,
    pub mode: String,
    /// 在哪一层附近（0 第一层，1 最上面一层），往两边飘多远（1 = 从头到尾）。
    pub layer: f64,
    pub depth: f64,
    /// 一秒几个来回；写了 `beats` 就是几拍一个来回。
    pub rate: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beats: Option<f64>,
    /// 齐奏的几个声部散开多少（0 一起飘，1 各飘各的）。
    pub spread: f64,
}

impl Default for Drift {
    fn default() -> Self {
        Self { tables: Vec::new(), mode: "wander".into(), layer: 0.5, depth: 1.0, rate: 0.5, beats: None, spread: 0.0 }
    }
}

impl Drift {
    pub fn is_off(&self) -> bool {
        self.tables.is_empty()
    }
    pub fn check(&self) -> Result<(), String> {
        if self.tables.len() >= MAX_SHEETS {
            return Err(format!("tables: at most {} on top of the oscillator's own", MAX_SHEETS - 1));
        }
        if self.tables.iter().any(|t| t.get("wav").is_some()) {
            return Err(
                "tables: a wav file cannot be a layer here; put it in the library first (`muser yinse wavetable`) and write yinse:wavetable/<owner>/<name>"
                    .into(),
            );
        }
        if !DRIFTS.contains(&self.mode.as_str()) {
            return Err(format!("mode is one of {}", DRIFTS.join(", ")));
        }
        for (k, v) in [("layer", self.layer), ("depth", self.depth), ("spread", self.spread)] {
            if !(0.0..=1.0).contains(&v) {
                return Err(format!("{k} is 0 … 1"));
            }
        }
        if !(0.0..=40.0).contains(&self.rate) || self.beats.is_some_and(|b| !(b >= 0.0 && b.is_finite())) {
            return Err("rate is 0 … 40 times a second; beats is a positive number".into());
        }
        Ok(())
    }
}

/// 一层：对齐了相位的波表，和它每一帧的泛音有多响。
pub struct Sheet {
    table: Wavetable,
    bars: Vec<Vec<f32>>,
}

static SHEETS: Mutex<Option<HashMap<String, &'static Sheet>>> = Mutex::new(None);

/// 一层做好（同一张表做过就不再做：编辑页每动一下旋钮都会重读音色）。`key` 认得出是哪张表、哪个版本。
pub fn sheet(key: String, table: impl FnOnce() -> Result<std::sync::Arc<Wavetable>, String>) -> Result<&'static Sheet, String> {
    if let Some(s) = SHEETS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).get(&key) {
        return Ok(s);
    }
    let table = table()?;
    let have = table.num_frames();
    let count = have.min(FRAMES);
    let (mut frames, mut bars) = (Vec::new(), Vec::new());
    for f in 0..count {
        let at = if count == 1 { 0.0 } else { (f as f64 * (have - 1) as f64 / (count - 1) as f64).round() };
        let mut re: Vec<f64> = (0..SIZE).map(|i| table.read(0, at, i as f64 / SIZE as f64)).collect();
        let mut im = vec![0.0; SIZE];
        fft(&mut re, &mut im, false);
        let bar: Vec<f32> = (1..=K).map(|k| (re[k].hypot(im[k]) * 2.0 / SIZE as f64) as f32).collect();
        frames.push(draw(&bar, SIZE));
        bars.push(bar);
    }
    let table = Wavetable::new(&frames).map_err(|e| format!("{e:?}"))?;
    let made: &'static Sheet = Box::leak(Box::new(Sheet { table, bars }));
    SHEETS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(key, made);
    Ok(made)
}

/// 一组泛音画成一圈（都从零往上走）。
fn draw(bar: &[f32], size: usize) -> Vec<f32> {
    let (mut re, mut im) = (vec![0.0; size], vec![0.0; size]);
    for (k, a) in bar.iter().enumerate().take(size / 2 - 1) {
        im[k + 1] = -f64::from(*a);
    }
    fft(&mut re, &mut im, true);
    re.iter().map(|v| *v as f32).collect()
}

fn lerp(a: f64, b: f64, x: f64) -> f64 {
    a + (b - a) * x
}

/// 0 … 1 里的一个位置落在 `n` 个里的哪两个之间。
fn between(at: f64, n: usize) -> (usize, usize, f64) {
    let p = at.clamp(0.0, 1.0) * (n - 1) as f64;
    let i = (p as usize).min(n - 1);
    (i, (i + 1).min(n - 1), p - i as f64)
}

/// 一个齐奏声部飘到哪了。
#[derive(Clone)]
pub(crate) struct Path {
    rng: u64,
    /// 漫步：从哪到哪、走了几成。
    from: f64,
    to: f64,
    at: f64,
    /// 混沌（洛伦兹的那个方程）。
    lorenz: [f64; 3],
    /// 一圈换一层：花样、几圈一个花样、第几圈。
    pattern: [f64; 5],
    size: usize,
    cycle: usize,
    /// 走出来的（0 … 1），和算上散开、深浅以后落在哪一层（0 … 1）。
    raw: f64,
    y: f64,
    now: Vec<f32>,
    next: Vec<f32>,
}

impl Path {
    fn dice(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }
    pub(crate) fn new(seed: f64, u: usize) -> Self {
        let mut p = Self {
            rng: ((seed * 1e15) as u64).wrapping_add(1 + u as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            from: 0.0,
            to: 0.0,
            at: 0.0,
            lorenz: [0.0; 3],
            pattern: [0.0; 5],
            size: 2,
            cycle: 0,
            raw: 0.0,
            y: 0.0,
            now: vec![0.0; 8],
            next: vec![0.0; 8],
        };
        for _ in 0..4 {
            p.dice();
        }
        p.from = p.dice();
        p.to = p.goal();
        p.lorenz = [2.0 * p.dice() - 1.0, 1.2, 15.0 + 10.0 * p.dice()];
        // 先空转一会儿：转进那两个圈里再开始
        for _ in 0..1500 {
            p.whirl(0.01);
        }
        p
    }
    /// 下一个要去的地方：在另一半里，多半靠头——不赖在中间。
    fn goal(&mut self) -> f64 {
        let near = 0.5 * self.dice().powi(2);
        if self.from < 0.5 {
            1.0 - near
        } else {
            near
        }
    }
    pub(crate) fn wander(&mut self, step: f64) -> f64 {
        self.at += step;
        while self.at >= 1.0 {
            self.at -= 1.0;
            self.from = self.to;
            self.to = self.goal();
        }
        lerp(self.from, self.to, self.at * self.at * (3.0 - 2.0 * self.at))
    }
    pub(crate) fn whirl(&mut self, h: f64) -> f64 {
        let [x, y, z] = self.lorenz;
        let (x1, y1) = (x + h * 10.0 * (y - x), y + h * (x * (28.0 - z) - y));
        self.lorenz = [x1, y1, z + h * (x1 * y1 - 8.0 / 3.0 * z)];
        (x1 / 36.0 + 0.5).clamp(0.0, 1.0)
    }
}

/// 混沌的 LFO 走的那条路（0 … 1），转到第 `at` 圈的地方。先算好一千多圈，到头了往回走。
pub(crate) fn chaos(at: f64) -> f64 {
    const TURNS: usize = 1024;
    const STEPS: usize = 64;
    static ROAD: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    // 绕一圈大约 0.75
    let road = ROAD.get_or_init(|| {
        let mut p = Path::new(0.5, 0);
        (0..=TURNS * STEPS).map(|_| p.whirl(0.75 / STEPS as f64) as f32).collect()
    });
    let n = (TURNS * STEPS) as f64;
    let x = (at * STEPS as f64).rem_euclid(2.0 * n);
    let x = if x > n { 2.0 * n - x } else { x };
    let i = (x as usize).min(TURNS * STEPS - 1);
    lerp(f64::from(road[i]), f64::from(road[i + 1]), x - i as f64)
}

/// 一个声部的一个振荡器飘着的样子。
#[derive(Clone)]
pub struct DriftState {
    mode: usize,
    paths: Vec<Path>,
    /// 转了几圈、响了几秒。
    ph: f64,
    age: f64,
    /// 换花样的钟、重画波纹的钟（0 … 1）。
    clock: f64,
    level_idx: [usize; MAX_SHEETS],
    frame: [f64; MAX_SHEETS],
    layer: f64,
    depth: f64,
}

/// 这一小段要的几样东西。
pub struct Turn {
    pub voices: usize,
    pub layer: f64,
    pub depth: f64,
    /// 一秒几个来回。
    pub rate: f64,
    pub spread: f64,
    /// 读表的位置（0 … 1）、一个样本走多少圈（算上扭曲、调频要让出来的）。
    pub position: f64,
    pub top: f64,
    pub dt: f64,
}

impl DriftState {
    pub fn new(mode: &str) -> Self {
        Self {
            mode: DRIFTS.iter().position(|m| *m == mode).unwrap_or(0),
            paths: Vec::new(),
            ph: 0.0,
            age: 0.0,
            clock: 1.0,
            level_idx: [0; MAX_SHEETS],
            frame: [0.0; MAX_SHEETS],
            layer: 0.5,
            depth: 0.0,
        }
    }

    /// 第一个声部现在飘到哪（0 第一张表、1 最后一张）。
    pub fn layer_now(&self) -> f64 {
        self.paths.first().map_or(0.0, |p| p.y.clamp(0.0, 1.0))
    }

    /// 新的一个音。
    pub fn start(&mut self, seed: f64, voices: usize) {
        self.paths = (0..voices).map(|u| Path::new(seed, u)).collect();
        (self.ph, self.age, self.clock) = (0.0, 0.0, 1.0);
    }

    pub fn control(&mut self, sheets: &[&'static Sheet], t: &Turn) {
        let first = self.clock >= 1.0 && self.age == 0.0;
        (self.layer, self.depth) = (t.layer, t.depth);
        // 一圈里面飘的：每个泛音旁边多出几个，给它们留地方
        let top = if self.mode == 6 { t.top / (1.0 - 12.0 * t.top).max(0.2) } else { t.top };
        for (s, (idx, frame)) in sheets.iter().zip(self.level_idx.iter_mut().zip(&mut self.frame)) {
            *idx = s.table.level_for(top);
            *frame = t.position * (s.bars.len() - 1) as f64;
        }
        let rate = if self.mode == 3 { (t.rate * 2f64.powf(self.age / 2.0)).min(t.rate.max(12.0)) } else { t.rate };
        self.ph = (self.ph + rate * t.dt).fract();
        self.age += t.dt;
        self.clock += match self.mode {
            4 => t.dt / HOP,
            5 => rate * t.dt,
            _ => 0.0,
        };
        let turn = self.clock >= 1.0;
        if turn {
            self.clock = self.clock.fract();
        }
        let mut lead = [0.0; 5];
        let mut main = 0.0;
        for (u, p) in self.paths.iter_mut().enumerate().take(t.voices) {
            let apart = t.spread * u as f64 / t.voices as f64;
            let around = |ph: f64| 0.5 - 0.5 * (std::f64::consts::TAU * ph).cos();
            p.raw = match self.mode {
                1 | 6 => p.wander(2.0 * rate * t.dt),
                2 | 3 => around(self.ph + apart),
                7 => p.whirl((3.2 * rate * t.dt).min(0.01)),
                _ => 0.5,
            };
            if matches!(self.mode, 1 | 6 | 7) {
                if u == 0 {
                    main = p.raw;
                }
                p.raw = lerp(main, p.raw, t.spread);
            }
            p.y = t.layer + t.depth * (p.raw - 0.5);
            if self.mode == 5 && turn {
                p.size = 2 + (p.dice() * 4.0) as usize;
                for (i, lead) in lead.iter_mut().enumerate() {
                    let own = (p.dice() * sheets.len() as f64).floor() / (sheets.len() - 1) as f64;
                    if u == 0 {
                        *lead = own;
                    }
                    p.pattern[i] = lerp(*lead, own, t.spread);
                }
            }
            if self.mode == 4 && turn {
                std::mem::swap(&mut p.now, &mut p.next);
                p.next = ripple(sheets, t, |k| t.layer + t.depth * (around(self.ph + apart - LAG * (k as f64).log2()) - 0.5));
                if first {
                    p.now = p.next.clone();
                }
            }
        }
    }

    /// 第 `u` 个声部，波形走到 `ph`，读 `q`（扭曲、调频以后的）那里。
    pub fn read(&self, sheets: &[&'static Sheet], u: usize, ph: f64, q: f64) -> f64 {
        let Some(p) = self.paths.get(u) else { return 0.0 };
        let y = match self.mode {
            4 => {
                let q = q - q.floor();
                return lerp(around(&p.now, q), around(&p.next, q), self.clock);
            }
            5 => self.layer + self.depth * (p.pattern[p.cycle % p.size] - 0.5),
            6 => self.layer + self.depth * 0.5 * p.raw * (3.0 * std::f64::consts::TAU * ph).sin(),
            _ => p.y,
        };
        let (a, b, x) = between(y, sheets.len());
        let one = |i: usize| sheets[i].table.read(self.level_idx[i], self.frame[i], q);
        if x > 0.0 {
            lerp(one(a), one(b), x)
        } else {
            one(a)
        }
    }

    /// 波形转完了一圈。
    pub fn wrapped(&mut self, u: usize) {
        if let Some(p) = self.paths.get_mut(u) {
            p.cycle = p.cycle.wrapping_add(1);
        }
    }
}

/// 波纹的一圈：每个泛音从自己那一层拿。
fn ripple(sheets: &[&'static Sheet], t: &Turn, layer: impl Fn(usize) -> f64) -> Vec<f32> {
    let most = ((0.5 / t.top.max(1e-6)) as usize).clamp(1, K);
    let mut power = 0.0;
    let mut bar: Vec<f32> = (0..most)
        .map(|k| {
            let one = |s: &Sheet| {
                let (a, b, x) = between(t.position, s.bars.len());
                lerp(f64::from(s.bars[a][k]), f64::from(s.bars[b][k]), x)
            };
            let (a, b, x) = between(layer(k + 1), sheets.len());
            let v = lerp(one(sheets[a]), one(sheets[b]), x);
            power += v * v;
            v as f32
        })
        .collect();
    // 波表都调成均方根 0.5（幅度平方和 0.5）。波纹让最响的低泛音忽有忽无：往回补七成，留一点呼吸
    let g = (0.5 / power.max(1e-9)).powf(0.35).min(4.0) as f32;
    bar.iter_mut().for_each(|v| *v *= g);
    draw(&bar, (4 * most).next_power_of_two().clamp(64, SIZE))
}
