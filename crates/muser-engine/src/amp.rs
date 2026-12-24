//! 吉他音箱（`amp`）：前级 → 音色旋钮 → 后级 → 箱体，照一台真音箱的顺序，旋钮也是音箱上的那几个（0 – 10，5 是正中）。
//!
//! 直录的电吉他（`yinse:pluck/…-di`、别的乐器的干声也行）接在它前面。和 `distortion` 的区别：那个是一块失真踏板的做法
//!（两级削波、一个音色低通）；这个是整台音箱，清音也归它管，失真从前级的增益来。
//!
//! 每一台音箱的数（前级几级、每一级之前留多少低频、音色电路的底子、它自己的音色）和每一只箱体的数不在这里：
//! 在音色库里（muser-yinse 的 `effects/amp/…`、`effects/cabinet/…`，见 [`crate::fx_library`]），写成 `"model": "yinse:amp/freepats/clean"`。
//! 这里只有怎么算，和一台朴素的音箱、一只朴素的箱体（[`AmpModel::plain`]、[`CabinetModel::plain`]）：没写机型、或库里没有那一台时用。
//!
//! 响度补偿和 `distortion` 一样是静态的：`prepare` 时用一个和弦把整条链按增益 0 – 10 各跑一遍，记下响度的变化，
//! 演奏时查表——拧大增益是更脏，不是更响。前级削波的几级在四倍的采样率上算（见 [`OVERSAMPLE`]），有几十个采样的延迟，渲染器会对齐。

use manguebyte::dsp::{Oversampled, ShaperCurve, Waveshaper};
use manguebyte::prelude::{AudioBuffer, Filter, FilterShape, ProcessSpec, Processor};

/// 参考信号的峰值（约 -12 dBFS，乐器轨的常见电平）。
const REFERENCE_AMP: f32 = 0.25;

/// 后级离削波留多少余量（dB）：校准过的吉他（参考乐句 -20 LUFS）拨弦的峰在 -4 dBFS 上下，原样送进削波曲线的话，
/// 清音机型在增益 0 就已经改掉了 16% 的波形（听得出毛）；压低 10 dB 再进，只有最重的那几下碰到。
const POWER_DB: f64 = -10.0;

