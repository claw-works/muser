//! 现弹现响：一件乐器接在本机声卡上，按下、松开随时来，不经过工程和时间线。
//!
//! 音色编辑页用键盘试音色、以后接 MIDI 键盘、在混音页试弹一轨的乐器，都是这一条路。只有乐器本身（没有效果器、总线），
//! 出声卡前过一道软限幅。乐器在一个自己的线程里一小块一小块地算，放进无锁队列，声卡回调只从队列里取；
//! 队列里只留"声卡一次要的两倍"那么多，所以按下到出声是十来毫秒加上声卡自己的延迟。
//! 换乐器（改了音色）：旧的在 30 毫秒里淡出，新的接上，还按着的键在新的上面重新按下——换的时候声音不断。

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use manguebyte::devices::{OutputDevice, OutputStream};
use manguebyte::prelude::{AudioBuffer, NoteRef, ProcessSpec};
use manguebyte::spsc;
use muser_core::InstrumentParams;

use crate::instrument::TrackInstrument;

/// 乐器线程一次算的帧数。
const BLOCK: usize = 64;
const QUEUE: usize = 8192;
/// 换乐器之前先算好放着的秒数。
const AHEAD: f64 = 0.08;
/// 换乐器时旧的淡出多少秒。
const FADE: f64 = 0.03;
/// 每几块看一眼正在响的音（十几毫秒），问一回接着看几眼。
const LOOK: usize = 10;
const WATCH: usize = 40;

enum Cmd {
    /// 换乐器：名字、参数、速度；建好没有从回信里说。乐器不能在线程之间递，所以在乐器线程里建。
    Instrument(String, InstrumentParams, f64, mpsc::Sender<Result<(), String>>),
    On(u8, f32),
    Off(u8),
    Bend(i16),
    Wheel(u8),
    /// 触后：哪个键（不写是全部）、多重。
    Press(Option<u8>, u8),
    Param(String, f64),
    /// 延音踏板：踩着的时候松开的键先不放，抬起来一起放（在这里做，哪件乐器都一样）。
    Pedal(bool),
    /// 演奏用的效果器（接在乐器后面、出声卡之前）：整串换掉。不属于哪件乐器，换乐器的时候留着。
    Effects(Vec<muser_core::EffectSlot>, mpsc::Sender<Result<(), String>>),
    /// 第几个效果器的一个参数。
    EffectParam(usize, String, f64),
    /// 演奏用的琶音器（哪件乐器都行；不属于乐器）：开、换设置、关（None）；后面是速度。
    Arp(Option<crate::arp::ArpSetup>, f64),
    AllOff,
}

#[derive(Default)]
struct Shared {
    /// 声卡一次要过的最多的帧数。
    asked: AtomicUsize,
    underruns: AtomicUsize,
    /// 最近的峰值（f32 的位）。
    peak: AtomicU32,
    error: Mutex<Option<String>>,
    /// 正在响的音的样子，和还有几回要更新（有人看才算）。
    motion: Mutex<Option<crate::yinse_synth::Motions>>,
    watched: AtomicUsize,
}

/// 现在的样子。
#[derive(Debug, Clone, serde::Serialize)]
pub struct KeysStatus {
    pub device: String,
    pub sample_rate: u32,
    /// 队列里留着多少毫秒（按下到送进声卡大约等这么久）。
    pub buffer_ms: f64,
    pub underruns: usize,
    pub peak: f32,
    pub error: Option<String>,
}

/// 接在声卡上的一件乐器。丢掉就停。
pub struct Keys {
    cmd: mpsc::Sender<Cmd>,
    shared: Arc<Shared>,
    sample_rate: u32,
    device: String,
    _stream: OutputStream,
}

/// 往正在响的那件乐器送演奏的口子：能复制、能递给别的线程（MIDI 输入的线程用它，不必等乐器的锁）。
/// 那件乐器停了以后送过来的就没人收了。
#[derive(Clone)]
pub struct KeysInput {
    cmd: mpsc::Sender<Cmd>,
}

