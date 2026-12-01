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

#[cfg(test)]
mod tests {
    use super::*;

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
