//! 吉他音箱（`amp`）：前级 → 音色旋钮 → 后级 → 箱体，照一台真音箱的顺序，旋钮也是音箱上的那几个（0 – 10，5 是正中）。
//!
//! 直录的电吉他（`yinse:pluck/…-di`、别的乐器的干声也行）接在它前面。和 `distortion` 的区别：那个是一块失真踏板的做法
//!（两级削波、一个音色低通）；这个是整台音箱，清音也归它管，失真从前级的增益来。
//!
//! 五种机型（`model`；`bass` 是贝斯音箱，见下面的表）是前级的级数、每一级之前留多少低频、音色电路的底子：
//! - `clean`：一级，几乎不削；音色电路是量出来的——同一批演奏的直录版和过了清音音箱的版本（FreePats 的 FSBS direct / clean）
//!   按三分之一倍频程对着量：1.1 kHz 凹 8 dB，2.2–4.5 kHz 抬 2–5 dB；起音处和两三秒以后一样（线性的）。
//! - `crunch` / `lead` / `metal`：二、三、四级，越往后进削波之前切掉的低频越多（不然糊），中频推得越多。这三种没有对照的录音可量，
//!   是照这类音箱通常的做法定的（`distortion` 用的也是同一套），等有了直录 / 过箱成对的录音再校。
//!
//! 箱体（`cabinet`）：`combo` 是量出来的那一只（80 Hz 以下没有，110–140 Hz 鼓 6 dB，5.5 kHz 以上四阶滚降）；
//! `stack` 是封闭的大箱体（鼓包低一点、紧一点，500 Hz 让一点，6 kHz 滚降）；`bass` 给贝斯；`none` 不过箱体（后面接别的）。
//!
//! 响度补偿和 `distortion` 一样是静态的：`prepare` 时用一个和弦把整条链按增益 0 – 10 各跑一遍，记下响度的变化，
//! 演奏时查表——拧大增益是更脏，不是更响。没有过采样（零延迟）：削波前低通到 10 kHz，混叠落在箱体的滚降下面。

use manguebyte::dsp::{DcBlocker, ShaperCurve, Waveshaper};
use manguebyte::prelude::{AudioBuffer, Filter, FilterShape, ProcessSpec, Processor};

/// 参考信号的峰值（约 -12 dBFS，乐器轨的常见电平）。
const REFERENCE_AMP: f32 = 0.25;

/// 后级离削波留多少余量（dB）：校准过的吉他（参考乐句 -20 LUFS）拨弦的峰在 -4 dBFS 上下，原样送进削波曲线的话，
/// 清音机型在增益 0 就已经改掉了 16% 的波形（听得出毛）；压低 10 dB 再进，只有最重的那几下碰到。
const POWER_DB: f64 = -10.0;

/// 一种机型。
#[derive(Clone, Copy)]
struct Model {
    /// 前级各级的削波曲线。
    stages: &'static [ShaperCurve],
    /// 增益旋钮 0 和 10 时前级一共推多少 dB（各级平分）。负的是留余量：清音机型在 5 以下拨弦的峰也不碰削波。
    drive: (f64, f64),
    /// 第一级的直流偏置（不对称，偶次谐波：电子管的味道）。
    bias: f32,
    /// 进前级之前：高通、低架（负的，把低频让出去）、中频的峰。
    low_cut: f64,
    low_shelf: f64,
    mid_push: (f64, f64),
    /// 音色电路的底子：中频（频率、旋钮在 5 时的增益 dB）。
    mid: (f64, f64),
    /// 后级的"亮"（presence 旋钮在 5 时）：频率、增益。
    presence: (f64, f64),
    /// 这种机型自己的音色（前级之后固定的几段：频率、增益 dB、Q），旋钮动不了它。
    voice: &'static [(f64, f64, f64)],
    /// 没写箱体时用哪只。
    cabinet: &'static str,
}

/// 主音机型的音色：照九段别人弹的主音吉他（维基共享资源上的独奏、点弦、音色演示，过载到高增益都有）的平均频谱对的。
/// 头一版和它们比，280–570 Hz 少 5–7 dB（薄），1.1–1.4 kHz 多 6–7 dB（鼻音），5.7 kHz 以上多 3 dB（毛）。
const LEAD_VOICE: &[(f64, f64, f64)] = &[(200.0, -3.0, 1.0), (500.0, 7.0, 0.8), (1300.0, -5.0, 1.0), (2700.0, 2.0, 0.8), (7500.0, -5.0, 0.7)];