impl KeysInput {
    pub fn note_on(&self, key: u8, velocity: f32) {
        let _ = self.cmd.send(Cmd::On(key.min(127), velocity.clamp(0.0, 1.0)));
    }
    pub fn note_off(&self, key: u8) {
        let _ = self.cmd.send(Cmd::Off(key.min(127)));
    }
    /// 同 [`Keys::bend`]。
    pub fn bend(&self, value: i16) {
        let _ = self.cmd.send(Cmd::Bend(value));
    }
    pub fn wheel(&self, value: u8) {
        let _ = self.cmd.send(Cmd::Wheel(value.min(127)));
    }
    /// 触后：0…127，`key` 不写就是全部按着的键。
    pub fn press(&self, key: Option<u8>, value: u8) {
        let _ = self.cmd.send(Cmd::Press(key, value.min(127)));
    }
    pub fn pedal(&self, down: bool) {
        let _ = self.cmd.send(Cmd::Pedal(down));
    }
    pub fn all_off(&self) {
        let _ = self.cmd.send(Cmd::AllOff);
    }
}

/// 出声卡前的软限幅：0.7 以下不动，往上慢慢压到 1。
#[inline]
fn soft(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.7 {
        x
    } else {
        x.signum() * (0.7 + 0.3 * ((a - 0.7) / 0.3).tanh())
    }
}

impl Keys {
    /// 打开系统默认的输出设备，先不出声（等 [`Keys::set_instrument`]）。
    pub fn start() -> Result<Keys, String> {
        let device = OutputDevice::open_default().map_err(|e| format!("failed to open the audio device: {e}"))?;
        let sample_rate = device.sample_rate().round() as u32;
        let name = device.name().to_string();
        let shared = Arc::new(Shared::default());
        let (mut tx, mut rx) = spsc::channel::<[f32; 2]>(QUEUE);
        let (cmd, cmds) = mpsc::channel::<Cmd>();
        let sh = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("muser-keys".into())
            .spawn(move || run(f64::from(sample_rate), &sh, &cmds, &mut tx))
            .map_err(|e| format!("failed to start the instrument thread: {e}"))?;
        let sh = Arc::clone(&shared);
        let mut scratch = vec![[0f32; 2]; 4096];
        let stream = device
            .start(4096, move |buf: &mut AudioBuffer<f32>| {
                let n = buf.num_frames().min(scratch.len());
                sh.asked.fetch_max(n, Ordering::Relaxed);
                let got = rx.pop_slice(&mut scratch[..n]);
                if got < n {
                    scratch[got..n].fill([0.0; 2]);
                    sh.underruns.fetch_add(1, Ordering::Relaxed);
                }
                let mono = buf.num_channels() == 1;
                for c in 0..buf.num_channels().min(2) {
                    for (o, s) in buf.channel_mut(c).iter_mut().zip(&scratch[..n]) {
                        *o = if mono { 0.5 * (s[0] + s[1]) } else { s[c] };
                    }
                }
            })
            .map_err(|e| format!("failed to start audio output: {e}"))?;
        Ok(Keys { cmd, shared, sample_rate, device: name, _stream: stream })
    }

    /// 送演奏的口子（给 MIDI 输入的线程）。
    pub fn input(&self) -> KeysInput {
        KeysInput { cmd: self.cmd.clone() }
    }

