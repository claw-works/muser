//! 吉他的踏板：哇音、单独的箱体（音色库里的一只，或一个脉冲响应文件）。（噪声门用的是 manguebyte 的 `NoiseGate`。）

use manguebyte::prelude::*;

/// 哇音：一个很尖的带通（状态变量滤波器），中心频率在踏板的两头之间按指数走。两头在哪儿、峰多高是踏板的数据（[`WahModel`]）。
pub struct Wah {
    model: WahModel,
    mode: Mode,
    position: f64,
    rate_hz: f64,
    sensitivity: f64,
    q: f64,
    mix: f64,
    sr: f64,
    /// 每个声道的滤波器状态
    state: Vec<[f64; 2]>,
    /// 包络（auto）、相位（lfo）、现在走到的位置（平滑过的）
    env: f64,
    phase: f64,
    at: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Pedal,
    Auto,
    Lfo,
}

/// 一块哇音踏板的数据（音色库里 `effects/pedal/<作者>/<名>/<名>.yinse.json`）：从多少赫兹扫到多少赫兹，峰比原来的声音高多少。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WahModel {
    pub format: String,
    pub version: u32,
    pub name: String,
    pub low_hz: f64,
    pub high_hz: f64,
    pub peak_db: f64,
}

pub const WAH_FORMAT: &str = "muser-yinse-wah";

impl WahModel {
    /// 没写踏板、或库里没有那一块时用的：400 Hz – 2.2 kHz，峰 +12 dB。
    pub fn plain() -> Self {
        Self { format: WAH_FORMAT.into(), version: 1, name: "plain".into(), low_hz: 400.0, high_hz: 2200.0, peak_db: 12.0 }
    }

    pub fn check(&self) -> Result<(), String> {
        if !(50.0..=5000.0).contains(&self.low_hz)
            || !(200.0..=12_000.0).contains(&self.high_hz)
            || self.high_hz <= self.low_hz
            || !(0.0..=30.0).contains(&self.peak_db)
        {
            return Err(format!("wah '{}': low_hz 50 - 5000, high_hz above it up to 12000, peak_db 0 - 30", self.name));
        }
        Ok(())
    }

    pub fn load(spec: &str) -> Result<Self, String> {
        if spec.trim().is_empty() {
            return Ok(Self::plain());
        }
        match crate::fx_library::load::<Self>(spec, WAH_FORMAT)? {
            Some(m) => m.check().map(|()| m),
            None => {
                crate::trace(|| format!("wah: '{spec}' is not in the yinse libraries, using the built-in sweep"));
                Ok(Self::plain())
            }
        }
    }
}

impl Wah {
    /// `model`：`yinse:pedal/…`（空着是 [`WahModel::plain`]）。
    pub fn new(model: &str, mode: &str, position: f64, rate_hz: f64, sensitivity: f64, q: f64, mix: f64) -> Result<Self, String> {
        Ok(Self::with(WahModel::load(model)?, mode, position, rate_hz, sensitivity, q, mix))
    }

    pub fn with(model: WahModel, mode: &str, position: f64, rate_hz: f64, sensitivity: f64, q: f64, mix: f64) -> Self {
        let mode = match mode.trim().to_ascii_lowercase().as_str() {
            "auto" => Mode::Auto,
            "lfo" => Mode::Lfo,
            _ => Mode::Pedal,
        };
        Self { model, mode, position, rate_hz, sensitivity, q, mix, sr: 48_000.0, state: Vec::new(), env: 0.0, phase: 0.0, at: position }
    }

    pub fn set(&mut self, name: &str, v: f64) {
        match name {
            "position" => self.position = v,
            "rate_hz" => self.rate_hz = v,
            "sensitivity" => self.sensitivity = v,
            "q" => self.q = v,
            "mix" => self.mix = v,
            _ => {}
        }
    }
}

impl Processor<f32> for Wah {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        self.state = vec![[0.0; 2]; spec.num_channels.max(1)];
        self.reset();
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let (channels, frames) = (buffer.num_channels().min(self.state.len()), buffer.num_frames());
        // 包络：10 ms 起、150 ms 落（弹一下往上一扫、再随着音落回来）
        let (up, down) = ((-1.0 / (0.01 * self.sr)).exp(), (-1.0 / (0.15 * self.sr)).exp());
        // 踏板位置 20 ms 平滑：自动化一格一格地改也不出台阶声
        let glide = (-1.0 / (0.02 * self.sr)).exp();
        let k = 1.0 / self.q.max(0.5);
        let (low, span, peak) = (self.model.low_hz, self.model.high_hz / self.model.low_hz, 10f64.powf(self.model.peak_db / 20.0));
        for i in 0..frames {
            let target = match self.mode {
                Mode::Pedal => self.position,
                Mode::Auto => {
                    let level = (0..channels).map(|c| f64::from(buffer.channel(c)[i]).abs()).fold(0.0, f64::max);
                    let c = if level > self.env { up } else { down };
                    self.env = level + c * (self.env - level);
                    // 灵敏度 1：-30 dBFS 就推到头；0：要 0 dBFS
                    let full = 10f64.powf(-1.5 * self.sensitivity);
                    self.position + (1.0 - self.position) * (self.env / full).min(1.0).sqrt()
                }
                Mode::Lfo => {
                    self.phase = (self.phase + self.rate_hz / self.sr).fract();
                    self.position + (1.0 - self.position) * (0.5 - 0.5 * (std::f64::consts::TAU * self.phase).cos())
                }
            };
            self.at = target + glide * (self.at - target);
            let hz = low * span.powf(self.at.clamp(0.0, 1.0));
            let g = (std::f64::consts::PI * hz / self.sr).tan();
            let a1 = 1.0 / (1.0 + g * (g + k));
            for c in 0..channels {
                let x = f64::from(buffer.channel(c)[i]);
                let [s1, s2] = &mut self.state[c];
                // 状态变量滤波器（梯形积分）：带通在中心频率上增益是 1 / k = Q
                let v1 = a1 * (*s1 + g * (x - *s2));
                let v2 = *s2 + g * v1;
                *s1 = 2.0 * v1 - *s1;
                *s2 = 2.0 * v2 - *s2;
                // 峰有多高是踏板的数据，不跟着 Q 再涨
                let wet = v1 * k * peak;
                buffer.channel_mut(c)[i] = (x * (1.0 - self.mix) + wet * self.mix) as f32;
            }
        }
    }

    fn reset(&mut self) {
        self.state.fill([0.0; 2]);
        self.env = 0.0;
        self.phase = 0.0;
        self.at = self.position;
    }
}