/// 金属机型的音色：照同一批演奏对的——FreePats 的 FSBS 直录版过我们的音箱，和它过了真的失真音箱的版本（dist2）一个音一个音比。
/// 头一版 90–140 Hz 少 5–8 dB（不厚，闷音没有"咚"），1.4–1.8 kHz 多 5–7 dB。
const METAL_VOICE: &[(f64, f64, f64)] = &[(95.0, 5.0, 1.0), (195.0, -4.0, 1.0), (1550.0, -6.0, 1.1)];

fn model(name: &str) -> Model {
    use ShaperCurve::{SoftClip, Tanh};
    match name.trim().to_ascii_lowercase().as_str() {
        "crunch" => Model {
            stages: &[SoftClip, Tanh],
            drive: (-6.0, 30.0),
            bias: 0.1,
            low_cut: 90.0,
            low_shelf: -6.0,
            mid_push: (800.0, 4.0),
            mid: (650.0, -3.0),
            presence: (2800.0, 4.0),
            voice: &[],
            cabinet: "stack",
        },
        "lead" => Model {
            stages: &[SoftClip, Tanh, Tanh],
            drive: (12.0, 46.0),
            bias: 0.08,
            low_cut: 110.0,
            low_shelf: -8.0,
            mid_push: (1000.0, 6.0),
            mid: (700.0, 1.0),
            presence: (3000.0, 3.0),
            voice: LEAD_VOICE,
            cabinet: "stack",
        },
        "metal" => Model {
            stages: &[Tanh, Tanh, Tanh, Tanh],
            drive: (22.0, 58.0),
            bias: 0.04,
            low_cut: 140.0,
            low_shelf: -9.0,
            mid_push: (1300.0, 5.0),
            mid: (600.0, -6.0),
            presence: (3400.0, 4.0),
            voice: METAL_VOICE,
            cabinet: "stack",
        },
        // 贝斯音箱：低频一直留到 30 Hz（四弦贝斯最低的 E 是 41 Hz——用吉他的清音机型的话 60 Hz 以下被切掉，最低那个八度少 8 dB，不厚），
        // 中频只让一点，拧大增益是一点毛边。
        "bass" => Model {
            stages: &[SoftClip],
            drive: (-14.0, 14.0),
            bias: 0.03,
            low_cut: 28.0,
            low_shelf: 0.0,
            mid_push: (800.0, 0.0),
            mid: (400.0, -2.0),
            presence: (2500.0, 2.0),
            voice: &[],
            cabinet: "bass",
        },
        // clean
        _ => Model {
            stages: &[SoftClip],
            drive: (-16.0, 8.0),
            bias: 0.02,
            low_cut: 60.0,
            low_shelf: 0.0,
            mid_push: (1000.0, 0.0),
            mid: (1050.0, -8.0),
            presence: (3600.0, 4.5),
            voice: &[],
            cabinet: "combo",
        },
    }
}