    /// 换上一件乐器（名字和参数同工程里的 `instrument`、`instrument_params`），等它建好。
    /// 正按着的键在新的乐器上接着响。`tempo`：按拍子走的东西（LFO）用。
    pub fn set_instrument(&self, name: &str, params: &InstrumentParams, tempo: f64) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.cmd.send(Cmd::Instrument(name.to_string(), params.clone(), tempo, tx)).map_err(|_| "the instrument thread has stopped".to_string())?;
        rx.recv_timeout(Duration::from_secs(60)).map_err(|_| "the instrument took too long to build".to_string())?
    }

    pub fn note_on(&self, key: u8, velocity: f32) {
        let _ = self.cmd.send(Cmd::On(key.min(127), velocity.clamp(0.0, 1.0)));
    }

    pub fn note_off(&self, key: u8) {
        let _ = self.cmd.send(Cmd::Off(key.min(127)));
    }

    /// 弯音轮：-8192…8191。
    pub fn bend(&self, value: i16) {
        let _ = self.cmd.send(Cmd::Bend(value));
    }

    /// 调制轮：0…127。
    pub fn wheel(&self, value: u8) {
        let _ = self.cmd.send(Cmd::Wheel(value.min(127)));
    }
    /// 触后：0…127，`key` 不写就是全部按着的键。
    pub fn press(&self, key: Option<u8>, value: u8) {
        let _ = self.cmd.send(Cmd::Press(key, value.min(127)));
    }

    /// 运行中改一个参数（名字同 `instrument_params`，比如宏的名字）。
    pub fn set_param(&self, name: &str, value: f64) {
        let _ = self.cmd.send(Cmd::Param(name.to_string(), value));
    }

    /// 延音踏板踩下 / 抬起。
    pub fn pedal(&self, down: bool) {
        let _ = self.cmd.send(Cmd::Pedal(down));
    }

    /// 演奏用的效果器：接在乐器后面的一串（和工程里轨道上的 `effects` 一个写法）。空的就是没有。
    pub fn set_effects(&self, effects: Vec<muser_core::EffectSlot>) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.cmd.send(Cmd::Effects(effects, tx)).map_err(|_| "the instrument thread has stopped".to_string())?;
        rx.recv_timeout(Duration::from_secs(20)).map_err(|_| "the effects took too long to build".to_string())?
    }

    /// 演奏用的琶音器：按着的键照它的顺序一个个弹出来，跟着 `tempo` 走。`None` 关掉。
    pub fn set_arp(&self, arp: Option<crate::arp::ArpSetup>, tempo: f64) -> Result<(), String> {
        if let Some(a) = &arp {
            a.check()?;
        }
        self.cmd.send(Cmd::Arp(arp, tempo)).map_err(|_| "the instrument thread has stopped".to_string())
    }

    /// 拧第 `index` 个效果器的一个参数（不重建）。
    pub fn set_effect_param(&self, index: usize, name: &str, value: f64) {
        let _ = self.cmd.send(Cmd::EffectParam(index, name.to_string(), value));
    }

    /// 全部松开。
    pub fn all_off(&self) {
        let _ = self.cmd.send(Cmd::AllOff);
    }

    /// 正在响的音现在的样子（波表合成器才有）。有人问，乐器线程才算：问了以后接着更新半秒。
    pub fn motion(&self) -> Option<crate::yinse_synth::Motions> {
        self.shared.watched.store(WATCH, Ordering::Relaxed);
        self.shared.motion.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn status(&self) -> KeysStatus {
        let asked = self.shared.asked.load(Ordering::Relaxed);
        KeysStatus {
            device: self.device.clone(),
            sample_rate: self.sample_rate,
            buffer_ms: (target(asked) as f64 / f64::from(self.sample_rate) * 10_000.0).round() / 10.0,
            underruns: self.shared.underruns.load(Ordering::Relaxed),
            peak: f32::from_bits(self.shared.peak.swap(0, Ordering::Relaxed)),
            error: self.shared.error.lock().unwrap().clone(),
        }
    }
}

/// 队列里留多少帧：声卡一次要的两倍（还不知道就 512），不少于 256。
fn target(asked: usize) -> usize {
    if asked == 0 {
        512
    } else {
        (2 * asked).clamp(256, QUEUE / 2)
    }
}

/// 乐器线程的那一半（不碰声卡，测试也用）：收消息、算一块。
struct Engine {
    sr: f64,
    now: Option<TrackInstrument>,
    /// 淡出中的旧乐器和它还剩多少帧。
    old: Option<(TrackInstrument, usize)>,
    held: Vec<(u8, f32)>,
    bend: i16,
    wheel: u8,
    buf: AudioBuffer<f32>,
    old_buf: AudioBuffer<f32>,
    /// 演奏用的效果器和现在的速度（延迟按拍子的时候用）。
    fx: Vec<crate::effects::Fx>,
    tempo: f64,
    /// 延音踏板踩着没有；踩着的时候松开了、还没放的键。
    pedal: bool,
    waiting: Vec<u8>,
    /// 演奏用的琶音器（开着的时候按键都交给它）。
    arp: Option<crate::arp::Arp>,
}

impl Engine {
    fn new(sr: f64) -> Self {
        Self {
            sr,
            now: None,
            old: None,
            held: Vec::new(),
            bend: 0,
            wheel: 0,
            buf: AudioBuffer::new(2, BLOCK),
            old_buf: AudioBuffer::new(2, BLOCK),
            fx: Vec::new(),
            tempo: 120.0,
            pedal: false,
            waiting: Vec::new(),
            arp: None,
        }
    }