/// 脉冲响应文件在哪儿：绝对路径、`~/…`、相对当前目录；找不到再到 `$MUSER_IR_PATH` 的各个目录下找。
pub fn resolve_ir(path: &str) -> std::path::PathBuf {
    let p = path.trim();
    let direct = match p.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map_or_else(|| std::path::PathBuf::from(p), |h| std::path::PathBuf::from(h).join(rest)),
        None => std::path::PathBuf::from(p),
    };
    if direct.exists() {
        return direct;
    }
    std::env::var_os("MUSER_IR_PATH")
        .map(|v| std::env::split_paths(&v).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|root| root.join(p))
        .find(|f| f.exists())
        .unwrap_or(direct)
}

/// 箱体的脉冲响应：读 wav（多声道的取平均）、换到渲染的采样率、去掉开头的空白、至多留 0.5 秒、
/// 缩放到不改变响度（响应的能量为 1：白噪声过它前后一样响），再卷上去。
pub struct Cabinet {
    /// 脉冲响应文件：卷积
    engine: Option<ConvolutionEngine<f32>>,
    /// 音色库里的一只箱体：一串滤波器
    filters: Vec<Filter<f32>>,
    gain: f64,
    mix: f64,
    dry: Vec<Vec<f32>>,
}

impl Cabinet {
    pub fn new(ir: &str, gain_db: f64, mix: f64, spec: &ProcessSpec) -> Result<Self, String> {
        let channels = spec.num_channels.max(1);
        if crate::fx_library::is_spec(ir) {
            let filters = crate::amp::CabinetModel::load(ir)?.map(|c| c.build()).unwrap_or_default();
            return Ok(Self { engine: None, filters, gain: 10f64.powf(gain_db / 20.0), mix, dry: vec![Vec::new(); channels] });
        }
        let path = resolve_ir(ir);
        let (x, sr) = crate::voice_record::read(&path)
            .map_err(|e| format!("cabinet: {e} (\"ir\" is a cabinet of the yinse library, \"yinse:cabinet/<owner>/<name>\", or a wav file: an absolute path, ~/..., relative to the working directory, or under $MUSER_IR_PATH)"))?;
        // 换采样率：线性插值（箱体的响应 6 kHz 以上本来就没什么了，够用）
        let ratio = f64::from(sr) / spec.sample_rate;
        let n = (x.len() as f64 / ratio) as usize;
        let mut h: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 * ratio;
                let (a, f) = (t as usize, t.fract() as f32);
                x[a] * (1.0 - f) + x.get(a + 1).copied().unwrap_or(0.0) * f
            })
            .collect();
        // 开头的空白（比峰值低 60 dB 以下）去掉，不然整条轨晚那么多
        let peak = h.iter().fold(0f32, |m, v| m.max(v.abs()));
        if peak <= 0.0 {
            return Err(format!("cabinet: '{}' is silent", path.display()));
        }
        let first = h.iter().position(|v| v.abs() > peak * 0.001).unwrap_or(0);
        h.drain(..first);
        h.truncate((0.5 * spec.sample_rate) as usize);
        // 结尾 5 ms 淡出（截断的地方不留台阶）
        let fade = ((0.005 * spec.sample_rate) as usize).min(h.len());
        let len = h.len();
        for (i, v) in h[len - fade..].iter_mut().enumerate() {
            *v *= 1.0 - i as f32 / fade as f32;
        }
        let energy = h.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>().sqrt();
        for v in &mut h {
            *v = (f64::from(*v) / energy) as f32;
        }
        let engine = ConvolutionEngine::new(&[h], channels, ConvolutionRouting::Parallel, ConvolutionSettings::new().with_partition_size(256))
            .map_err(|e| format!("cabinet: '{}': {e}", path.display()))?;
        Ok(Self { engine: Some(engine), filters: Vec::new(), gain: 10f64.powf(gain_db / 20.0), mix, dry: vec![Vec::new(); channels] })
    }

    pub fn set(&mut self, name: &str, v: f64) {
        match name {
            "gain_db" => self.gain = 10f64.powf(v / 20.0),
            "mix" => self.mix = v,
            _ => {}
        }
    }
}

impl Processor<f32> for Cabinet {
    fn prepare(&mut self, spec: &ProcessSpec) {
        if let Some(e) = &mut self.engine {
            e.prepare(spec);
        }
        self.filters.iter_mut().for_each(|f| f.prepare(spec));
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let channels = buffer.num_channels().min(self.dry.len());
        for c in 0..channels {
            self.dry[c].clear();
            self.dry[c].extend_from_slice(buffer.channel(c));
        }
        if let Some(e) = &mut self.engine {
            e.process(buffer);
        }
        self.filters.iter_mut().for_each(|f| f.process(buffer));
        let (wet, dry) = ((self.gain * self.mix) as f32, (1.0 - self.mix) as f32);
        for c in 0..channels {
            for (o, d) in buffer.channel_mut(c).iter_mut().zip(&self.dry[c]) {
                *o = *o * wet + *d * dry;
            }
        }
    }

    fn reset(&mut self) {
        if let Some(e) = &mut self.engine {
            e.reset();
        }
        self.filters.iter_mut().for_each(|f| f.reset());
    }
}

/// 能在演奏中改旋钮的单块（自动化、混音页的滑块都走 [`set`](Pedal::set)）。
pub trait Pedal: Processor<f32> {
    fn set(&mut self, name: &str, v: f64);
}

/// 延迟（回声）：两条延迟线，回路里一个低通（每重复一遍暗一点：磁带 / 模拟延迟），可以左右乒乓。
pub struct Echo {
    pub time: f64,
    pub feedback: f64,
    pub mix: f64,
    pub tone_hz: f64,
    pub ping_pong: f64,
    /// 所在的速度：演奏中改 `time_beats` 时照它换成秒
    pub bpm: f64,
    sr: f64,
    lines: [Vec<f32>; 2],
    at: usize,
    low: [f64; 2],
}

impl Echo {
    pub fn new(time: f64, feedback: f64, mix: f64, tone_hz: f64, ping_pong: f64) -> Self {
        Self { time, feedback, mix, tone_hz, ping_pong, bpm: 120.0, sr: 48_000.0, lines: [Vec::new(), Vec::new()], at: 0, low: [0.0; 2] }
    }
}