fn cabinet(name: &str) -> Vec<Filter<f32>> {
    match name.trim().to_ascii_lowercase().as_str() {
        "combo" => vec![
            Filter::new(FilterShape::Highpass, 80.0, 0.9),
            Filter::new(FilterShape::Peak { gain_db: 6.0 }, 125.0, 1.3),
            Filter::new(FilterShape::Lowpass, 5500.0, 0.8),
            Filter::new(FilterShape::Lowpass, 5500.0, 0.8),
        ],
        "stack" => vec![
            Filter::new(FilterShape::Highpass, 70.0, 0.8),
            Filter::new(FilterShape::Peak { gain_db: 4.0 }, 105.0, 1.4),
            Filter::new(FilterShape::Peak { gain_db: -3.5 }, 480.0, 0.8),
            Filter::new(FilterShape::Lowpass, 6000.0, 0.8),
            Filter::new(FilterShape::Lowpass, 6000.0, 0.8),
        ],
        "bass" => vec![
            Filter::new(FilterShape::Highpass, 30.0, 0.7),
            Filter::new(FilterShape::Peak { gain_db: 3.0 }, 80.0, 1.0),
            Filter::new(FilterShape::Lowpass, 3500.0, 0.7),
            Filter::new(FilterShape::Lowpass, 3500.0, 0.7),
        ],
        _ => Vec::new(),
    }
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

/// 整条链（不含响度补偿、输出）。
struct Chain {
    model: Model,
    pre: Vec<Filter<f32>>,
    shapers: Vec<Waveshaper<f32>>,
    dc: Vec<DcBlocker<f32>>,
    /// 每两级之间（级间的耦合电容）：90 Hz 以下不往下一级送，收一点高频。切得再高的话低音弦上的音进不了后面几级，削不动
    inter: Vec<[Filter<f32>; 2]>,
    /// 音色旋钮：低、中、高
    tone: [Filter<f32>; 3],
    /// 机型自己的音色（见 [`Model::voice`]）
    voice: Vec<Filter<f32>>,
    power: Waveshaper<f32>,
    presence: Filter<f32>,
    cab: Vec<Filter<f32>>,
}

impl Chain {
    fn new(m: Model, k: Knobs, cab: &str) -> Self {
        let n = m.stages.len();
        let drive = Self::drive_db(&m, k.gain) / n as f64;
        let cab = if cab.trim().eq_ignore_ascii_case("auto") { m.cabinet } else { cab };
        Self {
            model: m,
            pre: vec![
                Filter::new(FilterShape::Highpass, m.low_cut, 0.7),
                Filter::new(FilterShape::LowShelf { gain_db: m.low_shelf }, 450.0, 0.7),
                Filter::new(FilterShape::Peak { gain_db: m.mid_push.1 }, m.mid_push.0, 0.8),
                Filter::new(FilterShape::Lowpass, 10_000.0, 0.7),
            ],
            shapers: m.stages.iter().map(|c| Waveshaper::new(*c).with_drive_db(drive)).collect(),
            dc: (0..n).map(|_| DcBlocker::new()).collect(),
            inter: (1..n).map(|_| [Filter::new(FilterShape::Highpass, 90.0, 0.7), Filter::new(FilterShape::Lowpass, 7500.0, 0.7)]).collect(),
            tone: [
                // 前级把低频让出去了多少，音色电路在这儿补回来（旋钮在 5 时补齐），再加旋钮
                Filter::new(FilterShape::LowShelf { gain_db: -m.low_shelf * 0.8 + knob(k.bass) }, 300.0, 0.7),
                Filter::new(FilterShape::Peak { gain_db: m.mid.1 + knob(k.mid) }, m.mid.0, 0.8),
                Filter::new(FilterShape::HighShelf { gain_db: knob(k.treble) }, 2200.0, 0.7),
            ],
            voice: m.voice.iter().map(|&(hz, gain_db, q)| Filter::new(FilterShape::Peak { gain_db }, hz, q)).collect(),
            // 后级：只把最响的地方压一点
            power: Waveshaper::new(ShaperCurve::SoftClip).with_drive_db(POWER_DB),
            presence: Filter::new(FilterShape::Peak { gain_db: m.presence.1 + knob(k.presence) }, m.presence.0, 0.9),
            cab: cabinet(cab),
        }
    }

    fn drive_db(m: &Model, gain: f64) -> f64 {
        m.drive.0 + (m.drive.1 - m.drive.0) * gain.clamp(0.0, 10.0) / 10.0
    }

    fn set(&mut self, k: Knobs) {
        let m = self.model;
        let drive = Self::drive_db(&m, k.gain) / m.stages.len() as f64;
        self.shapers.iter_mut().for_each(|s| s.set_drive_db(drive));
        self.tone[0].set_shape(FilterShape::LowShelf { gain_db: -m.low_shelf * 0.8 + knob(k.bass) });
        self.tone[1].set_shape(FilterShape::Peak { gain_db: m.mid.1 + knob(k.mid) });
        self.tone[2].set_shape(FilterShape::HighShelf { gain_db: knob(k.treble) });
        self.presence.set_shape(FilterShape::Peak { gain_db: m.presence.1 + knob(k.presence) });
    }

    fn filters(&mut self) -> impl Iterator<Item = &mut Filter<f32>> {
        self.pre
            .iter_mut()
            .chain(self.inter.iter_mut().flatten())
            .chain(self.tone.iter_mut())
            .chain(self.voice.iter_mut())
            .chain(std::iter::once(&mut self.presence))
            .chain(self.cab.iter_mut())
    }

    fn prepare(&mut self, spec: &ProcessSpec) {
        self.filters().for_each(|f| f.prepare(spec));
        self.dc.iter_mut().for_each(|d| d.prepare(spec));
    }

    fn reset(&mut self) {
        self.filters().for_each(|f| f.reset());
        self.dc.iter_mut().for_each(|d| d.reset());
    }

    fn process(&mut self, buf: &mut AudioBuffer<f32>) {
        self.pre.iter_mut().for_each(|f| f.process(buf));
        let bias = self.model.bias;
        for i in 0..self.shapers.len() {
            if i == 0 && bias != 0.0 {
                buf.iter_channels_mut().for_each(|ch| ch.iter_mut().for_each(|x| *x += bias));
            }
            if i > 0 {
                self.inter[i - 1].iter_mut().for_each(|f| f.process(buf));
            }
            self.shapers[i].process(buf);
            self.dc[i].process(buf);
        }
        self.tone.iter_mut().for_each(|f| f.process(buf));
        self.voice.iter_mut().for_each(|f| f.process(buf));
        self.power.process(buf);
        self.presence.process(buf);
        self.cab.iter_mut().for_each(|f| f.process(buf));
    }
}

pub struct Amp {
    model_name: String,
    cabinet: String,
    knobs: Knobs,
    output: f32,
    chain: Chain,
    /// 增益 0, 1, …, 10 时的补偿（见模块说明）。
    table: Vec<f32>,
    spec: Option<ProcessSpec>,
}

impl Amp {
    pub fn new(model_name: &str, cabinet_name: &str, knobs: Knobs, output_db: f64) -> Self {
        Self {
            model_name: model_name.to_string(),
            cabinet: cabinet_name.to_string(),
            knobs,
            output: db(output_db),
            chain: Chain::new(model(model_name), knobs, cabinet_name),
            table: Vec::new(),
            spec: None,
        }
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
        let mut c = Chain::new(model(&self.model_name), Knobs { gain, ..self.knobs }, &self.cabinet);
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
        self.chain = Chain::new(model(&self.model_name), self.knobs, &self.cabinet);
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
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn more_gain_is_dirtier_not_louder() {
        let input = chord(48_000);
        for m in ["clean", "crunch", "lead", "metal"] {
            let levels: Vec<f32> = [1.0, 5.0, 9.0].iter().map(|g| rms(&run(&mut Amp::new(m, "auto", Knobs { gain: *g, ..NOON }, 0.0), &input))).collect();
            let spread = 20.0 * (levels.iter().cloned().fold(0f32, f32::max) / levels.iter().cloned().fold(f32::MAX, f32::min)).log10();
            assert!(spread < 1.5, "{m}: 增益 1 / 5 / 9 的响度差 {spread:.1} dB");
            let (low, high) = (
                dirt(&mut Amp::new(m, "auto", Knobs { gain: 1.0, ..NOON }, 0.0), 330.0),
                dirt(&mut Amp::new(m, "auto", Knobs { gain: 9.0, ..NOON }, 0.0), 330.0),
            );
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
            let out = run(&mut Amp::new("clean", "none", Knobs { gain, ..NOON }, 0.0), &b);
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

    #[test]
    fn the_models_are_in_order_of_dirt() {
        // 低音弦、中音、高音三个音上的平均（不过箱体：箱体把削出来的高次谐波滤掉了，量不出差别）
        let d: Vec<f64> = ["clean", "crunch", "lead", "metal"]
            .iter()
            .map(|m| [110.0, 330.0, 660.0].iter().map(|hz| dirt(&mut Amp::new(m, "none", NOON, 0.0), *hz)).sum::<f64>() / 3.0)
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
            20.0 * f64::from(rms(&run(&mut Amp::new("clean", "combo", Knobs { gain: 0.0, ..NOON }, 0.0), &b))).log10()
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
            let mut a = Amp::new("clean", "none", Knobs { gain: 0.0, ..k }, 0.0);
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
