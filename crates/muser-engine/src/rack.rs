//! 机架：几台设备用线连起来，当一件乐器用（`yinse:rack/<作者>/<名字>`，文件 `format: "muser-yinse-rack"`）。
//!
//! 设备（`devices`，每台有自己的 `id`）：
//! - `instrument`：任何一件 muser 的乐器（内置的、yinse 的、SFZ、另一台机架……），可以移调、只在某个音区 / 力度范围响；
//! - `effect`：任何一个 muser 的效果器；
//! - `mix`：把进来的声音加在一起（可以调音量），也是分叉、汇合的地方；
//! - `math`：两路声音（入口 `a`、`b`）逐个样本地加、减、乘、取大、取小；
//! - `lfo`：一个低频的控制信号（不跟着某个音，整台机架一个）；
//! - `follower`：跟着一路声音的响度走的控制信号。
//!
//! 线（`cables`）：声音从一台设备到另一台（`"to": "id"`，math 的入口写 `"id.a"`），或者到出口 `"out"`；
//! 控制信号（lfo、follower、机架的宏）到一个旋钮（`"to": "id.参数名"`，`amount` 是摆多大，按那个参数自己的单位）。
//! 音符进来，交给每一台乐器。声音的线不能连成环。
//!
//! 一次算 64 帧：控制信号每 64 帧动一次旋钮；follower 用的是上一块的声音。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use manguebyte::prelude::{AudioBuffer, MidiMessage, NoteRef, ProcessSpec};
use muser_core::InstrumentParams;
use serde::Deserialize;
use serde_json::Value;

use crate::effects::Fx;
use crate::instrument::{Playable, TrackInstrument};