impl Processor<f32> for Echo {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        // 至多 10 秒（`time_seconds` 的上限），留一点余量
        let n = (10.5 * self.sr) as usize;
        self.lines = [vec![0.0; n], vec![0.0; n]];
        self.reset();
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let n = self.lines[0].len();
        if n == 0 {
            return;
        }
        let stereo = buffer.num_channels() > 1;
        let d = (self.time * self.sr).clamp(1.0, (n - 2) as f64);
        let (whole, frac) = (d as usize, (d - d.floor()) as f32);
        let (fb, mix, p) = (self.feedback as f32, self.mix as f32, self.ping_pong.clamp(0.0, 1.0) as f32);
        let a = if self.tone_hz >= 19_000.0 { 1.0 } else { 1.0 - (-std::f64::consts::TAU * self.tone_hz / self.sr).exp() };
        for i in 0..buffer.num_frames() {
            let l = buffer.channel(0)[i];
            let r = if stereo { buffer.channel(1)[i] } else { l };
            let read = |line: &[f32]| {
                let k = (self.at + n - whole) % n;
                line[k] * (1.0 - frac) + line[(k + n - 1) % n] * frac
            };
            let (dl, dr) = (read(&self.lines[0]), read(&self.lines[1]));
            // 乒乓：声音都进左边那条线，左边的回声喂给右边、右边的喂回左边——一左一右地跳
            let m = 0.5 * (l + r);
            let wl = (1.0 - p) * l + p * m + fb * ((1.0 - p) * dl + p * dr);
            let wr = (1.0 - p) * r + fb * ((1.0 - p) * dr + p * dl);
            self.low[0] += a * (f64::from(wl) - self.low[0]);
            self.low[1] += a * (f64::from(wr) - self.low[1]);
            self.lines[0][self.at] = self.low[0] as f32;
            self.lines[1][self.at] = self.low[1] as f32;
            self.at = (self.at + 1) % n;
            buffer.channel_mut(0)[i] = l * (1.0 - mix) + dl * mix;
            if stereo {
                buffer.channel_mut(1)[i] = r * (1.0 - mix) + dr * mix;
            }
        }
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(|l| l.fill(0.0));
        self.low = [0.0; 2];
        self.at = 0;
    }
}

impl Pedal for Echo {
    fn set(&mut self, name: &str, v: f64) {
        match name {
            "time_seconds" => self.time = v,
            "time_beats" if v > 0.0 => self.time = v * 60.0 / self.bpm.max(1.0),
            "feedback" => self.feedback = v,
            "mix" => self.mix = v,
            "tone_hz" => self.tone_hz = v,
            "ping_pong" => self.ping_pong = v,
            _ => {}
        }
    }
}

/// 弹簧混响：三根弹簧，每根是一个回路——一串"拉开了的"全通滤波器（频散：不同频率走得不一样快，一下脆响被拉成一声"啾"，
/// 就是弹簧的滴水声）加一段延迟，绕一圈衰减一点。做法照 Välimäki / Parker 的弹簧混响模型的低频那一半（拉开的全通串在反馈回路里）。
/// 几根弹簧、各多长、全通的系数是一只弹簧箱的数据（[`SpringModel`]，在音色库里）。
pub struct Spring {
    model: SpringModel,
    pub mix: f64,
    decay: f64,
    tone_hz: f64,
    drip: f64,
    sr: f64,
    /// [声道][弹簧]
    tanks: Vec<Vec<Tank>>,
    /// 每个声道：进弹簧前的高通状态、出来以后两级低通的状态
    edge: Vec<[f64; 3]>,
}

struct Tank {
    line: Vec<f32>,
    at: usize,
    /// 全通串：每一级记着 K 个采样之前的输入和输出
    stages: Vec<(Vec<f32>, Vec<f32>)>,
    k_at: usize,
    feedback: f32,
    low: f32,
}

/// 一只弹簧箱的数据（音色库里 `effects/pedal/<作者>/<名>/<名>.yinse.json`）。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SpringModel {
    pub format: String,
    pub version: u32,
    pub name: String,
    /// 每根弹簧绕一圈多少毫秒（一到六根）
    pub springs_ms: Vec<f64>,
    /// 频散的全通滤波器的系数（0.3 – 0.8：越大一下脆响被拉得越开）
    pub allpass: f64,
    /// 换能器带不动的低频：这以下进不了弹簧（Hz）
    pub low_cut_hz: f64,
    /// 绕回来的声音每圈过一次的低通（Hz）：越低尾巴暗得越快
    pub loop_tone_hz: f64,
    /// 右声道的弹簧比左声道长多少（比例；0 是单声道的弹簧箱）
    pub stereo_offset: f64,
}

pub const SPRING_FORMAT: &str = "muser-yinse-spring";

impl SpringModel {
    /// 没写、或库里没有那一只时用的：三根弹簧，37 / 43 / 51 ms。
    pub fn plain() -> Self {
        Self {
            format: SPRING_FORMAT.into(),
            version: 1,
            name: "plain".into(),
            springs_ms: vec![37.0, 43.0, 51.0],
            allpass: 0.6,
            low_cut_hz: 120.0,
            // 48 kHz 下每个采样往新值走 0.55
            loop_tone_hz: 6100.0,
            stereo_offset: 0.07,
        }
    }

    pub fn check(&self) -> Result<(), String> {
        if self.springs_ms.is_empty()
            || self.springs_ms.len() > 6
            || self.springs_ms.iter().any(|ms| !(10.0..=150.0).contains(ms))
            || !(0.3..=0.8).contains(&self.allpass)
            || !(20.0..=500.0).contains(&self.low_cut_hz)
            || !(1000.0..=20_000.0).contains(&self.loop_tone_hz)
            || !(0.0..=0.3).contains(&self.stereo_offset)
        {
            return Err(format!(
                "spring tank '{}': one to six springs_ms of 10 - 150, allpass 0.3 - 0.8, low_cut_hz 20 - 500, loop_tone_hz 1000 - 20000, stereo_offset 0 - 0.3",
                self.name
            ));
        }
        Ok(())
    }

    pub fn load(spec: &str) -> Result<Self, String> {
        if spec.trim().is_empty() {
            return Ok(Self::plain());
        }
        match crate::fx_library::load::<Self>(spec, SPRING_FORMAT)? {
            Some(m) => m.check().map(|()| m),
            None => {
                crate::trace(|| format!("spring_reverb: '{spec}' is not in the yinse libraries, using the plain tank"));
                Ok(Self::plain())
            }
        }
    }
}

impl Spring {
    /// `model`：`yinse:pedal/…`（空着是 [`SpringModel::plain`]）。
    pub fn new(model: &str, mix: f64, decay: f64, tone_hz: f64, drip: f64) -> Result<Self, String> {
        Ok(Self::with(SpringModel::load(model)?, mix, decay, tone_hz, drip))
    }

    pub fn with(model: SpringModel, mix: f64, decay: f64, tone_hz: f64, drip: f64) -> Self {
        Self { model, mix, decay, tone_hz, drip, sr: 48_000.0, tanks: Vec::new(), edge: Vec::new() }
    }