    fn note(key: u8) -> NoteRef {
        NoteRef { channel: 0, key, id: None }
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Instrument(name, params, tempo, reply) => {
                let spec = ProcessSpec { sample_rate: self.sr, max_block_size: BLOCK, num_channels: 2 };
                let mut inst = match crate::instrument::resolve_for(&name, &params, &spec) {
                    Ok(i) => i,
                    Err(e) => {
                        let _ = reply.send(Err(e.to_string()));
                        return;
                    }
                };
                let _ = reply.send(Ok(()));
                inst.prepare(&spec);
                inst.set_tempo(tempo);
                self.tempo = tempo;
                inst.bend(None, self.bend);
                inst.control(1, self.wheel);
                // 按着的键在新乐器上接着响（琶音器开着的时候它自己会接着弹）
                if self.arp.is_none() {
                    for (k, v) in &self.held {
                        inst.note_on(Self::note(*k), *v, false);
                    }
                }
                if let Some(mut old) = self.now.replace(inst) {
                    for (k, _) in &self.held {
                        old.note_off(Self::note(*k), 0.0);
                    }
                    self.old = Some((old, (FADE * self.sr) as usize));
                }
            }
            Cmd::Arp(setup, tempo) => {
                if tempo > 0.0 {
                    self.tempo = tempo;
                }
                // 旧的停掉（它弹着的音放掉）；按着的键：有新的琶音器交给它，没有就照常响起来
                if let Some(mut old) = self.arp.take() {
                    let mut off = Vec::new();
                    old.stop(&mut |e| off.push(e));
                    if let Some(i) = &mut self.now {
                        for e in off {
                            if let crate::arp::Event::Off(k) = e {
                                i.note_off(Self::note(k), 0.0);
                            }
                        }
                    }
                } else if setup.is_some() {
                    if let Some(i) = &mut self.now {
                        for (k, _) in &self.held {
                            i.note_off(Self::note(*k), 0.0);
                        }
                    }
                }
                match setup.filter(|a| a.on) {
                    Some(a) => {
                        let mut arp = crate::arp::Arp::new(a);
                        for (k, v) in &self.held {
                            arp.note_on(*k, *v);
                        }
                        self.arp = Some(arp);
                    }
                    None => {
                        if let Some(i) = &mut self.now {
                            for (k, v) in &self.held {
                                i.note_on(Self::note(*k), *v, false);
                            }
                        }
                    }
                }
            }
            Cmd::On(key, velocity) if self.arp.is_some() => {
                self.held.retain(|h| h.0 != key);
                self.held.push((key, velocity));
                if let Some(a) = &mut self.arp {
                    a.note_on(key, velocity);
                }
            }
            Cmd::Off(key) if self.arp.is_some() => {
                self.held.retain(|h| h.0 != key);
                if let Some(a) = &mut self.arp {
                    a.note_off(key);
                }
            }
            Cmd::On(key, velocity) => {
                // 踏板留着的同一个键再按：先放掉再起
                if let Some(at) = self.waiting.iter().position(|k| *k == key) {
                    self.waiting.remove(at);
                    if let Some(i) = &mut self.now {
                        i.note_off(Self::note(key), 0.0);
                    }
                }
                self.held.retain(|h| h.0 != key);
                self.held.push((key, velocity));
                if let Some(i) = &mut self.now {
                    i.note_on(Self::note(key), velocity, false);
                }
            }
            Cmd::Off(key) => {
                if self.pedal {
                    if self.held.iter().any(|h| h.0 == key) && !self.waiting.contains(&key) {
                        self.waiting.push(key);
                    }
                    return;
                }
                self.held.retain(|h| h.0 != key);
                if let Some(i) = &mut self.now {
                    i.note_off(Self::note(key), 0.0);
                }
            }
            Cmd::Pedal(down) => {
                self.pedal = down;
                if !down {
                    for key in std::mem::take(&mut self.waiting) {
                        self.held.retain(|h| h.0 != key);
                        if let Some(i) = &mut self.now {
                            i.note_off(Self::note(key), 0.0);
                        }
                    }
                }
            }
            Cmd::Bend(v) => {
                self.bend = v;
                if let Some(i) = &mut self.now {
                    i.bend(None, v);
                }
            }
            Cmd::Wheel(v) => {
                self.wheel = v;
                if let Some(i) = &mut self.now {
                    i.control(1, v);
                }
            }
            Cmd::Press(key, v) => {
                if let Some(i) = &mut self.now {
                    i.press(key, v);
                }
            }
            Cmd::Param(name, value) => {
                if let Some(i) = &mut self.now {
                    i.set_param(&name, value);
                }
            }
            Cmd::Effects(list, reply) => {
                let spec = ProcessSpec { sample_rate: self.sr, max_block_size: BLOCK, num_channels: 2 };
                match crate::effects::build_chain(&list, &spec, self.tempo) {
                    Ok(chain) => {
                        self.fx = chain;
                        let _ = reply.send(Ok(()));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e.to_string()));
                    }
                }
            }
            Cmd::EffectParam(index, name, value) => {
                if let Some(f) = self.fx.get_mut(index) {
                    f.set_param(&name, value);
                }
            }
            Cmd::AllOff => {
                self.waiting.clear();
                for (k, _) in std::mem::take(&mut self.held) {
                    if let Some(i) = &mut self.now {
                        i.note_off(Self::note(k), 0.0);
                    }
                }
            }
        }
    }

    /// 算一块，写进 `out`；返回这一块的峰值。
    fn block(&mut self, out: &mut [[f32; 2]; BLOCK]) -> f32 {
        // 琶音器：这一块里该弹、该放的音
        if let Some(a) = &mut self.arp {
            let mut events = Vec::new();
            a.advance(BLOCK, self.sr, self.tempo, &mut |e| events.push(e));
            if let Some(i) = &mut self.now {
                for e in events {
                    match e {
                        crate::arp::Event::On(k, v) => i.note_on(Self::note(k), v, false),
                        crate::arp::Event::Off(k) => i.note_off(Self::note(k), 0.0),
                    }
                }
            }
        }
        self.buf.clear();
        if let Some(i) = &mut self.now {
            i.process(&mut self.buf);
        }
        if let Some((old, left)) = &mut self.old {
            self.old_buf.clear();
            old.process(&mut self.old_buf);
            let total = (FADE * self.sr) as usize;
            for c in 0..2 {
                let (o, b) = (self.old_buf.channel(c), self.buf.channel_mut(c));
                for j in 0..BLOCK {
                    b[j] += o[j] * (left.saturating_sub(j) as f32 / total.max(1) as f32);
                }
            }
            *left = left.saturating_sub(BLOCK);
            if *left == 0 {
                self.old = None;
            }
        }
        // 演奏用的效果器：乐器（连同淡出中的旧的）后面、限幅之前
        for f in &mut self.fx {
            f.process(&mut self.buf);
        }
        let (l, r) = (self.buf.channel(0), self.buf.channel(1));
        let mut peak = 0f32;
        for j in 0..BLOCK {
            out[j] = [soft(l[j]), soft(r[j])];
            peak = peak.max(out[j][0].abs()).max(out[j][1].abs());
        }
        peak
    }
}