pub const FORMAT: &str = "muser-yinse-rack";
pub const MAX_DEVICES: usize = 32;
const BLOCK: usize = 64;
const TAU: f64 = std::f64::consts::TAU;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RackFile {
    pub format: String,
    #[serde(default)]
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub zh: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub range: Option<(u8, u8)>,
    #[serde(default)]
    pub macros: Vec<Macro>,
    pub devices: Vec<Device>,
    pub cables: Vec<Cable>,
    #[serde(default)]
    pub level_db: f64,
    /// 琶音器 / 音序（见 [`crate::arp::ArpSetup`]）：按着的键先过它，再到机架里的各件乐器。
    #[serde(default)]
    pub arp: Option<crate::arp::ArpSetup>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Macro {
    pub name: String,
    #[serde(default)]
    pub value: f64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Device {
    pub id: String,
    /// 界面上折没折起来（声音不受影响）。
    #[serde(default)]
    pub folded: bool,
    #[serde(flatten)]
    pub kind: Kind,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Kind {
    Instrument {
        instrument: String,
        #[serde(default)]
        params: InstrumentParams,
        #[serde(default)]
        transpose: i32,
        #[serde(default)]
        keys: Option<(u8, u8)>,
        #[serde(default)]
        velocities: Option<(f64, f64)>,
        #[serde(default)]
        gain_db: f64,
    },
    Effect {
        effect: Value,
    },
    Mix {
        #[serde(default)]
        gain_db: f64,
    },
    Math {
        op: String,
    },
    Lfo {
        #[serde(default = "sine")]
        shape: String,
        #[serde(default = "two")]
        rate: f64,
        #[serde(default)]
        beats: Option<f64>,
        /// 上下都摆（-1…1）；不然只往上（0…1）。
        #[serde(default = "yes")]
        bipolar: bool,
    },
    Follower {
        #[serde(default = "attack")]
        attack: f64,
        #[serde(default = "release")]
        release: f64,
    },
}

fn sine() -> String {
    "sine".into()
}
fn two() -> f64 {
    2.0
}
fn yes() -> bool {
    true
}
fn attack() -> f64 {
    0.005
}
fn release() -> f64 {
    0.15
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cable {
    pub from: String,
    pub to: String,
    /// 声音的线：这一路的音量。
    #[serde(default)]
    pub gain_db: f64,
    /// 控制的线：摆多大（按那个参数自己的单位）。
    #[serde(default)]
    pub amount: f64,
}

pub const OPS: &[&str] = &["add", "subtract", "multiply", "min", "max"];
pub const SHAPES: &[&str] = &["sine", "triangle", "saw_up", "saw_down", "square"];

/// 读好、查过的一台机架。
pub struct Rack {
    pub file: RackFile,
    pub path: PathBuf,
    /// 声音的线：（从第几台，到第几台或出口 None，入口 0 / 1，音量）。
    audio: Vec<(usize, Option<usize>, usize, f32)>,
    /// 控制的线：（来源，第几台，参数名，没有控制时的值，摆多大）。
    control: Vec<(Source, usize, String, f64, f64)>,
    /// 算的顺序（出声音的设备，前面的先算）。
    order: Vec<usize>,
    /// 声音的线绕成了圈（反馈）：圈里往回送的那一段用的是上一块（64 个样本，一毫秒多）的声音；每台设备出来的声音封在 ±4 以内。
    pub loops: bool,
    /// 它是从哪些文件来的：变了要重读。
    deps: Vec<(PathBuf, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Device(usize),
    Macro(usize),
}

fn gain_of(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}

fn stamp(path: &Path) -> String {
    std::fs::metadata(path).ok().map_or_else(|| "missing".into(), |m| format!("{}:{:?}", m.len(), m.modified().ok()))
}

/// `yinse:` 后面的名字是不是一台机架（看文件开头）。
pub fn is_rack(path: &str) -> bool {
    use std::io::Read;
    let mut head = [0u8; 256];
    let n = std::fs::File::open(crate::modal::resolve(path)).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    String::from_utf8_lossy(&head[..n]).contains(FORMAT)
}

static CACHE: Mutex<Option<HashMap<PathBuf, &'static Rack>>> = Mutex::new(None);

/// 读一台（`yinse:` 后面的路径）。文件没改过就不再读。
pub fn load(path: &str) -> Result<&'static Rack, String> {
    let path = crate::modal::resolve(path);
    {
        let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(r) = cache.get_or_insert_with(HashMap::new).get(&path).filter(|r| r.deps.iter().all(|(p, s)| stamp(p) == *s)) {
            return Ok(r);
        }
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read yinse rack '{}': {e}", path.display()))?;
    let rack: &'static Rack = Box::leak(Box::new(parse(&text, &path)?));
    CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(HashMap::new).insert(path, rack);
    Ok(rack)
}

pub fn version(path: &str) -> String {
    load(path).map_or_else(|e| e, |r| r.deps.iter().map(|(p, _)| stamp(p)).collect::<Vec<_>>().join(";"))
}

impl Kind {
    fn sounds(&self) -> bool {
        !matches!(self, Kind::Lfo { .. } | Kind::Follower { .. })
    }
    /// 有没有声音的入口。
    fn takes_sound(&self) -> bool {
        !matches!(self, Kind::Instrument { .. } | Kind::Lfo { .. })
    }
    pub fn name(&self) -> &'static str {
        match self {
            Kind::Instrument { .. } => "instrument",
            Kind::Effect { .. } => "effect",
            Kind::Mix { .. } => "mix",
            Kind::Math { .. } => "math",
            Kind::Lfo { .. } => "lfo",
            Kind::Follower { .. } => "follower",
        }
    }
}

/// 从文字读一台机架，把线查一遍、排好算的顺序。
pub fn parse(text: &str, path: &Path) -> Result<Rack, String> {
    let origin = path.display().to_string();
    let file: RackFile = serde_json::from_str(text).map_err(|e| format!("'{origin}' is not a yinse rack: {e}"))?;
    if file.format != FORMAT {
        return Err(format!("'{origin}' is not a yinse rack (format {FORMAT})"));
    }
    if file.devices.is_empty() || file.devices.len() > MAX_DEVICES {
        return Err(format!("'{origin}': a rack has 1 to {MAX_DEVICES} devices"));
    }
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let mut index = HashMap::new();
    for (i, d) in file.devices.iter().enumerate() {
        if !ok(&d.id) || ["out", "in", "notes"].contains(&d.id.as_str()) {
            return Err(format!("'{origin}': device id '{}' (letters, digits, - and _; not out / in / notes)", d.id));
        }
        if index.insert(d.id.as_str(), i).is_some() {
            return Err(format!("'{origin}': two devices are called '{}'", d.id));
        }
        match &d.kind {
            Kind::Math { op } if !OPS.contains(&op.as_str()) => return Err(format!("'{origin}': {}: op '{op}' (one of {})", d.id, OPS.join(", "))),
            Kind::Lfo { shape, .. } if !SHAPES.contains(&shape.as_str()) => {
                return Err(format!("'{origin}': {}: shape '{shape}' (one of {})", d.id, SHAPES.join(", ")))
            }
            Kind::Instrument { instrument, params, .. } => {
                crate::instrument::check(instrument, params).map_err(|e| format!("'{origin}': {}: {e}", d.id))?;
            }
            Kind::Effect { effect } => {
                serde_json::from_value::<muser_core::EffectSlot>(effect.clone()).map_err(|e| format!("'{origin}': {}: not an effect: {e}", d.id))?;
            }
            _ => {}
        }
    }
    for (i, m) in file.macros.iter().enumerate() {
        if !ok(&m.name) || index.contains_key(m.name.as_str()) || file.macros[..i].iter().any(|o| o.name == m.name) {
            return Err(format!("'{origin}': macro '{}': a name of its own (not a device's)", m.name));
        }
    }
    if let Some(a) = &file.arp {
        a.check().map_err(|e| format!("'{origin}': {e}"))?;
    }
    let (mut audio, mut control) = (Vec::new(), Vec::new());
    for (n, c) in file.cables.iter().enumerate() {
        let at = format!("'{origin}': cables[{n}] ({} -> {})", c.from, c.to);
        let source = match (index.get(c.from.as_str()), file.macros.iter().position(|m| m.name == c.from)) {
            (Some(i), _) => Source::Device(*i),
            (None, Some(m)) => Source::Macro(m),
            // 声音的入口：这台机架当效果器用的时候，进来的声音从这儿出发
            _ if c.from == "in" => Source::Device(IN),
            _ => return Err(format!("{at}: no device or macro called '{}'", c.from)),
        };
        let from_sound = matches!(source, Source::Device(i) if i == IN || file.devices[i].kind.sounds());
        if from_sound {
            let Source::Device(from) = source else { unreachable!() };
            let (id, port) = c.to.split_once('.').map_or((c.to.as_str(), ""), |(a, b)| (a, b));
            if id == "out" {
                audio.push((from, None, 0, gain_of(c.gain_db)));
                continue;
            }
            let to = *index.get(id).ok_or_else(|| format!("{at}: no device called '{id}'"))?;
            let kind = &file.devices[to].kind;
            if !kind.takes_sound() {
                return Err(format!("{at}: a {} has no sound input", kind.name()));
            }
            let input = match (kind, port) {
                (Kind::Math { .. }, "a") => 0,
                (Kind::Math { .. }, "b") => 1,
                (Kind::Math { .. }, _) => return Err(format!("{at}: a math device has the inputs '{id}.a' and '{id}.b'")),
                (_, "") => 0,
                _ => {
                    return Err(format!(
                        "{at}: sound goes to a device ('{id}'); '{id}.{port}' is a knob, which takes a control signal (an lfo, a follower or a macro)"
                    ))
                }
            };
            audio.push((from, Some(to), input, gain_of(c.gain_db)));
        } else {
            let (id, param) = c.to.split_once('.').ok_or_else(|| format!("{at}: a control signal goes to a knob: '<device>.<parameter>'"))?;
            let to = *index.get(id).ok_or_else(|| format!("{at}: no device called '{id}'"))?;
            let base = match &file.devices[to].kind {
                Kind::Instrument { instrument, params, .. } => {
                    crate::instrument::automation_param(instrument, params, param).map(|(_, _, v)| v).map_err(|e| format!("{at}: {e}"))?
                }
                Kind::Effect { effect } => effect
                    .get(param)
                    .and_then(Value::as_f64)
                    .ok_or_else(|| format!("{at}: write '{param}' on the effect: the control swings around that value"))?,
                Kind::Mix { gain_db } if param == "gain_db" => *gain_db,
                Kind::Lfo { rate, .. } if param == "rate" => *rate,
                k => return Err(format!("{at}: a {} has no knob '{param}'", k.name())),
            };
            control.push((source, to, param.to_string(), base, c.amount));
        }
    }
    // 算的顺序：一台设备要等送声音给它的都算完
    let sounding: Vec<usize> = (0..file.devices.len()).filter(|i| file.devices[*i].kind.sounds()).collect();
    let mut order = Vec::new();
    let mut loops = false;
    let mut done = vec![false; file.devices.len()];
    while order.len() < sounding.len() {
        let before = order.len();
        for &i in &sounding {
            if !done[i] && audio.iter().filter(|c| c.1 == Some(i)).all(|c| c.0 == IN || done[c.0]) {
                done[i] = true;
                order.push(i);
            }
        }
        if order.len() == before {
            // 绕成圈了（反馈）：从圈里挑一台先算——它从还没算的那几台拿到的是上一块的声音
            let first = *sounding.iter().find(|i| !done[**i]).expect("a device left");
            done[first] = true;
            order.push(first);
            loops = true;
        }
    }
    if !audio.iter().any(|c| c.1.is_none()) {
        return Err(format!("'{origin}': nothing is connected to \"out\""));
    }
    // follower 听的那一路要是出声音的设备（上面已经保证）；它自己不进算声音的顺序
    let mut deps = vec![(path.to_path_buf(), stamp(path))];
    for d in &file.devices {
        if let Kind::Instrument { instrument, .. } = &d.kind {
            if let Some(rel) = instrument.trim().strip_prefix("yinse:") {
                deps.push((crate::modal::resolve(rel), stamp(&crate::modal::resolve(rel))));
            }
        }
    }
    Ok(Rack { file, path: path.to_path_buf(), audio, control, order, loops, deps })
}

impl Rack {
    pub fn polyphony(&self) -> usize {
        self.file.devices.iter().filter(|d| matches!(d.kind, Kind::Instrument { .. })).count().max(1) * 8
    }

    pub fn summary(&self) -> String {
        let count = |k: &str| self.file.devices.iter().filter(|d| d.kind.name() == k).count();
        let mut parts = Vec::new();
        for k in ["instrument", "effect", "mix", "math", "lfo", "follower"] {
            if count(k) > 0 {
                parts.push(format!("{} {k}{}", count(k), if count(k) > 1 && k != "math" && k != "mix" { "s" } else { "" }));
            }
        }
        format!("rack: {}, {} cable(s)", parts.join(", "), self.file.cables.len())
    }

    pub fn macro_names(&self) -> Vec<&str> {
        self.file.macros.iter().map(|m| m.name.as_str()).collect()
    }
}

/// 工程里给机架的参数：宏（按名字）、某一台设备的旋钮（`设备.参数`）。
#[derive(Clone, Default)]
pub struct Params {
    pub values: Vec<(String, f64)>,
}

impl Params {
    pub fn apply(&mut self, rack: &Rack, params: &InstrumentParams) -> Result<(), String> {
        for (k, v) in params {
            if k.starts_with('@') {
                continue;
            }
            let v = v.as_f64().ok_or_else(|| format!("{k}: a number"))?;
            let (lo, hi) = rack.knob(k).map(|(_, lo, hi)| (lo, hi)).ok_or_else(|| {
                format!("unknown parameter '{k}' of this rack (macros: {}; a device's knob: <device>.<parameter>)", rack.macro_names().join(", "))
            })?;
            if !(lo..=hi).contains(&v) {
                return Err(format!("{k}: {v} is outside {lo} … {hi}"));
            }
            self.values.retain(|x| x.0 != *k);
            self.values.push((k.clone(), v));
        }
        Ok(())
    }
}

impl Rack {
    /// 一个旋钮现在的值和范围：宏（0…1），或者 `设备.参数`（乐器的参数）。
    pub fn knob(&self, name: &str) -> Option<(f64, f64, f64)> {
        if let Some(m) = self.file.macros.iter().find(|m| m.name == name) {
            return Some((m.value, 0.0, 1.0));
        }
        let (id, param) = name.split_once('.')?;
        match &self.file.devices.iter().find(|d| d.id == id)?.kind {
            Kind::Instrument { instrument, params, .. } => {
                let (spec, _, value) = crate::instrument::automation_param(instrument, params, param).ok()?;
                match spec.kind {
                    crate::params::ParamKind::Number { min, max, .. } => Some((value, min, max)),
                    _ => None,
                }
            }
            Kind::Mix { gain_db } if param == "gain_db" => Some((*gain_db, -60.0, 24.0)),
            _ => None,
        }
    }
}

enum Unit {
    Instrument { inst: TrackInstrument, transpose: i32, keys: (u8, u8), velocities: (f64, f64), gain: f32 },
    Effect(Vec<Fx>),
    Mix { gain: f32 },
    Math(u8),
    Lfo { shape: u8, rate: f64, beats: Option<f64>, bipolar: bool, phase: f64 },
    Follower { attack: f64, release: f64, level: f64 },
}

/// 演奏中的一台机架。
pub struct Playing {
    rack: &'static Rack,
    units: Vec<Unit>,
    /// 每台设备这一块的出声；math 的第二个入口另有一份。
    outs: Vec<AudioBuffer<f32>>,
    side: Vec<AudioBuffer<f32>>,
    /// 控制信号现在的值（设备的、宏的）。
    signal: Vec<f64>,
    macros: Vec<f64>,
    /// 工程里直接定的旋钮（`设备.参数`）：顶掉文件里的值。
    fixed: Vec<(usize, String, f64)>,
    last: Vec<f64>,
    sr: f64,
    bpm: f64,
    level: f32,
    /// 多出来没交出去的样本（外面要的块不是 64 的整数倍时）。
    pending: Vec<[f32; 2]>,
    /// 从入口进来的声音（当效果器用的时候；当乐器用是空的）。
    input: AudioBuffer<f32>,
}

impl Playing {
    pub fn new(rack: &'static Rack, params: &Params) -> Self {
        let mut p = Self {
            rack,
            units: Vec::new(),
            outs: Vec::new(),
            side: Vec::new(),
            signal: vec![0.0; rack.file.devices.len()],
            macros: rack.file.macros.iter().map(|m| m.value).collect(),
            fixed: Vec::new(),
            last: vec![f64::NAN; rack.control.len()],
            sr: 48_000.0,
            bpm: 120.0,
            level: gain_of(rack.file.level_db),
            pending: Vec::new(),
            input: AudioBuffer::new(2, BLOCK),
        };
        for (k, v) in &params.values {
            p.set(k, *v);
        }
        p
    }

    fn set(&mut self, name: &str, value: f64) {
        if let Some(i) = self.rack.file.macros.iter().position(|m| m.name == name) {
            self.macros[i] = value.clamp(0.0, 1.0);
        } else if let Some((id, param)) = name.split_once('.') {
            if let Some(i) = self.rack.file.devices.iter().position(|d| d.id == id) {
                self.fixed.retain(|f| !(f.0 == i && f.1 == param));
                self.fixed.push((i, param.to_string(), value));
                self.turn(i, param, value);
            }
        }
    }

    /// 拧一台设备的一个旋钮。
    fn turn(&mut self, device: usize, param: &str, value: f64) {
        match self.units.get_mut(device) {
            Some(Unit::Instrument { inst, .. }) => inst.set_param(param, value),
            Some(Unit::Effect(chain)) => chain.iter_mut().for_each(|f| f.set_param(param, value)),
            Some(Unit::Mix { gain }) if param == "gain_db" => *gain = gain_of(value),
            Some(Unit::Lfo { rate, .. }) if param == "rate" => *rate = value.max(0.0),
            _ => {}
        }
    }

    /// 算 64 帧，把接到出口的声音加起来。
    fn one_block(&mut self) -> [[f32; 2]; BLOCK] {
        self.block();
        let rack = self.rack;
        let mut mix = [[0f32; 2]; BLOCK];
        for &(from, to, _, gain) in &rack.audio {
            if to.is_none() {
                let src = if from == IN { &self.input } else { &self.outs[from] };
                let (l, r) = (src.channel(0), src.channel(1));
                for (j, m) in mix.iter_mut().enumerate() {
                    m[0] += l[j] * gain * self.level;
                    m[1] += r[j] * gain * self.level;
                }
            }
        }
        mix
    }

    /// 算 64 帧。
    fn block(&mut self) {
        let dt = BLOCK as f64 / self.sr;
        // —— 控制信号 ——
        for (i, u) in self.units.iter_mut().enumerate() {
            match u {
                Unit::Lfo { shape, rate, beats, bipolar, phase } => {
                    let hz = beats.map_or(*rate, |b| self.bpm / 60.0 / b.max(1e-3));
                    *phase = (*phase + hz * dt).fract();
                    let p = *phase;
                    let v = match shape {
                        1 => 1.0 - (2.0 * p - 1.0).abs(),
                        2 => p,
                        3 => 1.0 - p,
                        4 => f64::from(p < 0.5),
                        _ => 0.5 - 0.5 * (TAU * p).cos(),
                    };
                    self.signal[i] = if *bipolar { 2.0 * v - 1.0 } else { v };
                }
                Unit::Follower { attack, release, level } => {
                    // 上一块送进来的声音有多响（峰值），照起、落的快慢跟过去
                    let input = &self.side[i];
                    let peak = f64::from(input.channel(0).iter().chain(input.channel(1)).fold(0f32, |m, v| m.max(v.abs())));
                    let t = if peak > *level { *attack } else { *release };
                    *level += (peak - *level) * (1.0 - (-dt / t.max(1e-4)).exp());
                    self.signal[i] = level.min(1.0);
                }
                _ => {}
            }
        }
        // —— 拧旋钮：同一个旋钮上的几根线加在一起 ——
        for n in 0..self.rack.control.len() {
            let (_, to, param, base, _) = &self.rack.control[n];
            if self.rack.control[..n].iter().any(|c| c.1 == *to && c.2 == *param) {
                continue;
            }
            let base = self.fixed.iter().find(|f| f.0 == *to && f.1 == *param).map_or(*base, |f| f.2);
            let sum: f64 = self
                .rack
                .control
                .iter()
                .filter(|c| c.1 == *to && c.2 == *param)
                .map(|c| {
                    c.4 * match c.0 {
                        Source::Device(i) => self.signal[i],
                        Source::Macro(m) => self.macros[m],
                    }
                })
                .sum();
            let value = base + sum;
            if self.last[n].is_nan() || (self.last[n] - value).abs() > 1e-9 {
                self.last[n] = value;
                let (to, param) = (*to, param.clone());
                self.turn(to, &param, value);
            }
        }
        // —— 声音 ——
        for b in self.side.iter_mut() {
            b.clear();
        }
        let rack = self.rack;
        for &i in &rack.order {
            // 进来的声音：入口 0 先放在自己的出口上，入口 1（math 的 b）放在旁边那一份里
            let (before, rest) = self.outs.split_at_mut(i);
            let (own, after) = rest.split_first_mut().expect("device buffer");
            let takes = rack.file.devices[i].kind.takes_sound();
            if takes {
                own.clear();
            }
            for &(from, to, input, gain) in &rack.audio {
                if to != Some(i) {
                    continue;
                }
                let src = if from == IN {
                    &self.input
                } else if from < i {
                    &before[from]
                } else {
                    &after[from - i - 1]
                };
                let dst = if input == 0 { &mut *own } else { &mut self.side[i] };
                for c in 0..2 {
                    for (d, s) in dst.channel_mut(c).iter_mut().zip(src.channel(c)) {
                        *d += s * gain;
                    }
                }
            }
            match &mut self.units[i] {
                Unit::Instrument { inst, gain, .. } => {
                    own.clear();
                    inst.process(own);
                    if (*gain - 1.0).abs() > 1e-6 {
                        for c in 0..2 {
                            own.channel_mut(c).iter_mut().for_each(|v| *v *= *gain);
                        }
                    }
                }
                Unit::Effect(chain) => chain.iter_mut().for_each(|f| f.process(own)),
                Unit::Mix { gain } => {
                    for c in 0..2 {
                        own.channel_mut(c).iter_mut().for_each(|v| *v *= *gain);
                    }
                }
                Unit::Math(op) => {
                    let b = &self.side[i];
                    for c in 0..2 {
                        for (a, b) in own.channel_mut(c).iter_mut().zip(b.channel(c)) {
                            *a = match op {
                                1 => *a - b,
                                2 => *a * b,
                                3 => a.min(*b),
                                4 => a.max(*b),
                                _ => *a + b,
                            };
                        }
                    }
                }
                _ => {}
            }
            // 有反馈的机架：每台出来的声音封个顶（圈里的增益过了 1 也不会一路涨上去），坏数清掉
            if rack.loops {
                for c in 0..2 {
                    own.channel_mut(c).iter_mut().for_each(|v| *v = if v.is_finite() { v.clamp(-4.0, 4.0) } else { 0.0 });
                }
            }
        }
        // follower 听的声音：留到下一块用
        for &(from, to, _, gain) in &rack.audio {
            if let Some(t) = to.filter(|t| matches!(self.units[*t], Unit::Follower { .. })) {
                for c in 0..2 {
                    let src = if from == IN { self.input.channel(c).to_vec() } else { self.outs[from].channel(c).to_vec() };
                    for (d, s) in self.side[t].channel_mut(c).iter_mut().zip(&src) {
                        *d += s * gain;
                    }
                }
            }
        }
    }

    fn each_instrument(&mut self, mut f: impl FnMut(&mut TrackInstrument, i32, (u8, u8), (f64, f64))) {
        for u in &mut self.units {
            if let Unit::Instrument { inst, transpose, keys, velocities, .. } = u {
                f(inst, *transpose, *keys, *velocities);
            }
        }
    }
}

/// 一台机架当效果器用（工程里的 `{ "type": "rack", "rack": "yinse:rack/…" }`）：进来的声音攒够 64 个样本过一遍机架，
/// 所以出来晚 64 个样本；干声也晚这么多，混起来是齐的。
pub struct RackFx {
    playing: Playing,
    mix: f32,
    gain: f32,
    /// 攒着的进来的声音、算好等着出去的（湿的、干的）。
    waiting: Vec<[f32; 2]>,
    ready: std::collections::VecDeque<([f32; 2], [f32; 2])>,
}

impl RackFx {
    pub fn new(spec: &str, gain_db: f64, mix: f64, bpm: f64) -> Result<Self, String> {
        let rel = spec
            .trim()
            .strip_prefix("yinse:")
            .filter(|r| is_rack(r))
            .ok_or_else(|| format!("'{spec}' is not a rack of the yinse library (yinse:rack/<owner>/<name>)"))?;
        let rack = load(rel)?;
        if !rack.audio.iter().any(|c| c.0 == IN) {
            return Err(format!(
                "'{spec}' has no cable from \"in\": as an effect a rack takes the sound at \"in\" (e.g. {{ \"from\": \"in\", \"to\": \"echo\" }})"
            ));
        }
        let mut playing = Playing::new(rack, &Params::default());
        playing.bpm = if bpm > 0.0 { bpm } else { 120.0 };
        // 一开始垫 64 个空的：以后每进来一个样本都有一个能出去
        let ready = (0..BLOCK).map(|_| ([0.0; 2], [0.0; 2])).collect();
        Ok(Self { playing, mix: mix.clamp(0.0, 1.0) as f32, gain: 10f32.powf(gain_db as f32 / 20.0), waiting: Vec::with_capacity(BLOCK), ready })
    }
}

impl manguebyte::prelude::Processor<f32> for RackFx {
    fn prepare(&mut self, spec: &ProcessSpec) {
        let bpm = self.playing.bpm;
        Playable::prepare(&mut self.playing, spec);
        self.playing.bpm = bpm;
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let stereo = buffer.num_channels() > 1;
        for j in 0..buffer.num_frames() {
            let dry = [buffer.channel(0)[j], if stereo { buffer.channel(1)[j] } else { buffer.channel(0)[j] }];
            self.waiting.push(dry);
            if self.waiting.len() == BLOCK {
                for (k, s) in self.waiting.iter().enumerate() {
                    self.playing.input.channel_mut(0)[k] = s[0];
                    self.playing.input.channel_mut(1)[k] = s[1];
                }
                let wet = self.playing.one_block();
                for (k, w) in wet.iter().enumerate() {
                    self.ready.push_back((*w, self.waiting[k]));
                }
                self.waiting.clear();
            }
            let (wet, late) = self.ready.pop_front().unwrap_or(([0.0; 2], [0.0; 2]));
            let out = [(wet[0] * self.mix + late[0] * (1.0 - self.mix)) * self.gain, (wet[1] * self.mix + late[1] * (1.0 - self.mix)) * self.gain];
            buffer.channel_mut(0)[j] = out[0];
            if stereo {
                buffer.channel_mut(1)[j] = out[1];
            }
        }
    }
}

/// 声音的线从"入口"来的时候，"从第几台"写这个数。
const IN: usize = usize::MAX;

/// 机架套机架最多几层。
const DEPTH: usize = 4;
thread_local! {
    static NESTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Playable for Playing {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        let inner = ProcessSpec { sample_rate: spec.sample_rate, max_block_size: BLOCK, num_channels: 2 };
        let depth = NESTED.with(|n| n.get());
        NESTED.with(|n| n.set(depth + 1));
        self.units = self
            .rack
            .file
            .devices
            .iter()
            .map(|d| match &d.kind {
                Kind::Instrument { instrument, params, transpose, keys, velocities, gain_db } => {
                    // 建不起来（或者套得太深）就是一台不出声的：读的时候已经查过，这里不该出错
                    match (depth < DEPTH).then(|| crate::instrument::resolve_for(instrument, params, &inner).ok()).flatten() {
                        Some(mut inst) => {
                            inst.prepare(&inner);
                            inst.set_tempo(self.bpm);
                            Unit::Instrument {
                                inst,
                                transpose: *transpose,
                                keys: keys.unwrap_or((0, 127)),
                                velocities: velocities.unwrap_or((0.0, 1.0)),
                                gain: gain_of(*gain_db),
                            }
                        }
                        None => Unit::Mix { gain: 0.0 },
                    }
                }
                Kind::Effect { effect } => {
                    let slot: Option<muser_core::EffectSlot> = serde_json::from_value(effect.clone()).ok();
                    let mut chain = slot.and_then(|s| crate::effects::build_chain(&[s], &inner, self.bpm).ok()).unwrap_or_default();
                    chain.iter_mut().for_each(|f| f.prepare(&inner));
                    Unit::Effect(chain)
                }
                Kind::Mix { gain_db } => Unit::Mix { gain: gain_of(*gain_db) },
                Kind::Math { op } => Unit::Math(OPS.iter().position(|o| o == op).unwrap_or(0) as u8),
                Kind::Lfo { shape, rate, beats, bipolar } => {
                    Unit::Lfo { shape: SHAPES.iter().position(|s| s == shape).unwrap_or(0) as u8, rate: *rate, beats: *beats, bipolar: *bipolar, phase: 0.0 }
                }
                Kind::Follower { attack, release } => Unit::Follower { attack: *attack, release: *release, level: 0.0 },
            })
            .collect();
        NESTED.with(|n| n.set(depth));
        self.outs = (0..self.units.len()).map(|_| AudioBuffer::new(2, BLOCK)).collect();
        self.side = (0..self.units.len()).map(|_| AudioBuffer::new(2, BLOCK)).collect();
        self.last.iter_mut().for_each(|v| *v = f64::NAN);
        for (i, param, value) in self.fixed.clone() {
            self.turn(i, &param, value);
        }
    }

    fn set_tempo(&mut self, bpm: f64) {
        if bpm > 0.0 {
            self.bpm = bpm;
            self.each_instrument(|inst, _, _, _| inst.set_tempo(bpm));
        }
    }

    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        self.each_instrument(|inst, transpose, keys, vels| {
            let key = i32::from(note.key) + transpose;
            if (keys.0..=keys.1).contains(&note.key) && (vels.0..=vels.1).contains(&f64::from(velocity)) && (0..=127).contains(&key) {
                inst.note_on(NoteRef { key: key as u8, ..note }, velocity, accent);
            }
        });
    }

    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        self.each_instrument(|inst, transpose, _, _| {
            let key = i32::from(note.key) + transpose;
            if (0..=127).contains(&key) {
                inst.note_off(NoteRef { key: key as u8, ..note }, velocity);
            }
        });
    }

    fn midi(&mut self, message: MidiMessage) {
        self.each_instrument(|inst, transpose, _, _| match message {
            MidiMessage::PitchBend { value, .. } => inst.bend(None, value),
            MidiMessage::ControlChange { controller: 64, value, .. } => inst.pedal(None, value >= 64),
            MidiMessage::ControlChange { controller, value, .. } => inst.control(controller, value),
            MidiMessage::ChannelPressure { pressure, .. } => inst.press(None, pressure),
            MidiMessage::PolyPressure { note, pressure, .. } => {
                if let Ok(key @ 0..=127) = u8::try_from(i32::from(note) + transpose) {
                    inst.press(Some(key), pressure);
                }
            }
            _ => {}
        });
    }

    fn set_param(&mut self, name: &str, value: f64) {
        self.set(name, value);
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let n = buffer.num_frames();
        let mut written = 0;
        while written < n {
            if self.pending.is_empty() {
                let mix = self.one_block();
                // 倒着放：从尾巴上取
                self.pending.extend(mix.iter().rev());
            }
            let take = (n - written).min(self.pending.len());
            for j in 0..take {
                let s = self.pending.pop().expect("pending sample");
                buffer.channel_mut(0)[written + j] = s[0];
                if buffer.num_channels() > 1 {
                    buffer.channel_mut(1)[written + j] = s[1];
                }
            }
            written += take;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RACK: &str = r#"{ "format": "muser-yinse-rack", "name": "t", "macros": [{ "name": "wet", "value": 0.0 }],
        "devices": [
          { "id": "a", "type": "instrument", "instrument": "organ.full" },
          { "id": "b", "type": "instrument", "instrument": "organ.full", "transpose": 12, "keys": [0, 59], "gain_db": -6 },
          { "id": "sum", "type": "mix" },
          { "id": "echo", "type": "effect", "effect": { "type": "delay", "time_beats": 0.5, "feedback": 0.3, "mix": 0.2 } },
          { "id": "wob", "type": "lfo", "rate": 3.0 },
          { "id": "ring", "type": "math", "op": "multiply" }
        ],
        "cables": [
          { "from": "a", "to": "sum" }, { "from": "b", "to": "sum", "gain_db": -3 },
          { "from": "sum", "to": "echo" }, { "from": "echo", "to": "out" },
          { "from": "a", "to": "ring.a" }, { "from": "b", "to": "ring.b" }, { "from": "ring", "to": "out", "gain_db": -12 },
          { "from": "wob", "to": "sum.gain_db", "amount": 6 }, { "from": "wet", "to": "echo.mix", "amount": 0.6 }
        ] }"#;

    fn play(rack: &'static Rack, params: &Params, keys: &[u8], blocks: usize) -> Vec<f32> {
        let mut p = Playing::new(rack, params);
        p.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
        for k in keys {
            p.note_on(NoteRef { channel: 0, key: *k, id: None }, 0.8, false);
        }
        let mut out = Vec::new();
        for _ in 0..blocks {
            // 故意不是 64 的整数倍
            let mut buf = AudioBuffer::<f32>::new(2, 100);
            p.process(&mut buf);
            out.extend_from_slice(buf.channel(0));
        }
        out
    }

    #[test]
    fn a_rack_plays_and_its_cables_do_what_they_say() {
        let rack: &'static Rack = Box::leak(Box::new(parse(RACK, Path::new("/tmp/t.yinse.json")).unwrap()));
        assert_eq!(rack.summary(), "rack: 2 instruments, 1 effect, 1 mix, 1 math, 1 lfo, 9 cable(s)");
        // 算的顺序：乐器在混音前面，混音在效果器前面
        let at = |id: &str| rack.order.iter().position(|i| rack.file.devices[*i].id == id).unwrap();
        assert!(at("a") < at("sum") && at("b") < at("sum") && at("sum") < at("echo") && at("b") < at("ring"));
        let rms = |y: &[f32]| (y.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / y.len() as f64).sqrt();
        let high = play(rack, &Params::default(), &[72], 200);
        let low = play(rack, &Params::default(), &[48], 200);
        assert!(rms(&high[4800..]) > 0.005 && high.iter().all(|v| v.is_finite()));
        // 低音区两台乐器都响，高音区只有一台：低的更响
        assert!(rms(&low[4800..]) > 1.15 * rms(&high[4800..]), "{} against {}", rms(&low[4800..]), rms(&high[4800..]));
        // lfo 在摆混音的音量：一秒里响度有起伏
        let chunks: Vec<f64> = high[9600..].chunks(1600).map(rms).collect();
        let (lo, hi) = chunks.iter().fold((f64::MAX, 0.0f64), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!(hi > 1.2 * lo, "the lfo moves the level: {lo} … {hi}");
        // 宏：把回声开大，声音就不一样了
        let mut wet = Params::default();
        wet.apply(rack, &[("wet".to_string(), serde_json::json!(1.0))].into_iter().collect()).unwrap();
        let echo = play(rack, &wet, &[72], 200);
        let diff = high.iter().zip(&echo).map(|(a, b)| f64::from((a - b).abs())).sum::<f64>() / high.len() as f64;
        assert!(diff > 1e-3, "the macro changes the sound ({diff})");
        assert!(wet.apply(rack, &[("nope".to_string(), serde_json::json!(1.0))].into_iter().collect()).is_err());
        assert_eq!(rack.knob("wet"), Some((0.0, 0.0, 1.0)));
    }

    /// 声音的线可以绕成圈：回声送回混音，一遍一遍地再来；增益过了 1 也不会涨到没边。
    #[test]
    fn sound_can_go_round_in_a_loop() {
        let text = |gain: f64| {
            format!(
                r#"{{ "format": "muser-yinse-rack", "name": "loop", "devices": [
              {{ "id": "a", "type": "instrument", "instrument": "organ.full" }}, {{ "id": "sum", "type": "mix" }},
              {{ "id": "echo", "type": "effect", "effect": {{ "type": "delay", "time_seconds": 0.1, "feedback": 0.0, "mix": 1.0 }} }} ],
              "cables": [ {{ "from": "a", "to": "sum" }}, {{ "from": "sum", "to": "out" }}, {{ "from": "sum", "to": "echo" }}, {{ "from": "echo", "to": "sum", "gain_db": {gain} }} ] }}"#
            )
        };
        let run = |gain: f64| -> Vec<f32> {
            let rack: &'static Rack = Box::leak(Box::new(parse(&text(gain), Path::new("/tmp/loop.yinse.json")).unwrap()));
            assert!(rack.loops);
            let mut p = Playing::new(rack, &Params::default());
            p.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 480, num_channels: 2 });
            p.note_on(NoteRef { channel: 0, key: 60, id: None }, 0.8, false);
            let mut out = Vec::new();
            for block in 0..200 {
                if block == 5 {
                    p.note_off(NoteRef { channel: 0, key: 60, id: None }, 0.0);
                }
                let mut buf = AudioBuffer::<f32>::new(2, 480);
                p.process(&mut buf);
                out.extend_from_slice(buf.channel(0));
            }
            out
        };
        let peak = |y: &[f32]| y.iter().fold(0f32, |m, v| m.max(v.abs()));
        // 松手半秒以后还有一遍遍的回声（-6 dB 一遍）；一秒半以后比半秒的时候轻
        let y = run(-6.0);
        assert!(peak(&y[24_000..33_600]) > 0.002 && peak(&y[72_000..81_600]) < 0.5 * peak(&y[24_000..33_600]), "echoes come round and die away");
        // 一遍比一遍响的（+6 dB）：封了顶，不会涨到没边
        assert!(peak(&run(6.0)) <= 4.0);
    }

    /// 一台机架当效果器：声音从 in 进去；干的直接到出口、另一路过回声再到出口。
    #[test]
    fn a_rack_can_be_an_effect() {
        use manguebyte::prelude::Processor;
        let dir = std::env::temp_dir().join(format!("muser-rack-fx-{}", std::process::id())).join("instruments").join("rack").join("t").join("room");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("room.yinse.json");
        std::fs::write(
            &file,
            r#"{ "format": "muser-yinse-rack", "name": "room", "devices": [
              { "id": "echo", "type": "effect", "effect": { "type": "delay", "time_seconds": 0.05, "feedback": 0.0, "mix": 1.0 } } ],
              "cables": [ { "from": "in", "to": "out" }, { "from": "in", "to": "echo" }, { "from": "echo", "to": "out", "gain_db": -6 } ] }"#,
        )
        .unwrap();
        let mut fx = RackFx::new(&format!("yinse:{}", file.display()), 0.0, 1.0, 120.0).unwrap();
        fx.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 100, num_channels: 2 });
        // 一下脉冲：64 个样本以后出来（干的），再过 50 毫秒一个回声，轻 6 dB
        let mut out = Vec::new();
        for block in 0..40 {
            let mut buf = AudioBuffer::<f32>::new(2, 100);
            if block == 0 {
                buf.channel_mut(0)[0] = 1.0;
                buf.channel_mut(1)[0] = 1.0;
            }
            fx.process(&mut buf);
            out.extend_from_slice(buf.channel(0));
        }
        assert!((out[64] - 1.0).abs() < 1e-4 && out[..64].iter().all(|v| v.abs() < 1e-6), "the dry sound comes out 64 samples late: {:?}", &out[60..68]);
        let echo = out[64 + 2300..64 + 2500].iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!((echo - 0.5).abs() < 0.1, "an echo 50 ms later, 6 dB down: {echo}");
        // 没有从 in 出来的线的机架当不了效果器
        let rack: &'static Rack = Box::leak(Box::new(parse(RACK, Path::new("/tmp/t.yinse.json")).unwrap()));
        assert!(!rack.audio.iter().any(|c| c.0 == IN));
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("muser-rack-fx-{}", std::process::id())));
    }

    #[test]
    fn says_what_is_wrong_with_the_cables() {
        let bad = |from: &str, to: &str| parse(&RACK.replace(from, to), Path::new("/tmp/t.yinse.json")).err().unwrap_or_default();
        // 绕成圈不算错了（反馈）
        assert!(parse(&RACK.replace(r#"{ "from": "echo", "to": "out" }"#, r#"{ "from": "echo", "to": "sum" }"#), Path::new("/tmp/t.yinse.json"))
            .is_ok_and(|r| r.loops));
        assert!(bad(r#""to": "ring.a""#, r#""to": "ring""#).contains("ring.a"));
        assert!(bad(r#"{ "from": "a", "to": "sum" }"#, r#"{ "from": "a", "to": "b" }"#).contains("no sound input"));
        assert!(bad(r#""to": "echo.mix""#, r#""to": "echo.nope""#).contains("write 'nope' on the effect"));
        assert!(bad(r#""from": "wob""#, r#""from": "nobody""#).contains("no device or macro"));
        assert!(bad(r#""to": "sum.gain_db""#, r#""to": "sum""#).contains("goes to a knob"));
        assert!(bad(r#""op": "multiply""#, r#""op": "divide""#).contains("one of add"));
        assert!(bad(r#""id": "sum""#, r#""id": "out""#).contains("device id"));
        // 什么都没接到出口
        assert!(bad(r#""to": "out""#, r#""to": "sum""#).len() > 5);
        assert!(bad(r#""instrument": "organ.full" }"#, r#""instrument": "no.such" }"#).contains("a:"));
    }
}