    fn build(&mut self, channels: usize) {
        // 全通拉开几个采样：它的频散集中在 采样率 / (2K) 以下，取成音色上限
        let k = ((self.sr / (2.0 * self.tone_hz)).round() as usize).clamp(1, 32);
        let stages = (20.0 + 100.0 * self.drip.clamp(0.0, 1.0)) as usize;
        // 一级全通在低处让声音晚到 K·(1-a)/(1+a) 个采样
        let smear = stages as f64 * k as f64 * (1.0 - self.model.allpass) / (1.0 + self.model.allpass) / self.sr;
        self.tanks = (0..channels)
            .map(|c| {
                self.model
                    .springs_ms
                    .iter()
                    .map(|&ms| {
                        // 右声道的弹簧长一点：左右的回声不重合，有宽度
                        let len = ms / 1000.0 * (1.0 + self.model.stereo_offset * c as f64);
                        let round = len + smear;
                        Tank {
                            line: vec![0.0; ((len * self.sr) as usize).max(2)],
                            at: 0,
                            stages: (0..stages).map(|_| (vec![0.0; k], vec![0.0; k])).collect(),
                            k_at: 0,
                            feedback: 10f64.powf(-3.0 * round / self.decay.max(0.05)) as f32,
                            low: 0.0,
                        }
                    })
                    .collect()
            })
            .collect();
        self.edge = vec![[0.0; 3]; channels];
    }
}

impl Processor<f32> for Spring {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        self.build(spec.num_channels.max(1));
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let high = 1.0 - (-std::f64::consts::TAU * self.model.low_cut_hz / self.sr).exp();
        let top = 1.0 - (-std::f64::consts::TAU * self.tone_hz / self.sr).exp();
        let dark = (1.0 - (-std::f64::consts::TAU * self.model.loop_tone_hz / self.sr).exp()) as f32;
        let allpass = self.model.allpass as f32;
        let mix = self.mix as f32;
        for c in 0..buffer.num_channels().min(self.tanks.len()) {
            let edge = &mut self.edge[c];
            for v in buffer.channel_mut(c).iter_mut() {
                let dry = *v;
                // 弹簧的换能器带不动低频
                edge[0] += high * (f64::from(dry) - edge[0]);
                let x = dry - edge[0] as f32;
                let mut wet = 0.0;
                for t in &mut self.tanks[c] {
                    let n = t.line.len();
                    let out = t.line[t.at];
                    // 绕回来的声音每圈暗一点
                    t.low += dark * (out - t.low);
                    let mut y = x + t.feedback * t.low;
                    let k = t.stages[0].0.len();
                    for (xs, ys) in &mut t.stages {
                        let o = allpass * y + xs[t.k_at] - allpass * ys[t.k_at];
                        xs[t.k_at] = y;
                        ys[t.k_at] = o;
                        y = o;
                    }
                    t.k_at = (t.k_at + 1) % k;
                    t.line[t.at] = y;
                    t.at = (t.at + 1) % n;
                    wet += out;
                }
                // 0.44：湿声和干声差不多响（和 `reverb` 一样，比干声高 2 dB 上下）
                edge[1] += top * (f64::from(wet) * 0.44 - edge[1]);
                edge[2] += top * (edge[1] - edge[2]);
                *v = dry * (1.0 - mix) + edge[2] as f32 * mix;
            }
        }
    }

    fn reset(&mut self) {
        let channels = self.tanks.len();
        self.build(channels);
    }
}

impl Pedal for Spring {
    fn set(&mut self, name: &str, v: f64) {
        match name {
            "mix" => self.mix = v,
            // 这三个改的是弹簧本身：重新搭（余音清掉）
            "decay_seconds" => self.decay = v,
            "tone_hz" => self.tone_hz = v,
            "drip" => self.drip = v,
            _ => return,
        }
        if name != "mix" {
            let channels = self.tanks.len();
            self.build(channels);
        }
    }
}

/// 移调：老式和声器的做法——一条延迟线上两个读头，读得比写得快（或慢），音就高（或低）；读头走到头就跳回去，
/// 两个读头错开半圈、各自在跳的那一刻音量是零，交叠着加起来。
///
/// 两个读头读的是隔了半个行程的声音：隔的正好是周期的整数倍时两边同相，加起来和原来一样；不是的话时而相加时而相消，
/// 听着是一层抖（量过：440 Hz 升八度，主峰旁边 17 dB 就有别的峰，音高也偏十几音分）。所以跟着听音高，
/// 把行程取成最接近 `grain_ms` 的"周期的偶数倍"。单音干净；和弦认不出一个周期，照 `grain_ms` 走，会有一点抖。
pub struct PitchShift {
    semitones: f64,
    cents: f64,
    grain_ms: f64,
    mix: f64,
    sr: f64,
    lines: Vec<Vec<f32>>,
    at: usize,
    phase: f64,
    /// 听音高用的：最近的声音（单声道，四分之一采样率）
    ring: Vec<f32>,
    ring_at: usize,
    hold: [f32; 4],
    count: usize,
    /// 读头的行程（采样），慢慢跟到要去的值
    grain: f64,
    want: f64,
}

impl PitchShift {
    pub fn new(semitones: f64, cents: f64, grain_ms: f64, mix: f64) -> Self {
        Self {
            semitones,
            cents,
            grain_ms,
            mix,
            sr: 48_000.0,
            lines: Vec::new(),
            at: 0,
            phase: 0.0,
            ring: Vec::new(),
            ring_at: 0,
            hold: [0.0; 4],
            count: 0,
            grain: 0.0,
            want: 0.0,
        }
    }
}