/// 一台音箱的数据（音色库里 `effects/amp/<作者>/<名>/<名>.yinse.json`）。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AmpModel {
    pub format: String,
    pub version: u32,
    pub name: String,
    /// 前级各级的削波曲线：`soft`（软削）、`tanh`。
    pub stages: Vec<String>,
    /// 增益旋钮 0 和 10 时前级一共推多少 dB（各级平分）。负的是留余量：清音机型在 5 以下拨弦的峰也不碰削波。
    pub drive_db: [f64; 2],
    /// 第一级的直流偏置（不对称，偶次谐波：电子管的味道）。
    pub bias: f64,
    /// 进前级之前。
    pub input: AmpInput,
    /// 音色电路的底子。
    pub tone: AmpTone,
    /// 这台音箱自己的音色（前级之后固定的几段：频率、增益 dB、Q），旋钮动不了它。
    #[serde(default)]
    pub voice: Vec<[f64; 3]>,
    /// 没写箱体时用哪只（`yinse:cabinet/…`；空着是引擎里朴素的那只）。
    #[serde(default)]
    pub cabinet: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AmpInput {
    /// 高通
    pub low_cut_hz: f64,
    /// 450 Hz 的低架（负的，把低频让出去）
    pub low_shelf_db: f64,
    /// 中频的峰：频率、增益
    pub mid_push: [f64; 2],
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AmpTone {
    /// 中频：频率、旋钮在 5 时的增益 dB
    pub mid: [f64; 2],
    /// 后级的"亮"（presence 旋钮在 5 时）：频率、增益
    pub presence: [f64; 2],
}

/// 一只箱体的数据（`effects/cabinet/<作者>/<名>/<名>.yinse.json`）：一串滤波器。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct CabinetModel {
    pub format: String,
    pub version: u32,
    pub name: String,
    pub filters: Vec<CabinetFilter>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct CabinetFilter {
    /// `highpass` `lowpass` `peak` `low_shelf` `high_shelf`
    pub shape: String,
    pub hz: f64,
    pub q: f64,
    #[serde(default)]
    pub gain_db: f64,
}

pub const FORMAT: &str = "muser-yinse-amp";
pub const CABINET_FORMAT: &str = "muser-yinse-cabinet";

impl AmpModel {
    /// 引擎里朴素的那一台（没写机型、或库里没有那一台时用）：一级软削，不带任何一台真音箱的音色，旋钮在正中是平的。
    pub fn plain() -> Self {
        Self {
            format: FORMAT.into(),
            version: 1,
            name: "plain".into(),
            stages: vec!["soft".into()],
            drive_db: [-16.0, 12.0],
            bias: 0.02,
            input: AmpInput { low_cut_hz: 60.0, low_shelf_db: 0.0, mid_push: [1000.0, 0.0] },
            tone: AmpTone { mid: [700.0, 0.0], presence: [3000.0, 0.0] },
            voice: Vec::new(),
            cabinet: String::new(),
        }
    }

    /// 数是不是在说得通的范围里。
    pub fn check(&self) -> Result<(), String> {
        if self.stages.is_empty() || self.stages.len() > 6 {
            return Err(format!("amp '{}': stages must list 1 to 6 clipping curves (soft / tanh)", self.name));
        }
        if let Some(bad) = self.stages.iter().find(|s| curve(s).is_none()) {
            return Err(format!("amp '{}': stage '{bad}' is not a clipping curve (soft / tanh)", self.name));
        }
        let hz = |v: f64| (10.0..=20_000.0).contains(&v);
        let db = |v: f64| (-60.0..=80.0).contains(&v);
        let ok = hz(self.input.low_cut_hz)
            && db(self.input.low_shelf_db)
            && hz(self.input.mid_push[0])
            && db(self.input.mid_push[1])
            && hz(self.tone.mid[0])
            && db(self.tone.mid[1])
            && hz(self.tone.presence[0])
            && db(self.tone.presence[1])
            && db(self.drive_db[0])
            && db(self.drive_db[1])
            && self.bias.abs() <= 0.5
            && self.voice.iter().all(|v| hz(v[0]) && db(v[1]) && (0.1..=20.0).contains(&v[2]));
        if !ok {
            return Err(format!("amp '{}': a frequency, gain or Q is out of range (10 Hz - 20 kHz, -60 - 80 dB, Q 0.1 - 20, bias within 0.5)", self.name));
        }
        Ok(())
    }

    /// `yinse:amp/…` → 那一台；没写（空）是朴素的那一台。库里没有时也是朴素的那一台（[`crate::fx_library::missing`] 会报）。
    pub fn load(spec: &str) -> Result<Self, String> {
        if spec.trim().is_empty() {
            return Ok(Self::plain());
        }
        match crate::fx_library::load::<Self>(spec, FORMAT)? {
            Some(m) => m.check().map(|()| m),
            None => {
                crate::trace(|| format!("amp: '{spec}' is not in the yinse libraries, using the plain built-in amp"));
                Ok(Self::plain())
            }
        }
    }
}

impl CabinetModel {
    /// 引擎里朴素的那一只：80 Hz 以下不要，5.5 kHz 以上四阶滚降（喇叭都这样），别的没有。
    pub fn plain() -> Self {
        let f = |shape: &str, hz: f64, q: f64| CabinetFilter { shape: shape.into(), hz, q, gain_db: 0.0 };
        Self {
            format: CABINET_FORMAT.into(),
            version: 1,
            name: "plain".into(),
            filters: vec![f("highpass", 80.0, 0.7), f("lowpass", 5500.0, 0.8), f("lowpass", 5500.0, 0.8)],
        }
    }

    pub fn check(&self) -> Result<(), String> {
        if self.filters.len() > 16 {
            return Err(format!("cabinet '{}': at most 16 filters", self.name));
        }
        for f in &self.filters {
            if shape(f).is_none() || !(10.0..=20_000.0).contains(&f.hz) || !(0.1..=20.0).contains(&f.q) || !(-40.0..=40.0).contains(&f.gain_db) {
                return Err(format!(
                    "cabinet '{}': filter {{ shape {}, hz {}, q {}, gain_db {} }} is not valid (shape highpass / lowpass / peak / low_shelf / high_shelf, 10 Hz - 20 kHz, Q 0.1 - 20, within 40 dB)",
                    self.name, f.shape, f.hz, f.q, f.gain_db
                ));
            }
        }
        Ok(())
    }

    /// `yinse:cabinet/…` → 那一只；`none` 不过箱体（None）；空着、库里没有是朴素的那一只。
    pub fn load(spec: &str) -> Result<Option<Self>, String> {
        let s = spec.trim();
        if s.eq_ignore_ascii_case("none") {
            return Ok(None);
        }
        if s.is_empty() {
            return Ok(Some(Self::plain()));
        }
        match crate::fx_library::load::<Self>(s, CABINET_FORMAT)? {
            Some(c) => c.check().map(|()| Some(c)),
            None => {
                crate::trace(|| format!("cabinet: '{s}' is not in the yinse libraries, using the plain built-in cabinet"));
                Ok(Some(Self::plain()))
            }
        }
    }

    pub fn build(&self) -> Vec<Filter<f32>> {
        self.filters.iter().filter_map(|f| shape(f).map(|s| Filter::new(s, f.hz, f.q))).collect()
    }
}

fn curve(name: &str) -> Option<ShaperCurve> {
    match name.trim().to_ascii_lowercase().as_str() {
        "soft" => Some(ShaperCurve::SoftClip),
        "tanh" => Some(ShaperCurve::Tanh),
        _ => None,
    }
}

fn shape(f: &CabinetFilter) -> Option<FilterShape> {
    Some(match f.shape.trim().to_ascii_lowercase().as_str() {
        "highpass" => FilterShape::Highpass,
        "lowpass" => FilterShape::Lowpass,
        "peak" => FilterShape::Peak { gain_db: f.gain_db },
        "low_shelf" => FilterShape::LowShelf { gain_db: f.gain_db },
        "high_shelf" => FilterShape::HighShelf { gain_db: f.gain_db },
        _ => return None,
    })
}

/// 旋钮（0 – 10）偏离正中多少 dB：每一格 2 dB。
fn knob(v: f64) -> f64 {
    (v.clamp(0.0, 10.0) - 5.0) * 2.0
}

/// 旋钮的位置。
#[derive(Clone, Copy)]
pub struct Knobs {
    pub gain: f64,
    pub bass: f64,
    pub mid: f64,
    pub treble: f64,
    pub presence: f64,
}

/// 前级削波的那几级在几倍的采样率上算。
///
/// 削波生出来的泛音一直排到很高，超过采样率一半的会折回来，落在不是泛音的地方（混叠）——真的音箱没有这种声音，听着是一层沙沙的颗粒、"电子味"。
/// 量过：988 Hz 以上的音过 lead / metal（三、四级 tanh），不在泛音上的能量只比整个信号低 34–49 dB；crunch、clean 在 -78 dB 以下。
/// 主音在高把位上最明显。四倍就够了（八倍、十六倍量出来一样），见 `high_notes_through_a_high_gain_model_stay_harmonic`。
const OVERSAMPLE: usize = 4;

/// 级和级之间的耦合，在高采样率上、用双精度算：90 Hz 以下不往下一级送（二阶高通），7.5 kHz 以上收掉（二阶低通），再去直流（5 Hz）。
/// 不用单精度的滤波器：采样率乘上去以后，90 Hz 相对采样率只有万分之几，单精度的系数和状态不够准，出来一层底噪
///（量过：十六倍时比八倍还脏，就是它）。
#[derive(Clone)]
struct Coupling {
    sr: f64,
    /// 每个声道：高通的两个状态、低通的两个状态、去直流的一个状态
    state: Vec<[f64; 5]>,
}

impl Coupling {
    fn new() -> Self {
        Self { sr: 48_000.0, state: Vec::new() }
    }

    /// `through`：高通和低通过不过（第一级前面没有级间耦合，只去直流）。
    fn process(&mut self, buf: &mut AudioBuffer<f32>, through: bool) {
        // 状态变量滤波器（梯形积分），Q 0.7
        let coef = |hz: f64| {
            let g = (std::f64::consts::PI * hz / self.sr).tan();
            (g, 1.0 / (1.0 + g * (g + 1.0 / 0.7)))
        };
        let ((gh, ah), (gl, al)) = (coef(90.0), coef(7500.0));
        let dc = 1.0 - (-std::f64::consts::TAU * 5.0 / self.sr).exp();
        let k = 1.0 / 0.7;
        for (c, st) in self.state.iter_mut().enumerate().take(buf.num_channels()) {
            for v in buf.channel_mut(c).iter_mut() {
                let mut x = f64::from(*v);
                if through {
                    // 高通 = 输入 - k·带通 - 低通
                    let v1 = ah * (st[0] + gh * (x - st[1]));
                    let v2 = st[1] + gh * v1;
                    st[0] = 2.0 * v1 - st[0];
                    st[1] = 2.0 * v2 - st[1];
                    x = x - k * v1 - v2;
                    let v1 = al * (st[2] + gl * (x - st[3]));
                    let v2 = st[3] + gl * v1;
                    st[2] = 2.0 * v1 - st[2];
                    st[3] = 2.0 * v2 - st[3];
                    x = v2;
                }
                st[4] += dc * (x - st[4]);
                *v = (x - st[4]) as f32;
            }
        }
    }
}

/// 前级：几级削波，级和级之间的耦合。在高采样率上算（见 [`OVERSAMPLE`]）。
struct Drive {
    shapers: Vec<Waveshaper<f32>>,
    /// 每一级后面去直流；第二级起，进这一级之前先过级间耦合（90 Hz 以下不往下一级送，收一点高频。
    /// 切得再高的话低音弦上的音进不了后面几级，削不动）
    after: Vec<Coupling>,
    between: Vec<Coupling>,
    bias: f32,
}

impl Processor<f32> for Drive {
    fn prepare(&mut self, spec: &ProcessSpec) {
        for c in self.after.iter_mut().chain(&mut self.between) {
            c.sr = spec.sample_rate;
            c.state = vec![[0.0; 5]; spec.num_channels.max(1)];
        }
    }

    fn process(&mut self, buf: &mut AudioBuffer<f32>) {
        let bias = self.bias;
        for i in 0..self.shapers.len() {
            if i == 0 && bias != 0.0 {
                buf.iter_channels_mut().for_each(|ch| ch.iter_mut().for_each(|x| *x += bias));
            }
            if i > 0 {
                self.between[i - 1].process(buf, true);
            }
            self.shapers[i].process(buf);
            if i == 0 && bias != 0.0 {
                // 偏置在静音时也有输出：减掉，不然去直流的滤波器从 0 追上去，开头"啪"一声
                let rest = self.shapers[i].shape(bias);
                buf.iter_channels_mut().for_each(|ch| ch.iter_mut().for_each(|x| *x -= rest));
            }
            self.after[i].process(buf, false);
        }
    }

    fn reset(&mut self) {
        self.after.iter_mut().chain(&mut self.between).for_each(|c| c.state.iter_mut().for_each(|s| *s = [0.0; 5]));
    }
}

/// 整条链（不含响度补偿、输出）。
struct Chain {
    model: AmpModel,
    pre: Vec<Filter<f32>>,
    drive: Oversampled<Drive>,
    /// 音色旋钮：低、中、高
    tone: [Filter<f32>; 3],
    /// 机型自己的音色（见 [`Model::voice`]）
    voice: Vec<Filter<f32>>,
    power: Waveshaper<f32>,
    presence: Filter<f32>,
    cab: Vec<Filter<f32>>,
}

impl Chain {
    fn new(m: &AmpModel, k: Knobs, cab: Option<&CabinetModel>) -> Self {
        let n = m.stages.len();
        let drive = Self::drive_db(m, k.gain) / n as f64;
        Self {
            model: m.clone(),
            pre: vec![
                Filter::new(FilterShape::Highpass, m.input.low_cut_hz, 0.7),
                Filter::new(FilterShape::LowShelf { gain_db: m.input.low_shelf_db }, 450.0, 0.7),
                Filter::new(FilterShape::Peak { gain_db: m.input.mid_push[1] }, m.input.mid_push[0], 0.8),
                Filter::new(FilterShape::Lowpass, 10_000.0, 0.7),
            ],
            drive: Oversampled::new(
                Drive {
                    shapers: m.stages.iter().map(|c| Waveshaper::new(curve(c).unwrap_or(ShaperCurve::SoftClip)).with_drive_db(drive)).collect(),
                    after: vec![Coupling::new(); n],
                    between: vec![Coupling::new(); n.saturating_sub(1)],
                    bias: m.bias as f32,
                },
                OVERSAMPLE,
            ),
            tone: [
                // 前级把低频让出去了多少，音色电路在这儿补回来（旋钮在 5 时补齐），再加旋钮
                Filter::new(FilterShape::LowShelf { gain_db: -m.input.low_shelf_db * 0.8 + knob(k.bass) }, 300.0, 0.7),
                Filter::new(FilterShape::Peak { gain_db: m.tone.mid[1] + knob(k.mid) }, m.tone.mid[0], 0.8),
                Filter::new(FilterShape::HighShelf { gain_db: knob(k.treble) }, 2200.0, 0.7),
            ],
            voice: m.voice.iter().map(|&[hz, gain_db, q]| Filter::new(FilterShape::Peak { gain_db }, hz, q)).collect(),
            // 后级：只把最响的地方压一点
            power: Waveshaper::new(ShaperCurve::SoftClip).with_drive_db(POWER_DB),
            presence: Filter::new(FilterShape::Peak { gain_db: m.tone.presence[1] + knob(k.presence) }, m.tone.presence[0], 0.9),
            cab: cab.map(CabinetModel::build).unwrap_or_default(),
        }
    }

    fn drive_db(m: &AmpModel, gain: f64) -> f64 {
        m.drive_db[0] + (m.drive_db[1] - m.drive_db[0]) * gain.clamp(0.0, 10.0) / 10.0
    }

    fn set(&mut self, k: Knobs) {
        let m = &self.model;
        let drive = Self::drive_db(m, k.gain) / m.stages.len() as f64;
        self.drive.inner_mut().shapers.iter_mut().for_each(|s| s.set_drive_db(drive));
        self.tone[0].set_shape(FilterShape::LowShelf { gain_db: -m.input.low_shelf_db * 0.8 + knob(k.bass) });
        self.tone[1].set_shape(FilterShape::Peak { gain_db: m.tone.mid[1] + knob(k.mid) });
        self.tone[2].set_shape(FilterShape::HighShelf { gain_db: knob(k.treble) });
        self.presence.set_shape(FilterShape::Peak { gain_db: m.tone.presence[1] + knob(k.presence) });
    }

    fn filters(&mut self) -> impl Iterator<Item = &mut Filter<f32>> {
        self.pre.iter_mut().chain(self.tone.iter_mut()).chain(self.voice.iter_mut()).chain(std::iter::once(&mut self.presence)).chain(self.cab.iter_mut())
    }

    fn prepare(&mut self, spec: &ProcessSpec) {
        self.filters().for_each(|f| f.prepare(spec));
        self.drive.prepare(spec);
    }

    fn reset(&mut self) {
        self.filters().for_each(|f| f.reset());
        self.drive.reset();
    }

    fn process(&mut self, buf: &mut AudioBuffer<f32>) {
        self.pre.iter_mut().for_each(|f| f.process(buf));
        self.drive.process(buf);
        self.tone.iter_mut().for_each(|f| f.process(buf));
        self.voice.iter_mut().for_each(|f| f.process(buf));
        self.power.process(buf);
        self.presence.process(buf);
        self.cab.iter_mut().for_each(|f| f.process(buf));
    }
}

pub struct Amp {
    model: AmpModel,
    cabinet: Option<CabinetModel>,
    knobs: Knobs,
    output: f32,
    chain: Chain,
    /// 增益 0, 1, …, 10 时的补偿（见模块说明）。
    table: Vec<f32>,
    spec: Option<ProcessSpec>,
}

impl Amp {
    /// `model`：`yinse:amp/…`（空着是引擎里朴素的那一台）；`cabinet`：`auto`（这台音箱自己的）、`none`、`yinse:cabinet/…`。
    pub fn new(model: &str, cabinet: &str, knobs: Knobs, output_db: f64) -> Result<Self, String> {
        let model = AmpModel::load(model)?;
        let cabinet = CabinetModel::load(if cabinet.trim().eq_ignore_ascii_case("auto") { &model.cabinet } else { cabinet })?;
        Ok(Self::with(model, cabinet, knobs, output_db))
    }

    /// 直接给数据（不经过音色库）。
    pub fn with(model: AmpModel, cabinet: Option<CabinetModel>, knobs: Knobs, output_db: f64) -> Self {
        let chain = Chain::new(&model, knobs, cabinet.as_ref());
        Self { model, cabinet, knobs, output: db(output_db), chain, table: Vec::new(), spec: None }
    }

    /// 改一个旋钮：`gain` `bass` `mid` `treble` `presence`（0 – 10）、`output_db`。
    pub fn set(&mut self, name: &str, v: f64) {
        match name {
            "gain" => self.knobs.gain = v,
            "bass" => self.knobs.bass = v,
            "mid" => self.knobs.mid = v,
            "treble" => self.knobs.treble = v,
            "presence" => self.knobs.presence = v,
            "output_db" => {
                self.output = db(v);
                return;
            }
            _ => return,
        }
        self.chain.set(self.knobs);
        // 音色旋钮动了，响度也跟着变：重量一遍（十一个点，每个 0.2 秒的信号，几毫秒）
        if name != "gain" {
            if let Some(spec) = self.spec {
                self.table = (0..=10).map(|g| self.measure(&spec, f64::from(g))).collect();
            }
        }
    }

    fn gain(&self) -> f32 {
        if self.table.is_empty() {
            return 1.0;
        }
        let x = self.knobs.gain.clamp(0.0, (self.table.len() - 1) as f64);
        let i = (x.floor() as usize).min(self.table.len() - 2);
        let t = (x - i as f64) as f32;
        self.table[i] + (self.table[i + 1] - self.table[i]) * t
    }

    /// 用和弦锯齿波（E2 / B2 / E3）跑一遍整条链，量 RMS 的变化。
    fn measure(&self, spec: &ProcessSpec, gain: f64) -> f32 {
        let mut c = Chain::new(&self.model, Knobs { gain, ..self.knobs }, self.cabinet.as_ref());
        let mono = ProcessSpec { num_channels: 1, max_block_size: 2048, ..*spec };
        c.prepare(&mono);
        let sr = spec.sample_rate;
        let n = (sr * 0.2) as usize;
        let saw = |f: f64, i: usize| (2.0 * ((i as f64 * f / sr) % 1.0) - 1.0) as f32;
        let x: Vec<f32> = (0..n).map(|i| REFERENCE_AMP / 3.0 * (saw(82.41, i) + saw(123.47, i) + saw(164.81, i))).collect();
        let mut out = vec![0f32; n];
        for a in (0..n).step_by(2048) {
            let z = (a + 2048).min(n);
            let mut b = AudioBuffer::<f32>::new(1, z - a);
            b.channel_mut(0).copy_from_slice(&x[a..z]);
            c.process(&mut b);
            out[a..z].copy_from_slice(b.channel(0));
        }
        let rms = |v: &[f32]| (v.iter().map(|a| a * a).sum::<f32>() / v.len() as f32).sqrt();
        let (a, b) = (rms(&x[n / 4..]), rms(&out[n / 4..]));
        if b > 1e-9 {
            (a / b).clamp(0.01, 16.0)
        } else {
            1.0
        }
    }
}

fn db(v: f64) -> f32 {
    10f64.powf(v / 20.0) as f32
}

impl Processor<f32> for Amp {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.chain = Chain::new(&self.model, self.knobs, self.cabinet.as_ref());
        self.chain.prepare(spec);
        self.spec = Some(*spec);
        self.table = (0..=10).map(|g| self.measure(spec, f64::from(g))).collect();
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        self.chain.process(buffer);
        let g = self.gain() * self.output;
        buffer.iter_channels_mut().for_each(|ch| ch.iter_mut().for_each(|x| *x *= g));
    }

    fn reset(&mut self) {
        self.chain.reset();
    }

    /// 高采样率那一段的升、降采样滤波器带来的延迟（渲染器按它把这条轨对齐）。
    fn latency_samples(&self) -> usize {
        self.chain.drive.latency_samples()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用的几台音箱和箱体：和音色库里的一样（`effects/amp/freepats/clean` 等），抄在这里是为了测试不依赖本机装没装库。
    fn amp(name: &str, cabinet: &str, knobs: Knobs) -> Amp {
        let m = |stages: &[&str], drive: [f64; 2], bias: f64, input: (f64, f64, [f64; 2]), mid: [f64; 2], presence: [f64; 2], voice: &[[f64; 3]]| AmpModel {
            format: FORMAT.into(),
            version: 1,
            name: name.into(),
            stages: stages.iter().map(|s| (*s).to_string()).collect(),
            drive_db: drive,
            bias,
            input: AmpInput { low_cut_hz: input.0, low_shelf_db: input.1, mid_push: input.2 },
            tone: AmpTone { mid, presence },
            voice: voice.to_vec(),
            cabinet: String::new(),
        };
        let model = match name {
            "crunch" => m(&["soft", "tanh"], [-6.0, 30.0], 0.1, (90.0, -6.0, [800.0, 4.0]), [650.0, -3.0], [2800.0, 4.0], &[]),
            "lead" => m(
                &["soft", "tanh", "tanh"],
                [12.0, 46.0],
                0.08,
                (110.0, -8.0, [1000.0, 6.0]),
                [700.0, 1.0],
                [3000.0, 3.0],
                &[[200.0, -3.0, 1.0], [500.0, 7.0, 0.8], [1300.0, -5.0, 1.0], [2700.0, 2.0, 0.8], [7500.0, -5.0, 0.7]],
            ),
            "metal" => m(
                &["tanh", "tanh", "tanh", "tanh"],
                [22.0, 58.0],
                0.04,
                (140.0, -9.0, [1300.0, 5.0]),
                [600.0, -6.0],
                [3400.0, 4.0],
                &[[95.0, 5.0, 1.0], [195.0, -4.0, 1.0], [1550.0, -6.0, 1.1]],
            ),
            _ => m(&["soft"], [-16.0, 8.0], 0.02, (60.0, 0.0, [1000.0, 0.0]), [1050.0, -8.0], [3600.0, 4.5], &[]),
        };
        let f = |shape: &str, hz: f64, q: f64, gain_db: f64| CabinetFilter { shape: shape.into(), hz, q, gain_db };
        let cab = |filters: Vec<CabinetFilter>| Some(CabinetModel { format: CABINET_FORMAT.into(), version: 1, name: cabinet.into(), filters });
        let cabinet = match (cabinet, name) {
            ("none", _) => None,
            ("combo", _) | ("auto", "clean") => {
                cab(vec![f("highpass", 80.0, 0.9, 0.0), f("peak", 125.0, 1.3, 6.0), f("lowpass", 5500.0, 0.8, 0.0), f("lowpass", 5500.0, 0.8, 0.0)])
            }
            _ => cab(vec![
                f("highpass", 70.0, 0.8, 0.0),
                f("peak", 105.0, 1.4, 4.0),
                f("peak", 480.0, 0.8, -3.5),
                f("lowpass", 6000.0, 0.8, 0.0),
                f("lowpass", 6000.0, 0.8, 0.0),
            ]),
        };
        model.check().unwrap();
        Amp::with(model, cabinet, knobs, 0.0)
    }

    const NOON: Knobs = Knobs { gain: 5.0, bass: 5.0, mid: 5.0, treble: 5.0, presence: 5.0 };

    fn chord(n: usize) -> AudioBuffer<f32> {
        let mut b = AudioBuffer::<f32>::new(2, n);
        for c in 0..2 {
            for (i, x) in b.channel_mut(c).iter_mut().enumerate() {
                let t = i as f64 / 48_000.0;
                *x = (f64::from(REFERENCE_AMP) / 3.0
                    * [82.41, 123.47, 164.81].iter().enumerate().map(|(k, f)| 2.0 * ((t * f + 0.3 * k as f64) % 1.0) - 1.0).sum::<f64>())
                    as f32;
            }
        }
        b
    }
    fn run(a: &mut Amp, input: &AudioBuffer<f32>) -> AudioBuffer<f32> {
        a.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 512, num_channels: 2 });
        let mut out = input.clone();
        let n = out.num_frames();
        let mut at = 0;
        while at < n {
            let z = (at + 512).min(n);
            out.windowed(at..z, |b| a.process(b));
            at = z;
        }
        out
    }
    fn rms(b: &AudioBuffer<f32>) -> f32 {
        let x = &b.channel(0)[12_000..];
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }
    /// 一个正弦过去以后，基频之外还剩多少（谐波失真，0 – 1）。
    fn dirt(a: &mut Amp, hz: f64) -> f64 {
        let n = 48_000;
        let mut b = AudioBuffer::<f32>::new(2, n);
        for c in 0..2 {
            b.channel_mut(c).iter_mut().enumerate().for_each(|(i, x)| *x = REFERENCE_AMP * (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin() as f32);
        }
        let out = run(a, &b);
        let x = &out.channel(0)[24_000..];
        let w = std::f64::consts::TAU * hz / 48_000.0;
        let (re, im) =
            x.iter().enumerate().fold((0.0, 0.0), |(r, i), (k, v)| (r + f64::from(*v) * (w * k as f64).cos(), i + f64::from(*v) * (w * k as f64).sin()));
        let fund = 2.0 * (re * re + im * im) / (x.len() as f64).powi(2);
        let total = x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64;
        (1.0 - fund / total.max(1e-12)).max(0.0).sqrt()
    }

    /// 静音进、静音出：偏置不能在开头（或者中途拧增益时）漏成"啪"的一声。
    #[test]
    fn silence_stays_silent() {
        let peak = |b: &AudioBuffer<f32>| b.channel(0).iter().fold(0f32, |m, v| m.max(v.abs()));
        for m in ["clean", "crunch", "lead", "metal"] {
            let mut a = amp(m, "auto", NOON);
            let out = run(&mut a, &AudioBuffer::<f32>::new(2, 4800));
            assert!(peak(&out) < 1e-4, "{m}: 开头漏出 {}", peak(&out));
            a.set("gain", 9.0);
            let mut b = AudioBuffer::<f32>::new(2, 512);
            a.process(&mut b);
            assert!(peak(&b) < 1e-4, "{m}: 拧增益漏出 {}", peak(&b));
        }
    }

    #[test]
    fn more_gain_is_dirtier_not_louder() {
        let input = chord(48_000);
        for m in ["clean", "crunch", "lead", "metal"] {
            let levels: Vec<f32> = [1.0, 5.0, 9.0].iter().map(|g| rms(&run(&mut amp(m, "auto", Knobs { gain: *g, ..NOON }), &input))).collect();
            let spread = 20.0 * (levels.iter().cloned().fold(0f32, f32::max) / levels.iter().cloned().fold(f32::MAX, f32::min)).log10();
            assert!(spread < 2.0, "{m}: 增益 1 / 5 / 9 的响度差 {spread:.1} dB");
            let (low, high) = (dirt(&mut amp(m, "auto", Knobs { gain: 1.0, ..NOON }), 330.0), dirt(&mut amp(m, "auto", Knobs { gain: 9.0, ..NOON }), 330.0));
            assert!(high > low, "{m}: 增益 1 的失真 {low:.3}，增益 9 的 {high:.3}");
        }
    }

    /// 清音机型在正中以下是真的干净：校准过的吉他拨弦的峰在 -4 dBFS 上下（比参考电平高 8 dB），这么响的音过去也不到 3% 的失真；
    /// 拧到头才破。（头一版在增益 4 就听得出失真：输入没留余量，直录的吉他又没校准，比别的乐器响 10 dB。）
    #[test]
    fn the_clean_model_is_clean_below_noon() {
        let hot = |gain: f64| {
            let n = 48_000;
            let mut b = AudioBuffer::<f32>::new(2, n);
            for c in 0..2 {
                b.channel_mut(c).iter_mut().enumerate().for_each(|(i, x)| *x = 0.63 * (std::f64::consts::TAU * 220.0 * i as f64 / 48_000.0).sin() as f32);
            }
            let out = run(&mut amp("clean", "none", Knobs { gain, ..NOON }), &b);
            let x = &out.channel(0)[24_000..];
            let w = std::f64::consts::TAU * 220.0 / 48_000.0;
            let (re, im) =
                x.iter().enumerate().fold((0.0, 0.0), |(r, i), (k, v)| (r + f64::from(*v) * (w * k as f64).cos(), i + f64::from(*v) * (w * k as f64).sin()));
            let fund = 2.0 * (re * re + im * im) / (x.len() as f64).powi(2);
            let total = x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64;
            (1.0 - fund / total.max(1e-12)).max(0.0).sqrt()
        };
        assert!(hot(3.0) < 0.03 && hot(5.0) < 0.03, "增益 3：{:.3}，增益 5：{:.3}", hot(3.0), hot(5.0));
        assert!(hot(10.0) > 0.08, "拧到头要破：{:.3}", hot(10.0));
    }

    /// 高把位的音过高增益的机型：出来的只有它的泛音，没有折回来落在别处的东西（混叠）。
    /// 没有过采样时，988 Hz 的正弦过 lead / metal，不在泛音上的能量比整个信号只低 49 / 36 dB（听着是一层颗粒）。
    #[test]
    fn high_notes_through_a_high_gain_model_stay_harmonic() {
        let stray = |m: &str, hz: f64| {
            let n = 48_000;
            let mut b = AudioBuffer::<f32>::new(2, n);
            for c in 0..2 {
                b.channel_mut(c).iter_mut().enumerate().for_each(|(i, x)| *x = REFERENCE_AMP * (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin() as f32);
            }
            let out = run(&mut amp(m, "auto", Knobs { gain: 6.0, ..NOON }), &b);
            let x = &out.channel(0)[24_000..];
            // 减掉每一个泛音（投影到那个频率的正弦、余弦上），剩下的就是不在泛音上的
            let mut rest: Vec<f64> = x.iter().map(|v| f64::from(*v)).collect();
            let total = rest.iter().map(|v| v * v).sum::<f64>();
            let mut k = 1.0;
            while k * hz < 24_000.0 {
                let w = std::f64::consts::TAU * k * hz / 48_000.0;
                let (re, im) = rest.iter().enumerate().fold((0.0, 0.0), |(r, i), (j, v)| (r + v * (w * j as f64).cos(), i + v * (w * j as f64).sin()));
                let (a, b) = (2.0 * re / rest.len() as f64, 2.0 * im / rest.len() as f64);
                rest.iter_mut().enumerate().for_each(|(j, v)| *v -= a * (w * j as f64).cos() + b * (w * j as f64).sin());
                k += 1.0;
            }
            10.0 * (rest.iter().map(|v| v * v).sum::<f64>() / total.max(1e-20)).log10()
        };
        for m in ["lead", "metal"] {
            for hz in [988.0, 1319.0, 1976.0] {
                let d = stray(m, hz);
                assert!(d < -60.0, "{m} at {hz} Hz: {d:.0} dB of the output is not on a harmonic");
            }
        }
    }

    #[test]
    fn the_models_are_in_order_of_dirt() {
        // 低音弦、中音、高音三个音上的平均（不过箱体：箱体把削出来的高次谐波滤掉了，量不出差别）
        let d: Vec<f64> = ["clean", "crunch", "lead", "metal"]
            .iter()
            .map(|m| [110.0, 330.0, 660.0].iter().map(|hz| dirt(&mut amp(m, "none", NOON), *hz)).sum::<f64>() / 3.0)
            .collect();
        assert!(d[0] < 0.08, "清音在正中几乎不失真：{:.3}", d[0]);
        assert!(d[0] < d[1] && d[1] < d[2] && d[2] < d[3], "{d:?}");
    }

    #[test]
    fn the_clean_model_has_the_measured_curve() {
        // 量出来的：1.1 kHz 比 250 Hz 低 8 dB 上下，3.6 kHz 比 1.1 kHz 高 10 dB 以上，8 kHz 基本没有
        let level = |hz: f64| {
            let n = 24_000;
            let mut b = AudioBuffer::<f32>::new(2, n);
            for c in 0..2 {
                b.channel_mut(c).iter_mut().enumerate().for_each(|(i, x)| *x = 0.02 * (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin() as f32);
            }
            20.0 * f64::from(rms(&run(&mut amp("clean", "combo", Knobs { gain: 0.0, ..NOON }), &b))).log10()
        };
        let (a, b, c, d) = (level(250.0), level(1100.0), level(3600.0), level(8000.0));
        assert!((a - b - 8.0).abs() < 2.5, "250 Hz {a:.1}, 1.1 kHz {b:.1}");
        assert!(c - b > 9.0, "1.1 kHz {b:.1}, 3.6 kHz {c:.1}");
        assert!(c - d > 12.0, "3.6 kHz {c:.1}, 8 kHz {d:.1}");
    }

    #[test]
    fn knobs_move_their_bands() {
        let level = |k: Knobs, hz: f64| {
            let n = 24_000;
            let mut b = AudioBuffer::<f32>::new(2, n);
            for c in 0..2 {
                b.channel_mut(c).iter_mut().enumerate().for_each(|(i, x)| *x = 0.02 * (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin() as f32);
            }
            let mut a = amp("clean", "none", Knobs { gain: 0.0, ..k });
            a.prepare(&ProcessSpec { sample_rate: 48_000.0, max_block_size: 512, num_channels: 2 });
            a.table = vec![1.0; 11];
            let mut out = b.clone();
            out.windowed(0..n, |x| a.process(x));
            20.0 * f64::from(rms(&out)).log10()
        };
        assert!(level(Knobs { bass: 8.0, ..NOON }, 100.0) - level(NOON, 100.0) > 4.0);
        assert!(level(NOON, 1050.0) - level(Knobs { mid: 2.0, ..NOON }, 1050.0) > 4.0);
        assert!(level(Knobs { treble: 8.0, ..NOON }, 5000.0) - level(NOON, 5000.0) > 4.0);
        assert!(level(Knobs { presence: 8.0, ..NOON }, 3600.0) - level(NOON, 3600.0) > 4.0);
    }
}