fn run(sr: f64, sh: &Shared, cmds: &mpsc::Receiver<Cmd>, tx: &mut spsc::Producer<[f32; 2]>) {
    let mut engine = Engine::new(sr);
    let mut out = [[0f32; 2]; BLOCK];
    let mut blocks = 0usize;
    loop {
        loop {
            match cmds.try_recv() {
                Ok(c) => {
                    // 建乐器要几毫秒到几十毫秒，这段时间不出新的声音：先多算一点放在队列里顶着
                    if matches!(c, Cmd::Instrument(..)) {
                        let ahead = ((AHEAD * sr) as usize).min(QUEUE / 2);
                        while QUEUE - tx.free_len() < ahead && tx.free_len() >= BLOCK {
                            engine.block(&mut out);
                            tx.push_slice(&out);
                        }
                    }
                    engine.handle(c);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                // 那一头（Keys）没了：停
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }
        let want = target(sh.asked.load(Ordering::Relaxed));
        let mut made = false;
        while QUEUE - tx.free_len() < want && tx.free_len() >= BLOCK {
            let peak = engine.block(&mut out);
            tx.push_slice(&out);
            if peak > f32::from_bits(sh.peak.load(Ordering::Relaxed)) {
                sh.peak.store(peak.to_bits(), Ordering::Relaxed);
            }
            made = true;
            blocks += 1;
            if blocks.is_multiple_of(LOOK) && sh.watched.load(Ordering::Relaxed) > 0 {
                sh.watched.fetch_sub(1, Ordering::Relaxed);
                // 页面正拿着就算了，下一眼再说：这条线程不等人
                if let Ok(mut m) = sh.motion.try_lock() {
                    *m = engine.now.as_ref().and_then(TrackInstrument::motion);
                }
            }
            // 一块之间也看一眼消息：按键别等这一轮填完
            if let Ok(c) = cmds.try_recv() {
                engine.handle(c);
            }
        }
        if !made {
            std::thread::sleep(Duration::from_micros(700));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst(name: &str) -> Cmd {
        Cmd::Instrument(name.to_string(), InstrumentParams::new(), 120.0, mpsc::channel().0)
    }

    /// 不接声卡：按下有声，松开以后静下来；换乐器时按着的键接着响，中间没有断。
    #[test]
    fn keys_sound_and_survive_a_change_of_instrument() {
        let mut e = Engine::new(48_000.0);
        let mut out = [[0f32; 2]; BLOCK];
        let mut run = |e: &mut Engine, blocks: usize| -> Vec<f32> { (0..blocks).map(|_| e.block(&mut out)).collect() };
        assert!(run(&mut e, 4).iter().all(|p| *p == 0.0), "silent before there is an instrument");
        e.handle(inst("organ.full"));
        e.handle(Cmd::On(60, 0.8));
        let on = run(&mut e, 200);
        assert!(on[100..].iter().all(|p| *p > 0.01), "a held key sounds");
        // 换一件：每一块都还有声
        e.handle(inst("organ.full"));
        let swapped = run(&mut e, 100);
        assert!(swapped.iter().all(|p| *p > 0.005), "no gap while the instrument is swapped: {:?}", &swapped[..12]);
        assert!(e.old.is_none(), "the old one is gone after the fade");
        e.handle(Cmd::Off(60));
        let off = run(&mut e, 1500);
        assert!(off[1400..].iter().all(|p| *p < 1e-3), "silent after the key is released");
        // 没有的乐器：说出来，原来的还在
        let (tx, rx) = mpsc::channel();
        e.handle(Cmd::Instrument("no-such-instrument".into(), InstrumentParams::new(), 120.0, tx));
        assert!(rx.recv().unwrap().is_err() && e.now.is_some());
        // 演奏用的琶音器：按着一个和弦，一秒里响度起落好几回；关掉又是一片
        e.handle(Cmd::Arp(Some(crate::arp::ArpSetup { gate: 0.3, ..Default::default() }), 120.0));
        for k in [60, 64, 67] {
            e.handle(Cmd::On(k, 0.8));
        }
        let arped = run(&mut e, 750);
        // 数响度从"响"掉到"轻"了几回
        let (mut gaps, mut loud, top) = (0, false, arped.iter().fold(0f32, |m, p| m.max(*p)));
        for p in &arped {
            if *p > 0.5 * top {
                loud = true;
            } else if loud && *p < 0.15 * top {
                (gaps, loud) = (gaps + 1, false);
            }
        }
        assert!(gaps >= 5, "the arp leaves gaps between its notes: {gaps}");
        e.handle(Cmd::Arp(None, 120.0));
        assert!(run(&mut e, 300)[100..].iter().all(|p| *p > 0.01), "without it the held chord sounds on");
        for k in [60, 64, 67] {
            e.handle(Cmd::Off(k));
        }
        run(&mut e, 1500);
        // 延音踏板：踩着的时候松开键还响，抬起来才收
        e.handle(Cmd::Pedal(true));
        e.handle(Cmd::On(60, 0.8));
        run(&mut e, 100);
        e.handle(Cmd::Off(60));
        assert!(run(&mut e, 600)[400..].iter().all(|p| *p > 0.01), "the pedal holds the note");
        e.handle(Cmd::Pedal(false));
        assert!(run(&mut e, 1500)[1400..].iter().all(|p| *p < 1e-3), "lifting the pedal lets it go");
        // 演奏用的效果器：加一个回声，松手以后还有声；撤掉就没了
        let (tx, rx) = mpsc::channel();
        let echo: muser_core::EffectSlot =
            serde_json::from_value(serde_json::json!({ "type": "delay", "time_seconds": 0.3, "feedback": 0.5, "mix": 0.5 })).unwrap();
        e.handle(Cmd::Effects(vec![echo], tx));
        assert!(rx.recv().unwrap().is_ok());
        e.handle(Cmd::On(60, 0.8));
        run(&mut e, 150);
        e.handle(Cmd::Off(60));
        let tail = run(&mut e, 1500);
        assert!(tail[300..900].iter().any(|p| *p > 0.003), "the echo rings on after the key is released");
        let (tx, rx) = mpsc::channel();
        e.handle(Cmd::Effects(Vec::new(), tx));
        assert!(rx.recv().unwrap().is_ok());
        assert!(run(&mut e, 400)[300..].iter().all(|p| *p < 1e-3), "no effects, no tail");
        // 软限幅：不过 1
        assert!(soft(3.0) <= 1.0 && soft(-3.0) >= -1.0 && soft(0.5) == 0.5);
        assert_eq!((target(0), target(128), target(512)), (512, 256, 1024));
    }
}