impl Processor<f32> for PitchShift {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        self.lines = vec![vec![0.0; (0.3 * self.sr) as usize]; spec.num_channels.max(1)];
        self.ring = vec![0.0; (0.043 * self.sr / 4.0) as usize];
        self.reset();
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let n = self.lines.first().map_or(0, Vec::len);
        if n == 0 {
            return;
        }
        let ratio = 2f64.powf(self.semitones / 12.0 + self.cents / 1200.0);
        let asked = (self.grain_ms / 1000.0 * self.sr).clamp(64.0, (n - 8) as f64);
        if self.grain <= 0.0 {
            (self.grain, self.want) = (asked, asked);
        }
        let mix = self.mix as f32;
        // 没在移（不到 5 音分）的时候出原来的声音：读头停着不动时出来的是晚了几十毫秒的声音，两个读头叠着还有梳状的染色
        //（量过：0 半音、全湿，噪声的频响起伏 4 dB）。whammy 平时停在 0，踩下去才移。
        let amount = ((self.semitones + self.cents / 100.0).abs() / 0.05).min(1.0) as f32;
        let channels = buffer.num_channels().min(self.lines.len());
        let hop = (0.01 * self.sr) as usize;
        let follow = 1.0 - (-1.0 / (0.03 * self.sr)).exp();
        for i in 0..buffer.num_frames() {
            // 听音高（每 10 ms）：行程取成周期的偶数倍
            let mono: f32 = (0..channels).map(|c| buffer.channel(c)[i]).sum::<f32>() / channels.max(1) as f32;
            self.hold[self.count % 4] = mono;
            self.count += 1;
            if self.count.is_multiple_of(4) && !self.ring.is_empty() {
                self.ring[self.ring_at] = self.hold.iter().sum::<f32>() / 4.0;
                self.ring_at = (self.ring_at + 1) % self.ring.len();
            }
            if self.count.is_multiple_of(hop) {
                self.want = match pitch_of(&self.ring, self.ring_at, self.sr / 4.0) {
                    Some(hz) => {
                        let two = 2.0 * self.sr / hz;
                        ((asked / two).round().max(1.0) * two).min((n - 8) as f64)
                    }
                    None => asked,
                };
            }
            self.grain += follow * (self.want - self.grain);
            let grain = self.grain;
            // 读头离写头多远：每个采样变 (1 - 比率) 个采样
            self.phase = (self.phase + (1.0 - ratio) / grain).rem_euclid(1.0);
            for c in 0..channels {
                let x = buffer.channel(c)[i];
                self.lines[c][self.at] = x;
                let mut wet = 0.0;
                for head in [self.phase, (self.phase + 0.5).fract()] {
                    let d = 2.0 + head * grain;
                    let (whole, frac) = (d as usize, (d - d.floor()) as f32);
                    let k = (self.at + n - whole) % n;
                    let v = self.lines[c][k] * (1.0 - frac) + self.lines[c][(k + n - 1) % n] * frac;
                    wet += v * (0.5 - 0.5 * (std::f64::consts::TAU * head).cos()) as f32;
                }
                buffer.channel_mut(c)[i] = x * (1.0 - mix * amount) + wet * mix * amount;
            }
            self.at = (self.at + 1) % n;
        }
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(|l| l.fill(0.0));
        self.ring.fill(0.0);
        (self.at, self.phase, self.ring_at, self.count, self.grain, self.want) = (0, 0.0, 0, 0, 0.0, 0.0);
    }
}

impl Pedal for PitchShift {
    fn set(&mut self, name: &str, v: f64) {
        match name {
            "semitones" => self.semitones = v,
            "cents" => self.cents = v,
            "grain_ms" => self.grain_ms = v,
            "mix" => self.mix = v,
            _ => {}
        }
    }
}

/// 旋转音箱（Leslie）：800 Hz 以上给转着的号角——朝着话筒转过来时响、近（多普勒：音高跟着高一点低一点）；
/// 以下给转着的鼓，只有响度起伏，转得比号角慢一点。两支话筒在两边。
/// 分频点在哪儿、号角和鼓各转多深是一台音箱的数据（[`RotaryModel`]，在音色库里）。
pub struct Rotary {
    model: RotaryModel,
    rate: f64,
    depth: f64,
    spread: f64,
    mix: f64,
    sr: f64,
    low: [f64; 2],
    line: Vec<f32>,
    at: usize,
    horn: f64,
    drum: f64,
}

/// 一台旋转音箱的数据（音色库里 `effects/pedal/<作者>/<名>/<名>.yinse.json`）。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RotaryModel {
    pub format: String,
    pub version: u32,
    pub name: String,
    /// 这以上给号角、以下给鼓（Hz）
    pub crossover_hz: f64,
    /// 号角口离话筒的远近来回变多少（毫秒，单边；声音走 0.3 ms 是十厘米）：多普勒的深浅
    pub horn_travel_ms: f64,
    /// 号角背着话筒时轻多少（dB）、鼓背着话筒时轻多少（dB）——`depth` 开到 1 的时候
    pub horn_depth_db: f64,
    pub drum_depth_db: f64,
    /// 鼓转得是号角的几分之几
    pub drum_ratio: f64,
}

pub const ROTARY_FORMAT: &str = "muser-yinse-rotary";

impl RotaryModel {
    /// 没写、或库里没有那一台时用的。
    pub fn plain() -> Self {
        // 背着话筒时剩 0.4 / 0.6 倍：-8 dB、-4.4 dB
        Self {
            format: ROTARY_FORMAT.into(),
            version: 1,
            name: "plain".into(),
            crossover_hz: 800.0,
            horn_travel_ms: 0.3,
            horn_depth_db: 7.96,
            drum_depth_db: 4.44,
            drum_ratio: 0.85,
        }
    }

    pub fn check(&self) -> Result<(), String> {
        if !(200.0..=3000.0).contains(&self.crossover_hz)
            || !(0.0..=2.0).contains(&self.horn_travel_ms)
            || !(0.0..=24.0).contains(&self.horn_depth_db)
            || !(0.0..=24.0).contains(&self.drum_depth_db)
            || !(0.3..=1.5).contains(&self.drum_ratio)
        {
            return Err(format!(
                "rotary speaker '{}': crossover_hz 200 - 3000, horn_travel_ms 0 - 2, horn_depth_db and drum_depth_db 0 - 24, drum_ratio 0.3 - 1.5",
                self.name
            ));
        }
        Ok(())
    }

    pub fn load(spec: &str) -> Result<Self, String> {
        if spec.trim().is_empty() {
            return Ok(Self::plain());
        }
        match crate::fx_library::load::<Self>(spec, ROTARY_FORMAT)? {
            Some(m) => m.check().map(|()| m),
            None => {
                crate::trace(|| format!("rotary: '{spec}' is not in the yinse libraries, using the plain cabinet"));
                Ok(Self::plain())
            }
        }
    }
}

impl Rotary {
    /// `model`：`yinse:pedal/…`（空着是 [`RotaryModel::plain`]）。
    pub fn new(model: &str, rate: f64, depth: f64, spread: f64, mix: f64) -> Result<Self, String> {
        Ok(Self::with(RotaryModel::load(model)?, rate, depth, spread, mix))
    }

    pub fn with(model: RotaryModel, rate: f64, depth: f64, spread: f64, mix: f64) -> Self {
        Self { model, rate, depth, spread, mix, sr: 48_000.0, low: [0.0; 2], line: Vec::new(), at: 0, horn: 0.0, drum: 0.25 }
    }
}

impl Processor<f32> for Rotary {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        self.line = vec![0.0; (0.01 * self.sr) as usize];
        self.reset();
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let n = self.line.len();
        if n == 0 {
            return;
        }
        let channels = buffer.num_channels();
        let a = 1.0 - (-std::f64::consts::TAU * self.model.crossover_hz / self.sr).exp();
        let (depth, mix) = (self.depth.clamp(0.0, 1.0), self.mix as f32);
        let travel = self.model.horn_travel_ms / 1000.0;
        let (horn_dip, drum_dip) = (1.0 - 10f64.powf(-self.model.horn_depth_db / 20.0), 1.0 - 10f64.powf(-self.model.drum_depth_db / 20.0));
        for i in 0..buffer.num_frames() {
            let x: f32 = (0..channels).map(|c| buffer.channel(c)[i]).sum::<f32>() / channels as f32;
            // 两级一阶低通是低的那一路，剩下的是高的那一路（两路加起来正好是原来的）
            self.low[0] += a * (f64::from(x) - self.low[0]);
            self.low[1] += a * (self.low[0] - self.low[1]);
            let lo = self.low[1] as f32;
            self.line[self.at] = x - lo;
            self.horn = (self.horn + self.rate / self.sr).fract();
            self.drum = (self.drum + self.model.drum_ratio * self.rate / self.sr).fract();
            for c in 0..channels {
                // 这支话筒在哪个方向（第二支在对面，`spread` 往回收）
                let at = if c == 0 { 0.0 } else { 0.5 * self.spread };
                let h = std::f64::consts::TAU * (self.horn + at);
                let d = std::f64::consts::TAU * (self.drum + at);
                // 号角：离话筒的远近来回变，朝着话筒时响
                let delay = ((2.0 * travel + travel * depth * h.sin()) * self.sr).max(1.0);
                let (whole, frac) = (delay as usize, (delay - delay.floor()) as f32);
                let k = (self.at + n - whole) % n;
                let hi = self.line[k] * (1.0 - frac) + self.line[(k + n - 1) % n] * frac;
                let hi = hi * (1.0 - horn_dip * depth * (0.5 - 0.5 * h.cos())) as f32;
                let lo = lo * (1.0 - drum_dip * depth * (0.5 - 0.5 * d.cos())) as f32;
                let dry = buffer.channel(c)[i];
                buffer.channel_mut(c)[i] = dry * (1.0 - mix) + (hi + lo) * mix;
            }
            self.at = (self.at + 1) % n;
        }
    }

    fn reset(&mut self) {
        self.line.fill(0.0);
        self.low = [0.0; 2];
        self.at = 0;
    }
}

impl Pedal for Rotary {
    fn set(&mut self, name: &str, v: f64) {
        match name {
            "rate_hz" => self.rate = v,
            "depth" => self.depth = v,
            "spread" => self.spread = v,
            "mix" => self.mix = v,
            _ => {}
        }
    }
}

/// 七段图示均衡：100 Hz 起每个八度一段，到 6.4 kHz。
pub struct GraphicEq {
    bands: Vec<Filter<f32>>,
    level: f32,
}

pub const GRAPHIC_BANDS: [(&str, f64); 7] =
    [("b100", 100.0), ("b200", 200.0), ("b400", 400.0), ("b800", 800.0), ("b1600", 1600.0), ("b3200", 3200.0), ("b6400", 6400.0)];

impl GraphicEq {
    pub fn new(gains: [f64; 7], level_db: f64) -> Self {
        // Q 1.4：一段管一个八度，相邻两段都推满时中间不塌
        let bands = GRAPHIC_BANDS.iter().zip(gains).map(|((_, hz), g)| Filter::new(FilterShape::Peak { gain_db: g }, *hz, 1.4)).collect();
        Self { bands, level: 10f64.powf(level_db / 20.0) as f32 }
    }
}

impl Processor<f32> for GraphicEq {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.bands.iter_mut().for_each(|f| f.prepare(spec));
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        self.bands.iter_mut().for_each(|f| f.process(buffer));
        let level = self.level;
        buffer.iter_channels_mut().for_each(|ch| ch.iter_mut().for_each(|v| *v *= level));
    }

    fn reset(&mut self) {
        self.bands.iter_mut().for_each(|f| f.reset());
    }
}

impl Pedal for GraphicEq {
    fn set(&mut self, name: &str, v: f64) {
        if name == "level_db" {
            self.level = 10f64.powf(v / 20.0) as f32;
        } else if let Some(i) = GRAPHIC_BANDS.iter().position(|b| b.0 == name) {
            self.bands[i].set_shape(FilterShape::Peak { gain_db: v });
        }
    }
}

/// 音量渐入：每个新的音从没声慢慢进来。怎么算"新的音"：响度掉到门限以下再回来；或者没掉下去，但一下子比刚才响了一倍多（紧接着拨的下一个音）。
pub struct Swell {
    attack_ms: f64,
    threshold_db: f64,
    sr: f64,
    fast: f64,
    slow: f64,
    gain: f64,
    armed: bool,
    since: usize,
}

impl Swell {
    pub fn new(attack_ms: f64, threshold_db: f64) -> Self {
        Self { attack_ms, threshold_db, sr: 48_000.0, fast: 0.0, slow: 0.0, gain: 0.0, armed: true, since: 0 }
    }
}

impl Processor<f32> for Swell {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        self.reset();
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let channels = buffer.num_channels();
        let threshold = 10f64.powf(self.threshold_db / 20.0);
        let step = 1.0 / (self.attack_ms.max(1.0) / 1000.0 * self.sr);
        let coef = |ms: f64| (-1.0 / (ms / 1000.0 * self.sr)).exp();
        let (fast_up, fast_down, slow_c) = (coef(1.0), coef(30.0), coef(80.0));
        for i in 0..buffer.num_frames() {
            let level = (0..channels).map(|c| f64::from(buffer.channel(c)[i]).abs()).fold(0.0, f64::max);
            self.fast = level + if level > self.fast { fast_up } else { fast_down } * (self.fast - level);
            self.slow = self.fast + slow_c * (self.slow - self.fast);
            self.since += 1;
            if self.fast < threshold {
                self.armed = true;
                self.gain = 0.0;
            } else if self.armed || (self.fast > 2.5 * self.slow && self.since as f64 > 0.08 * self.sr && self.gain > 0.5) {
                self.armed = false;
                self.gain = 0.0;
                self.since = 0;
            }
            self.gain = (self.gain + step).min(1.0);
            // 进来的曲线用平方：开头更轻，听着是"推"进来的，不是"开"进来的
            let g = (self.gain * self.gain) as f32;
            for c in 0..channels {
                buffer.channel_mut(c)[i] *= g;
            }
        }
    }

    fn reset(&mut self) {
        (self.fast, self.slow, self.gain, self.armed, self.since) = (0.0, 0.0, 0.0, true, 0);
    }
}

impl Pedal for Swell {
    fn set(&mut self, name: &str, v: f64) {
        match name {
            "attack_ms" => self.attack_ms = v,
            "threshold_db" => self.threshold_db = v,
            _ => {}
        }
    }
}

/// 一圈最近的声音（`ring`，写到了 `at`，采样率 `rate`）里的音高（70 – 1000 Hz）；认不清（不够像周期的）是 None。
fn pitch_of(ring: &[f32], at: usize, rate: f64) -> Option<f64> {
    let n = ring.len();
    let x: Vec<f32> = (0..n).map(|i| ring[(at + i) % n]).collect();
    let energy: f32 = x.iter().map(|v| v * v).sum();
    if energy < 1e-7 {
        return None;
    }
    let (lo, hi) = ((rate / 1000.0) as usize, ((rate / 70.0) as usize).min(n / 2));
    // 错开以后重叠的那一段，两边各自的能量都除掉。只除总能量的话，错得越开重叠越短、分数越低，
    // 峰会往短的那边偏（量过：220 Hz 认成 220.66，移调和回授都跟着偏了三个音分）
    let ac = |lag: usize| {
        let (a, b) = (&x[..n - lag], &x[lag..]);
        let (ea, eb): (f32, f32) = (a.iter().map(|v| v * v).sum(), b.iter().map(|v| v * v).sum());
        a.iter().zip(b).map(|(p, q)| p * q).sum::<f32>() / (ea * eb).sqrt().max(1e-12)
    };
    let scores: Vec<f32> = (lo..=hi).map(ac).collect();
    let top = scores.iter().cloned().fold(f32::MIN, f32::max);
    if top < 0.6 {
        return None;
    }
    // 第一个够高的峰（不是最高的：两倍周期处一样高，取了它就低了八度）
    let k = (1..scores.len() - 1).find(|&k| scores[k] > 0.9 * top && scores[k] >= scores[k - 1] && scores[k] >= scores[k + 1])?;
    let (a, b, c) = (scores[k - 1], scores[k], scores[k + 1]);
    let fine = if (a - 2.0 * b + c).abs() > 1e-9 { 0.5 * (a - c) / (a - 2.0 * b + c) } else { 0.0 };
    Some(rate / ((lo + k) as f64 + f64::from(fine)))
}

/// 回授：一个音拖住不动的时候，它的某一次泛音慢慢起来、盖在它上面。
///
/// 真的回授是音箱的声音推着弦接着振，哪一次泛音起来看琴离音箱多远。这里不模拟那个回路（要知道弦和房间），做它的结果：
/// 跟着听这个音的音高（每 10 ms 一次自相关），音高稳住的时间够长，就在那一次泛音上起一个正弦，越来越响到设定的大小；
/// 换了音、停了，它很快退掉。放在音箱前面，音箱会把它和原来的音一起削。
pub struct Feedback {
    harmonic: f64,
    onset_ms: f64,
    level_db: f64,
    threshold_db: f64,
    sr: f64,
    /// 最近的声音（单声道，降到四分之一采样率）
    ring: Vec<f32>,
    ring_at: usize,
    hold: [f32; 4],
    phase_in: usize,
    env: f64,
    /// 现在认到的音高（Hz），稳了多久（秒）
    pitch: f64,
    steady: f64,
    amp: f64,
    osc: f64,
    freq: f64,
    /// 这个音最响的时候多响：回授起足了是照它算的（音自己在衰减，回授不跟着衰减——它本来就是把音托住的东西）
    peak: f64,
}

impl Feedback {
    pub fn new(harmonic: f64, onset_ms: f64, level_db: f64, threshold_db: f64) -> Self {
        Self {
            harmonic,
            onset_ms,
            level_db,
            threshold_db,
            sr: 48_000.0,
            ring: Vec::new(),
            ring_at: 0,
            hold: [0.0; 4],
            phase_in: 0,
            env: 0.0,
            pitch: 0.0,
            steady: 0.0,
            amp: 0.0,
            osc: 0.0,
            freq: 0.0,
            peak: 0.0,
        }
    }

    fn listen(&self) -> Option<f64> {
        pitch_of(&self.ring, self.ring_at, self.sr / 4.0)
    }
}

impl Processor<f32> for Feedback {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        self.ring = vec![0.0; (0.043 * self.sr / 4.0) as usize];
        self.reset();
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let channels = buffer.num_channels();
        if self.ring.is_empty() {
            return;
        }
        let threshold = 10f64.powf(self.threshold_db / 20.0);
        let level = 10f64.powf(self.level_db / 20.0);
        let env_c = (-1.0 / (0.05 * self.sr)).exp();
        let hop = (0.01 * self.sr) as usize;
        for i in 0..buffer.num_frames() {
            let x: f32 = (0..channels).map(|c| buffer.channel(c)[i]).sum::<f32>() / channels as f32;
            let mag = f64::from(x).abs();
            self.env = mag.max(mag + env_c * (self.env - mag));
            // 四个采样取平均存一个（降采样，顺带滤掉高处）
            self.hold[self.phase_in % 4] = x;
            self.phase_in += 1;
            if self.phase_in.is_multiple_of(4) {
                self.ring[self.ring_at] = self.hold.iter().sum::<f32>() / 4.0;
                self.ring_at = (self.ring_at + 1) % self.ring.len();
            }
            if self.phase_in.is_multiple_of(hop) {
                match self.listen().filter(|_| self.env > threshold) {
                    // 和刚才差不到半个半音：还是那个音，接着数
                    Some(f) if self.pitch > 0.0 && (12.0 * (f / self.pitch).log2()).abs() < 0.5 => {
                        self.steady += hop as f64 / self.sr;
                        self.pitch += 0.3 * (f - self.pitch);
                        self.peak = self.peak.max(self.env);
                    }
                    Some(f) => {
                        self.pitch = f;
                        self.steady = 0.0;
                        self.peak = self.env;
                    }
                    None => {
                        self.pitch = 0.0;
                        self.steady = 0.0;
                        self.peak = 0.0;
                    }
                }
            }
            // 起来得慢（稳够 onset 才到头），退得快（60 ms）
            let want = if self.pitch > 0.0 {
                let t = (self.steady / (self.onset_ms / 1000.0)).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t) * level * self.peak
            } else {
                0.0
            };
            let c = if want > self.amp { (-1.0 / (0.03 * self.sr)).exp() } else { (-1.0 / (0.06 * self.sr)).exp() };
            self.amp = want + c * (self.amp - want);
            if self.pitch > 0.0 {
                self.freq += 0.002 * (self.pitch * self.harmonic.round().max(1.0) - self.freq);
            }
            self.osc = (self.osc + self.freq / self.sr).fract();
            let add = (self.amp * (std::f64::consts::TAU * self.osc).sin()) as f32;
            for c in 0..channels {
                buffer.channel_mut(c)[i] += add;
            }
        }
    }

    fn reset(&mut self) {
        self.ring.fill(0.0);
        (self.ring_at, self.phase_in, self.env, self.pitch, self.steady, self.amp, self.osc, self.freq, self.peak) = (0, 0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    }
}

impl Pedal for Feedback {
    fn set(&mut self, name: &str, v: f64) {
        match name {
            "harmonic" => self.harmonic = v,
            "onset_ms" => self.onset_ms = v,
            "level_db" => self.level_db = v,
            "threshold_db" => self.threshold_db = v,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> ProcessSpec {
        ProcessSpec { sample_rate: 48_000.0, max_block_size: 4_800, num_channels: 2 }
    }
    /// 一段信号过一个单块（分块喂）。
    fn run(p: &mut dyn Processor<f32>, x: &[f32]) -> [Vec<f32>; 2] {
        p.prepare(&spec());
        let mut out = [Vec::new(), Vec::new()];
        for chunk in x.chunks(4_800) {
            let mut b = AudioBuffer::<f32>::new(2, chunk.len());
            b.channel_mut(0).copy_from_slice(chunk);
            b.channel_mut(1).copy_from_slice(chunk);
            p.process(&mut b);
            out[0].extend_from_slice(b.channel(0));
            out[1].extend_from_slice(b.channel(1));
        }
        out
    }
    fn sine(hz: f64, seconds: f64) -> Vec<f32> {
        (0..(seconds * 48_000.0) as usize).map(|i| (0.3 * (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin()) as f32).collect()
    }
    /// `hz` 这个频率在信号里多响（振幅）。
    fn at(x: &[f32], hz: f64) -> f64 {
        let w = std::f64::consts::TAU * hz / 48_000.0;
        let (re, im) =
            x.iter().enumerate().fold((0.0, 0.0), |(r, i), (k, v)| (r + f64::from(*v) * (w * k as f64).cos(), i + f64::from(*v) * (w * k as f64).sin()));
        2.0 * (re * re + im * im).sqrt() / x.len() as f64
    }

    /// 延迟：回声在设的时间上，一遍比一遍轻（按反馈），乒乓时一左一右。
    #[test]
    fn echo_repeats_on_time_and_bounces() {
        let mut x = vec![0f32; 96_000];
        x[0] = 1.0;
        let out = run(&mut Echo::new(0.25, 0.5, 0.5, 20_000.0, 0.0), &x);
        let peak = |v: &[f32], k: usize| v[k * 12_000 - 4..k * 12_000 + 4].iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!((peak(&out[0], 1) - 0.5).abs() < 0.01 && (peak(&out[0], 2) - 0.25).abs() < 0.01, "{} {}", peak(&out[0], 1), peak(&out[0], 2));
        let out = run(&mut Echo::new(0.25, 0.5, 0.5, 20_000.0, 1.0), &x);
        assert!(peak(&out[0], 1) > 0.4 && peak(&out[1], 1) < 0.01 && peak(&out[1], 2) > 0.2 && peak(&out[0], 2) < 0.01);
        // 回路里的低通：后面的回声暗
        let out = run(&mut Echo::new(0.25, 0.7, 1.0, 2_000.0, 0.0), &x);
        assert!(peak(&out[0], 4) < 0.5 * 0.7f32.powi(3));
    }

    /// 移调：单音移过去是干净的那个音高，响度不变。
    #[test]
    fn pitch_shift_moves_a_note_cleanly() {
        let x = sine(220.0, 2.0);
        for (st, hz) in [(-12.0, 110.0), (12.0, 440.0), (7.0, 329.63)] {
            let out = run(&mut PitchShift::new(st, 0.0, 60.0, 1.0), &x);
            let tail = &out[0][48_000..];
            assert!(at(tail, hz) > 0.2, "{st} semitones: {:.3} at {hz} Hz", at(tail, hz));
            assert!(at(tail, 220.0) < 0.02, "{st} semitones: the original is still there ({:.3})", at(tail, 220.0));
        }
    }

    /// 弹簧混响：衰减的时间照设的来。
    #[test]
    fn spring_rings_as_long_as_asked() {
        let mut x = vec![0f32; 4 * 48_000];
        x[0] = 1.0;
        let out = run(&mut Spring::with(SpringModel::plain(), 1.0, 2.0, 4_000.0, 0.6), &x);
        let db = |a: usize, b: usize| 10.0 * (out[0][a..b].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / (b - a) as f64).log10();
        let fall = db(4_800, 14_400) - db(52_800, 62_400);
        assert!((fall - 30.0).abs() < 6.0, "one second later it is {fall:.0} dB down (30 for a 2 s decay)");
    }

    /// 渐入削掉音头；回授在拖住的音上起来、换音就退。
    #[test]
    fn swell_and_feedback_follow_the_note() {
        let x = sine(220.0, 1.0);
        let out = run(&mut Swell::new(300.0, -40.0), &x);
        let rms = |v: &[f32]| (v.iter().map(|a| a * a).sum::<f32>() / v.len() as f32).sqrt();
        assert!(rms(&out[0][..2_400]) < 0.01 && rms(&out[0][24_000..]) > 0.2);
        let mut x = sine(220.0, 2.5);
        x.extend(sine(330.0, 0.3));
        let out = run(&mut Feedback::new(2.0, 500.0, -6.0, -40.0), &x);
        assert!(at(&out[0][..4_800], 440.0) < at(&out[0][72_000..110_000], 440.0) * 0.5, "the octave grows while the note is held");
        assert!((at(&out[0][72_000..110_000], 440.0) - 0.15).abs() < 0.04, "{}", at(&out[0][72_000..110_000], 440.0));
        assert!(at(&out[0][126_000..134_000], 440.0) < 0.03, "and goes when the note changes");
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    /// 哇音的峰跟着踏板位置走：脚跟处 400 Hz 的正弦过得去、2.2 kHz 的过不去，脚尖处反过来。
    #[test]
    fn wah_peak_follows_the_pedal() {
        let spec = ProcessSpec { sample_rate: 48_000.0, max_block_size: 4_800, num_channels: 1 };
        let through = |position: f64, hz: f64| {
            let mut w = Wah::with(WahModel::plain(), "pedal", position, 2.0, 0.7, 6.0, 1.0);
            w.prepare(&spec);
            let mut b = AudioBuffer::<f32>::new(1, 4_800);
            let mut last = 0.0;
            for block in 0..4 {
                for (i, v) in b.channel_mut(0).iter_mut().enumerate() {
                    *v = (std::f64::consts::TAU * hz * (block * 4_800 + i) as f64 / 48_000.0).sin() as f32 * 0.1;
                }
                w.process(&mut b);
                last = rms(b.channel(0));
            }
            20.0 * (last / (0.1 / 2f64.sqrt())).log10()
        };
        assert!(through(0.0, 400.0) > 9.0 && through(0.0, 2_200.0) < -6.0, "heel: {} {}", through(0.0, 400.0), through(0.0, 2_200.0));
        assert!(through(1.0, 2_200.0) > 9.0 && through(1.0, 400.0) < -6.0, "toe: {} {}", through(1.0, 2_200.0), through(1.0, 400.0));
    }
}
