//! 乐器注册表与描述表。
//!
//! 音轨的 `instrument` 字段有这几种写法：
//! - 内置乐器名，如 `"drums.808"`、`"guitar.nylon"`、`"strings.cello"`（manguebyte 自带的音色）；
//! - muser 自己做的乐器（yinse），都在 `yinse.<发声方式>.<名字>` 下，如 `"yinse.pluck.electric_guitar"`；
//! - poly 合成器预设，如 `"poly.moog_bass"`、`"poly.warm_analog_pad"`（共 68 个）；
//! - `"sfz:/path/to.sfz"` 用内置 SFZ 采样器加载音色库；
//! - `"plugin:/path/to.vst3"`（可带 `#插件id`）加载第三方 VSTi/CLAP 乐器（需 `host` 特性）。
//!
//! 内置乐器可用 `instrument_params` 在预设音色上覆盖参数（见 [`crate::params`]）。
//!
//! 每个内置乐器的名称、类别、音高约定、推荐音域、复音数、说明都写在 [`catalog`] 里，
//! CLI (`muser instruments`)、MCP (`list_instruments` / `describe_instrument`) 与
//! 校验都从这里取数据。

use manguebyte::dsp::instruments::{
    poly, AcidParams, AcidVoice, BowedParams, BowedString, ChoirParams, ChoirVoice, DrumKit, DrumKitVoice, FmParams, FmVoice, MalletParams, MalletVoice,
    OrganParams, OrganVoice, PluckedString, PolySynthParams, PolySynthVoice, StringParams, WindParams, WindVoice,
};
use manguebyte::midi::MidiMessage;
use manguebyte::prelude::{decibels, AudioBuffer, NoteRef, ProcessSpec, Processor, Synth, Voice};
use serde::Serialize;

use crate::params::{self, ParamInfo};
use muser_core::InstrumentParams;

// ---------------------------------------------------------------------------
// 统一的可演奏接口
// ---------------------------------------------------------------------------

/// 任何能接收音符并输出音频的东西。
pub(crate) trait Playable {
    fn prepare(&mut self, spec: &ProcessSpec);
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool);
    /// 带掌闷标记的起音（音符的 `"mute"`）。默认忽略标记（只有电吉他用）。
    fn note_on_muted(&mut self, note: NoteRef, velocity: f32, accent: bool, _mute: bool) {
        self.note_on(note, velocity, accent);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32);
    fn process(&mut self, buffer: &mut AudioBuffer<f32>);
    /// 通道消息：延音踏板（CC64）、弯音轮。默认忽略（鼓组）。
    fn midi(&mut self, _message: MidiMessage) {}
    /// 自动化：运行中改一个参数（名称与 `instrument_params` 相同，鼓组为 `鼓件.参数`）。
    fn set_param(&mut self, _name: &str, _value: f64) {}
    /// 下一个音唱的字与这个音的长度（帧）：`yinse.voice.*` 用，其它乐器忽略。
    fn lyric(&mut self, _text: &str, _frames: u64, _lead: u64) {}
    /// 下一个音唱的字后面是不是紧接着另一个字（一句里连着唱）：歌声音源（ysvocal）用，在 [`lyric`](Self::lyric) 之前给。
    fn lyric_joins(&mut self, _next: bool) {}
    /// 滑到 `key` 的音高（`frames` 帧里）：`yinse.voice.*` 用，其它乐器忽略。
    fn slide(&mut self, _key: u8, _frames: u64) {}
    /// 往 `key` 的音高靠过去一小段（`frames` 帧里）：录的歌声音源用，其它乐器忽略。
    fn lean(&mut self, _key: u8, _frames: u64) {}
    /// 一声吸气（`frames` 帧）：`yinse.voice.*` 用，其它乐器忽略。
    fn inhale(&mut self, _frames: u64) {}
    /// 调律（工程的 `tuning`）。默认忽略（鼓组、插件）。
    fn set_tuning(&mut self, _tuning: &manguebyte::dsp::Tuning) {}
    /// 工程的速度（每分钟几拍）：按拍子走的 LFO 用（波表合成器）。默认忽略。
    fn set_tempo(&mut self, _bpm: f64) {}
    /// 古琴逐音奏法，在同帧起音前按通道和键位交给对应音符。
    fn technique(&mut self, _note: NoteRef, _technique: crate::zither::NoteTag) {}
    /// 上一块送到总线的各路直接输出（插件的 `@outputs` 写了 `bus` 的项，按顺序）。默认没有。
    fn taps(&self) -> &[AudioBuffer<f32>] {
        &[]
    }
    /// 正在响的音现在的样子（波表合成器的编辑页看）。默认没有。
    fn motion(&self) -> Option<crate::yinse_synth::Motions> {
        None
    }
}

fn midi_event(message: MidiMessage) -> manguebyte::prelude::Event {
    manguebyte::prelude::Event::from_midi(0, message)
}

impl<V: Voice<f32>> Playable for Synth<V, f32> {
    fn midi(&mut self, message: MidiMessage) {
        self.handle_event(&midi_event(message));
    }
    fn prepare(&mut self, spec: &ProcessSpec) {
        Processor::prepare(self, spec);
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        Synth::note_on_accented(self, note, velocity, accent);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        Synth::note_off(self, note, velocity);
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        Processor::process(self, buffer);
    }
}

/// 换乐器的里子时垫一下用的：不出声。
struct Silent;

impl Playable for Silent {
    fn prepare(&mut self, _spec: &ProcessSpec) {}
    fn note_on(&mut self, _note: NoteRef, _velocity: f32, _accent: bool) {}
    fn note_off(&mut self, _note: NoteRef, _velocity: f32) {}
    fn process(&mut self, _buffer: &mut AudioBuffer<f32>) {}
}

/// 外面套一个琶音器的乐器（预设带着的、机架带着的）：键交给琶音器，它到时候再弹里面那件。64 个样本一段地走。
struct Arped {
    inner: Box<dyn Playable>,
    arp: crate::arp::Arp,
    sr: f64,
    bpm: f64,
    piece: AudioBuffer<f32>,
}

impl Playable for Arped {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        self.inner.prepare(spec);
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        self.arp.note_on(note.key, velocity * if accent { 1.15 } else { 1.0 });
    }
    fn note_off(&mut self, note: NoteRef, _velocity: f32) {
        self.arp.note_off(note.key);
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let (frames, channels) = (buffer.num_frames(), buffer.num_channels());
        let mut at = 0;
        while at < frames {
            let n = 64.min(frames - at);
            let mut events = Vec::new();
            self.arp.advance(n, self.sr, self.bpm, &mut |e| events.push(e));
            for e in events {
                match e {
                    crate::arp::Event::On(k, v) => self.inner.note_on(NoteRef { channel: 0, key: k, id: None }, v, false),
                    crate::arp::Event::Off(k) => self.inner.note_off(NoteRef { channel: 0, key: k, id: None }, 0.0),
                }
            }
            if self.piece.num_frames() != n || self.piece.num_channels() != channels {
                self.piece = AudioBuffer::new(channels, n);
            }
            self.piece.clear();
            self.inner.process(&mut self.piece);
            for c in 0..channels {
                buffer.channel_mut(c)[at..at + n].copy_from_slice(self.piece.channel(c));
            }
            at += n;
        }
    }
    fn midi(&mut self, message: MidiMessage) {
        self.inner.midi(message);
    }
    fn set_param(&mut self, name: &str, value: f64) {
        self.inner.set_param(name, value);
    }
    fn set_tuning(&mut self, tuning: &manguebyte::dsp::Tuning) {
        self.inner.set_tuning(tuning);
    }
    fn set_tempo(&mut self, bpm: f64) {
        if bpm > 0.0 {
            self.bpm = bpm;
        }
        self.inner.set_tempo(bpm);
    }
}

/// 一件乐器外面有没有套着琶音器：预设里写的（一路找到头一个）、机架文件里写的。波表合成器自己的在它自己里面。
fn outer_arp(name: &str) -> Option<crate::arp::ArpSetup> {
    let mut now = name.trim().to_string();
    for _ in 0..5 {
        let rel = now.strip_prefix("yinse:")?.to_string();
        if let Some(doc) = preset_of(&rel) {
            if doc["arp"].is_object() {
                return serde_json::from_value::<crate::arp::ArpSetup>(doc["arp"].clone()).ok().filter(|a| a.on && a.check().is_ok());
            }
            now = doc["instrument"].as_str()?.to_string();
        } else if crate::rack::is_rack(&rel) {
            return crate::rack::load(&rel).ok()?.file.arp.clone().filter(|a| a.on);
        } else {
            return None;
        }
    }
    None
}

/// 一件已就绪、可渲染的音轨乐器。
pub struct TrackInstrument {
    inner: Box<dyn Playable>,
    channel: u8,
    /// 输出端的校准增益（内置乐器，见 crate::levels）。
    trim: f32,
}

impl TrackInstrument {
    fn new(inner: impl Playable + 'static, channel: u8) -> Self {
        Self { inner: Box::new(inner), channel, trim: 1.0 }
    }

    /// 该乐器约定使用的 MIDI 通道（鼓组按惯例用 9）。
    pub fn channel(&self) -> u8 {
        self.channel
    }
    pub fn prepare(&mut self, spec: &ProcessSpec) {
        self.inner.prepare(spec);
    }
    pub fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        self.inner.note_on(note, velocity, accent);
    }
    /// 下一个音唱的字（`yinse.voice.*`）。
    pub fn slide(&mut self, key: u8, frames: u64) {
        self.inner.slide(key, frames);
    }
    pub fn lean(&mut self, key: u8, frames: u64) {
        self.inner.lean(key, frames);
    }
    pub fn inhale(&mut self, frames: u64) {
        self.inner.inhale(frames);
    }
    pub fn lyric(&mut self, text: &str, frames: u64, lead: u64) {
        self.inner.lyric(text, frames, lead);
    }
    pub fn lyric_joins(&mut self, next: bool) {
        self.inner.lyric_joins(next);
    }
    /// 起音，带音符的掌闷标记（电吉他用，其它乐器忽略）。
    pub fn note_on_muted(&mut self, note: NoteRef, velocity: f32, accent: bool, mute: bool) {
        self.inner.note_on_muted(note, velocity, accent, mute);
    }
    pub fn note_off(&mut self, note: NoteRef, velocity: f32) {
        self.inner.note_off(note, velocity);
    }
    /// 延音踏板踩下/抬起（`channel` 缺省为乐器的通道）。
    pub fn pedal(&mut self, channel: Option<u8>, down: bool) {
        self.inner.midi(MidiMessage::ControlChange { channel: channel.unwrap_or(self.channel), controller: 64, value: if down { 127 } else { 0 } });
    }
    /// 控制器（CC1 揉音深度、CC11 表情：歌声音源用）。
    pub fn control(&mut self, controller: u8, value: u8) {
        self.inner.midi(MidiMessage::ControlChange { channel: self.channel, controller, value });
    }
    /// 按下去以后再使劲（触后，0 – 127）：`key` 是哪个键，不写就是全部按着的。
    pub fn press(&mut self, key: Option<u8>, pressure: u8) {
        let channel = self.channel;
        self.inner.midi(match key {
            Some(note) => MidiMessage::PolyPressure { channel, note, pressure },
            None => MidiMessage::ChannelPressure { channel, pressure },
        });
    }
    /// 弯音轮（-8192 – 8191，满偏 ±2 半音）。
    pub fn bend(&mut self, channel: Option<u8>, value: i16) {
        self.inner.midi(MidiMessage::PitchBend { channel: channel.unwrap_or(self.channel), value });
    }
    pub fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        self.inner.process(buffer);
        if self.trim != 1.0 {
            for ch in 0..buffer.num_channels() {
                buffer.channel_mut(ch).iter_mut().for_each(|s| *s *= self.trim);
            }
        }
    }
    pub fn set_param(&mut self, name: &str, value: f64) {
        self.inner.set_param(name, value);
    }
    /// 工程的速度：按拍子走的 LFO 用。
    pub fn set_tempo(&mut self, bpm: f64) {
        self.inner.set_tempo(bpm);
    }
    /// 调律：有音高的内置乐器与 SFZ 采样器照着它发音；鼓组、插件不变。
    pub fn set_tuning(&mut self, tuning: &manguebyte::dsp::Tuning) {
        self.inner.set_tuning(tuning);
    }
    pub(crate) fn technique(&mut self, note: NoteRef, technique: crate::zither::NoteTag) {
        self.inner.technique(note, technique);
    }
    /// 上一次 [`process`](Self::process) 送到总线的各路直接输出（立体声，帧数与那一块相同）。
    pub fn taps(&self) -> &[AudioBuffer<f32>] {
        self.inner.taps()
    }
    /// 正在响的音现在的样子（只有波表合成器有）。
    pub fn motion(&self) -> Option<crate::yinse_synth::Motions> {
        self.inner.motion()
    }
}

/// 可运行中调参的乐器：持有当前音色参数，改参数后推给每个 voice。
struct Tunable<V: Voice<f32>, P: Copy + 'static> {
    synth: Synth<V, f32>,
    params: P,
    defs: &'static [params::ParamDef<P>],
    push: fn(&mut V, P),
}

impl<V: Voice<f32>, P: Copy + 'static> Playable for Tunable<V, P> {
    fn midi(&mut self, message: MidiMessage) {
        self.synth.handle_event(&midi_event(message));
    }
    fn prepare(&mut self, spec: &ProcessSpec) {
        Processor::prepare(&mut self.synth, spec);
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        self.synth.note_on_accented(note, velocity, accent);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        self.synth.note_off(note, velocity);
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        Processor::process(&mut self.synth, buffer);
    }
    fn set_param(&mut self, name: &str, value: f64) {
        if params::set_number(self.defs, &mut self.params, name, value) {
            let (push, p) = (self.push, self.params);
            self.synth.voices_mut().for_each(|v| push(v, p));
        }
    }
    fn set_tuning(&mut self, tuning: &manguebyte::dsp::Tuning) {
        self.synth.set_tuning(tuning);
    }
}

fn tunable<V: Voice<f32> + 'static, P: Copy + 'static>(
    synth: Synth<V, f32>,
    params: P,
    defs: &'static [params::ParamDef<P>],
    push: fn(&mut V, P),
) -> TrackInstrument {
    TrackInstrument::new(Tunable { synth, params, defs, push }, 0)
}

impl Playable for crate::electric::Electric {
    fn prepare(&mut self, spec: &ProcessSpec) {
        crate::electric::Electric::prepare(self, spec);
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        crate::electric::Electric::note_on(self, note, velocity, accent, false);
    }
    fn note_on_muted(&mut self, note: NoteRef, velocity: f32, accent: bool, mute: bool) {
        crate::electric::Electric::note_on(self, note, velocity, accent, mute);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        crate::electric::Electric::note_off(self, note, velocity);
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        crate::electric::Electric::process(self, buffer);
    }
    fn midi(&mut self, message: MidiMessage) {
        crate::electric::Electric::midi(self, message);
    }
    fn set_param(&mut self, name: &str, value: f64) {
        crate::electric::Electric::set_param(self, name, value);
    }
    fn set_tuning(&mut self, tuning: &manguebyte::dsp::Tuning) {
        crate::electric::Electric::set_tuning(self, tuning);
    }
}

impl Playable for crate::zither::Zither {
    fn technique(&mut self, note: NoteRef, technique: crate::zither::NoteTag) {
        crate::zither::Zither::playing(self, note, technique);
    }
    fn prepare(&mut self, spec: &ProcessSpec) {
        crate::zither::Zither::prepare(self, spec);
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        crate::zither::Zither::note_on(self, note, velocity, accent);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        crate::zither::Zither::note_off(self, note, velocity);
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        crate::zither::Zither::process(self, buffer);
    }
    fn midi(&mut self, message: MidiMessage) {
        crate::zither::Zither::midi(self, message);
    }
    fn set_param(&mut self, name: &str, value: f64) {
        crate::zither::Zither::set_param(self, name, value);
    }
    fn set_tuning(&mut self, tuning: &manguebyte::dsp::Tuning) {
        crate::zither::Zither::set_tuning(self, tuning);
    }
}

impl Playable for crate::chinese::Dizi {
    fn technique(&mut self, _note: NoteRef, tag: crate::zither::NoteTag) {
        crate::chinese::Dizi::flutter_next(self, tag.flutter);
        crate::chinese::Dizi::slide_next(self, tag.slide);
    }
    fn prepare(&mut self, spec: &ProcessSpec) {
        crate::chinese::Dizi::prepare(self, spec);
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        crate::chinese::Dizi::note_on(self, note, velocity, accent);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        crate::chinese::Dizi::note_off(self, note, velocity);
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        crate::chinese::Dizi::process(self, buffer);
    }
    fn midi(&mut self, message: MidiMessage) {
        crate::chinese::Dizi::midi(self, message);
    }
    fn set_param(&mut self, name: &str, value: f64) {
        crate::chinese::Dizi::set_param(self, name, value);
    }
    fn set_tuning(&mut self, tuning: &manguebyte::dsp::Tuning) {
        crate::chinese::Dizi::set_tuning(self, tuning);
    }
}

impl Playable for crate::chinese::Erhu {
    fn prepare(&mut self, spec: &ProcessSpec) {
        crate::chinese::Erhu::prepare(self, spec);
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        crate::chinese::Erhu::note_on(self, note, velocity, accent);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        crate::chinese::Erhu::note_off(self, note, velocity);
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        crate::chinese::Erhu::process(self, buffer);
    }
    fn midi(&mut self, message: MidiMessage) {
        crate::chinese::Erhu::midi(self, message);
    }
    fn set_param(&mut self, name: &str, value: f64) {
        crate::chinese::Erhu::set_param(self, name, value);
    }
    fn set_tuning(&mut self, tuning: &manguebyte::dsp::Tuning) {
        crate::chinese::Erhu::set_tuning(self, tuning);
    }
}

/// 歌声：一个单音的声部，歌词交给它。不经过 Synth：Synth 每个新音前会把还在收尾的声音一下切掉（choke），
/// 人声上听得出"破音"；这里新音直接接着上一个音（声门、声道都不断），像歌手换字。
///
/// 齐唱（`singers` 大于 1）：同一条旋律、同一句词由几个人唱。每个人是一个自己的歌声，
/// 声道大小、亮度、揉音各差一点，音高差几个音分，每个字进得早晚不一样，左右排开。
/// 第一个人就是一个人唱时的那个声音（不偏、不晚），其余的人围着他。
///
/// 差多少（都是定的，不是从哪个合唱团量的；照合唱声学里通常给的范围——齐唱的人之间音高散开十来个音分、起音差几十毫秒）：
/// 音高 ±14 音分以内，起音晚 0–45 ms（每个人有自己的习惯，每个字再各不相同），声道 ±4%，亮度 ±0.08，揉音快慢 ±6%。
struct Singer {
    members: Vec<Member>,
    params: crate::singer::SingerParams,
    key: Option<u8>,
    /// 当前这个键按下了几次没松（辅音提前时，同一个音高的下一个字会在上一个字松开之前开始）。
    downs: u32,
    /// 到现在渲染了多少帧
    now: u64,
    sr: f64,
    scratch: AudioBuffer<f32>,
    rng: u64,
}

/// 齐唱里的一个人。
struct Member {
    voice: crate::singer::SingerVoice,
    /// 还没到时候的事：(第几帧做, 做什么)
    queue: std::collections::VecDeque<(u64, Sung)>,
    /// 这个人习惯晚多少（秒）、这一个字晚多少帧
    habit: f64,
    late: u64,
    /// 左右各多响
    pan: [f32; 2],
    /// 和第一个人差多少：声道、亮度、揉音快慢
    tract: f64,
    bright: f64,
    rate: f64,
}

/// 交给一个人的事（晚一点到）。
enum Sung {
    On(NoteRef, f32, bool),
    Off(f32),
    Lyric(String, u64, u64),
    Slide(u8, u64),
    Inhale(u64),
    Midi(MidiMessage),
}

impl Singer {
    fn new(p: crate::singer::SingerParams) -> Self {
        let n = (p.singers.round() as usize).clamp(1, 16);
        // 每个人的差别：固定的一串数（同一个工程每次渲染一样）
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut unit = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        };
        let members = (0..n)
            .map(|i| {
                let mut voice = crate::singer::SingerVoice::new(p);
                // 第一个人在中间、不偏不晚；其余的人从左到右排开
                let (detune, habit, tract, bright, rate) = if i == 0 {
                    (0.0, 0.0, 1.0, 0.0, 1.0)
                } else {
                    (0.14 * unit(), 0.0125 + 0.0125 * unit(), 1.0 + 0.04 * unit(), 0.08 * unit(), 1.0 + 0.06 * unit())
                };
                voice.detune = detune;
                voice.seed = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                let at = if n == 1 || i == 0 { 0.0 } else { ((i - 1) as f64 / (n - 2).max(1) as f64 * 2.0 - 1.0) * 0.7 };
                let angle = (at + 1.0) * std::f64::consts::FRAC_PI_4;
                // 一个人：照原来的两边一样响；几个人：等功率地排开，总的响度按人数的平方根收回来
                let pan = if n == 1 { [1.0, 1.0] } else { [angle.cos(), angle.sin()].map(|g| (g * std::f64::consts::SQRT_2 / (n as f64).sqrt()) as f32) };
                Member { voice, queue: std::collections::VecDeque::new(), habit, late: 0, pan, tract, bright, rate }
            })
            .collect();
        let mut singer = Self { members, params: p, key: None, downs: 0, now: 0, sr: 48_000.0, scratch: AudioBuffer::new(2, 0), rng: 0x9E37_79B9_7F4A_7C15 };
        singer.apply_params();
        singer
    }

    /// 参数交给每个人，各自带上自己的那点差别。
    fn apply_params(&mut self) {
        let p = self.params;
        for m in &mut self.members {
            let mut own = p;
            own.formant_shift *= m.tract;
            own.brightness = (own.brightness + m.bright).clamp(0.0, 1.0);
            own.vibrato_rate *= m.rate;
            m.voice.set_params(own);
        }
    }

    /// 一件事交给每个人。`new_syllable`：这是一个新的字的开头，每个人重新定这个字晚多少。
    fn tell(&mut self, new_syllable: bool, make: impl Fn() -> Sung) {
        let (now, sr) = (self.now, self.sr);
        for (i, m) in self.members.iter_mut().enumerate() {
            if i == 0 {
                apply(&mut m.voice, make());
                continue;
            }
            if new_syllable {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 7;
                self.rng ^= self.rng << 17;
                let extra = (self.rng >> 11) as f64 / (1u64 << 53) as f64 * 0.02;
                m.late = ((m.habit + extra) * sr) as u64;
            }
            // 不抢在前一件事前面
            let at = (now + m.late).max(m.queue.back().map_or(0, |q| q.0));
            m.queue.push_back((at, make()));
        }
    }
}

fn apply(voice: &mut crate::singer::SingerVoice, what: Sung) {
    use manguebyte::prelude::Voice;
    match what {
        Sung::On(note, velocity, accent) => {
            voice.accent_next = accent;
            voice.note_on(note, velocity);
        }
        Sung::Off(velocity) => voice.note_off(velocity),
        Sung::Lyric(text, frames, lead) => voice.lyric(&text, frames, lead),
        Sung::Slide(key, frames) => voice.slide(key, frames),
        Sung::Inhale(frames) => voice.inhale(frames),
        Sung::Midi(MidiMessage::PitchBend { value, .. }) => voice.pitch_bend(f64::from(value) / 8192.0 * 2.0),
        // CC1：下一个音揉多深（音分）；CC11：表情，100 是原来的响度，增益按 (值/100)² 走。和录的歌声音源一样。
        Sung::Midi(MidiMessage::ControlChange { controller: 1, value, .. }) => voice.vib_next = Some(f64::from(value)),
        Sung::Midi(MidiMessage::ControlChange { controller: 11, value, .. }) => voice.expression = (f64::from(value) / 100.0).powi(2),
        Sung::Midi(_) => {}
    }
}

impl Playable for Singer {
    fn prepare(&mut self, spec: &ProcessSpec) {
        self.sr = spec.sample_rate;
        for m in &mut self.members {
            manguebyte::prelude::Voice::prepare(&mut m.voice, spec);
        }
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        // 歌词先到的话，晚多少在歌词那儿已经定了
        self.tell(false, || Sung::On(note, velocity, accent));
        self.downs = if self.key == Some(note.key) { self.downs + 1 } else { 1 };
        self.key = Some(note.key);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        if self.key == Some(note.key) {
            self.downs = self.downs.saturating_sub(1);
            if self.downs == 0 {
                self.tell(false, || Sung::Off(velocity));
                self.key = None;
            }
        }
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        buffer.clear();
        let n = buffer.num_frames();
        if self.members.len() == 1 {
            manguebyte::prelude::Voice::render(&mut self.members[0].voice, buffer);
            self.now += n as u64;
            return;
        }
        let channels = buffer.num_channels();
        for m in &mut self.members {
            let mut at = 0;
            while at < n {
                // 到时候的事先做，然后渲染到下一件事（或这一块的末尾）
                while m.queue.front().is_some_and(|q| q.0 <= self.now + at as u64) {
                    let (_, what) = m.queue.pop_front().expect("刚看过有");
                    apply(&mut m.voice, what);
                }
                let until = m.queue.front().map_or(n, |q| ((q.0 - self.now) as usize).min(n));
                let len = until - at;
                if self.scratch.num_frames() != len || self.scratch.num_channels() != channels {
                    self.scratch = AudioBuffer::new(channels, len);
                }
                self.scratch.clear();
                manguebyte::prelude::Voice::render(&mut m.voice, &mut self.scratch);
                for c in 0..channels {
                    let g = m.pan[c.min(1)];
                    for (out, v) in buffer.channel_mut(c)[at..until].iter_mut().zip(self.scratch.channel(c)) {
                        *out += v * g;
                    }
                }
                at = until;
            }
        }
        self.now += n as u64;
    }
    fn midi(&mut self, message: MidiMessage) {
        self.tell(false, || Sung::Midi(message));
    }
    fn slide(&mut self, key: u8, frames: u64) {
        self.tell(false, || Sung::Slide(key, frames));
    }
    fn inhale(&mut self, frames: u64) {
        self.tell(false, || Sung::Inhale(frames));
    }
    fn lyric(&mut self, text: &str, frames: u64, lead: u64) {
        self.tell(true, || Sung::Lyric(text.to_string(), frames, lead));
    }
    fn set_param(&mut self, name: &str, value: f64) {
        if name != "singers" && params::set_number(params::SINGER, &mut self.params, name, value) {
            self.apply_params();
        }
    }
    fn set_tuning(&mut self, tuning: &manguebyte::dsp::Tuning) {
        for m in &mut self.members {
            manguebyte::prelude::Voice::set_tuning(&mut m.voice, tuning);
        }
    }
}

/// 鼓组：参数名为 `鼓件.参数`，如 `kick.tune`；改动从下一次击打生效。
struct DrumsTunable {
    synth: Synth<DrumKitVoice, f32>,
    kit: DrumKit,
}

impl Playable for crate::percussion::Kit {
    fn prepare(&mut self, spec: &ProcessSpec) {
        crate::percussion::Kit::prepare(self, spec);
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        crate::percussion::Kit::note_on(self, note, velocity, accent);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        crate::percussion::Kit::note_off(self, note, velocity);
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        crate::percussion::Kit::process(self, buffer);
    }
    fn midi(&mut self, _message: MidiMessage) {}
    fn set_param(&mut self, name: &str, value: f64) {
        crate::percussion::Kit::set_param(self, name, value);
    }
    fn set_tuning(&mut self, _tuning: &manguebyte::dsp::Tuning) {}
}

impl Playable for DrumsTunable {
    fn prepare(&mut self, spec: &ProcessSpec) {
        Processor::prepare(&mut self.synth, spec);
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, accent: bool) {
        self.synth.note_on_accented(note, velocity, accent);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        self.synth.note_off(note, velocity);
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        Processor::process(&mut self.synth, buffer);
    }
    fn set_param(&mut self, name: &str, value: f64) {
        let Some((piece, field)) = name.split_once('.') else { return };
        let Some(key) = params::piece_key(piece) else { return };
        let Some(mut p) = self.kit.piece(key).copied() else { return };
        if params::set_number(params::PIECE, &mut p, field, value) {
            self.kit.set(key, Some(p));
            let kit = self.kit;
            self.synth.voices_mut().for_each(|v| v.set_params(kit));
        }
    }
}

// ---------------------------------------------------------------------------
// 描述表
// ---------------------------------------------------------------------------

/// 音符的音高约定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteConvention {
    /// 鼓组：pitch 是 GM 鼓键（36=底鼓, 38=军鼓, 42=闭镲…）。
    GmDrums,
    /// 音阶乐器：pitch 是 MIDI 音高（60=中央C）。
    Pitched,
}

/// 一件内置乐器的描述。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstrumentInfo {
    /// `instrument` 字段的值。
    pub name: String,
    /// 类别：drums / synth / poly / guitar / bass / organ / mallet / strings / wind / choir。
    pub family: String,
    /// 音高约定。
    pub notes: NoteConvention,
    /// 推荐音域（MIDI 音高，含边界）。超出也能发声，但可能不自然。
    pub range: (u8, u8),
    /// 最大同时发声数。1 表示单音（新音符会接管旧音符）。
    pub polyphony: usize,
    /// 音色与用途说明。
    pub description: String,
    /// 可调参数（`instrument_params` 的键）及该乐器当前取值。列表接口里省略，详情接口里给出。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ParamInfo>,
    /// 补充说明（如鼓组按鼓件设置参数的写法、支持的鼓键）。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub params_note: String,
}

/// 一件乐器的音色：manguebyte 的参数结构 + 复音数。先应用 `instrument_params`，再实例化。
#[derive(Clone)]
enum Patch {
    Drums(DrumKit),
    /// 音色库里的一套打击乐（`yinse:kit/<名>`，见 [`crate::kit`]）；这一套没有的键交给后面那套内置鼓组。
    Kit(crate::kit::KitPatch, Option<DrumKit>),
    /// 音色库里拖长音的乐器（`yinse:blow/…`，见 [`crate::held`]）。
    Held(&'static crate::held::HeldTable, crate::held::HeldParams),
    Poly(PolySynthParams),
    Fm(FmParams),
    String(StringParams, usize),
    Electric(crate::electric::ElectricParams, usize),
    Accordion(crate::accordion::AccordionParams),
    Zither(crate::zither::ZitherParams),
    Dizi(crate::chinese::DiziParams),
    Erhu(BowedParams),
    Singer(crate::singer::SingerParams),
    Acid(AcidParams),
    Organ(OrganParams),
    Mallet(MalletParams, usize),
    Bowed(BowedParams, usize),
    Wind(WindParams, usize),
    Choir(ChoirParams, usize),
    Sfz(std::path::PathBuf, crate::sfz::Options),
    /// 歌声音源（`ysvocal:<目录>`，见 [`crate::ysvocal`]）：按歌词拼接录音。
    Ysvocal(std::path::PathBuf, crate::ysvocal::YsvocalParams),
    /// 训练出来的歌手（`yssinger:<歌手>`，见 [`crate::yssinger`]）：整条轨一次唱完，当整轨的干声铺进去，不走逐音演奏。
    YsSinger(crate::yssinger::Params),
    /// 波表合成器的一件音色（`yinse:wave/…`，见 [`crate::wave`]）。
    YinseSynth(&'static crate::yinse_synth::Instrument, crate::yinse_synth::Params),
    /// 一台机架（`yinse:rack/…`，见 [`crate::rack`]）：几台设备用线连起来。
    Rack(&'static crate::rack::Rack, crate::rack::Params),
    /// 一套切片（`yinse:slice/…`，见 [`crate::slice`]）：一段录音切成一片一片，每片一个键。
    Slice(&'static crate::slice::Loaded, crate::slice::Params),
    /// 一台鼓机（`yinse:drum/…`，见 [`crate::drum_machine`]）：每个鼓件是一小段合成的配方。
    DrumMachine(&'static crate::drum_machine::Loaded, crate::drum_machine::Params),
}

impl Patch {
    /// 在预设音色上覆盖参数。错误信息以参数名（鼓组为鼓件名）开头。
    fn apply(&mut self, params: &InstrumentParams) -> Result<(), String> {
        if params.is_empty() {
            return Ok(());
        }
        match self {
            Patch::Poly(p) => {
                // `patch`：完整音色（见 poly_patch），先套上，再套常用参数；`sound`：音色来源，只作标注。
                let mut rest = params.clone();
                rest.remove("sound");
                if let Some(patch) = rest.remove("patch") {
                    crate::poly_patch::apply(p, &patch)?;
                }
                params::apply(params::POLY, p, &rest)
            }
            Patch::Fm(p) => params::apply(params::FM, p, params),
            Patch::String(p, _) => params::apply(params::STRING, p, params),
            Patch::Electric(p, _) => params::apply(params::ELECTRIC, p, params),
            Patch::Accordion(p) => params::apply(params::ACCORDION, p, params),
            Patch::Zither(p) => params::apply(params::ZITHER, p, params),
            Patch::Dizi(p) => params::apply(params::DIZI, p, params),
            Patch::Erhu(p) => params::apply(params::BOWED, p, params),
            Patch::Singer(p) => params::apply(params::SINGER, p, params),
            Patch::Acid(p) => params::apply(params::ACID, p, params),
            Patch::Organ(p) => params::apply(params::ORGAN, p, params),
            Patch::Mallet(p, _) => params::apply(params::MALLET, p, params),
            Patch::Bowed(p, _) => params::apply(params::BOWED, p, params),
            Patch::Wind(p, _) => params::apply(params::WIND, p, params),
            Patch::Choir(p, _) => params::apply(params::CHOIR, p, params),
            Patch::Kit(kit, fallback) => {
                for (piece, value) in params {
                    match (kit.kit.index(piece), fallback.as_mut()) {
                        (Some(i), _) => {
                            let obj = value.as_object().ok_or_else(|| format!("{piece}: expected an object, e.g. {{ \"tune\": -2 }}"))?;
                            params::apply(params::KIT_PIECE, &mut kit.set[i], obj).map_err(|e| format!("{piece}.{e}"))?;
                        }
                        (None, Some(rest)) => apply_drum_params(rest, &[(piece.clone(), value.clone())].into_iter().collect())?,
                        (None, None) => return Err(format!("unknown piece '{piece}': this kit has {}", kit.kit.pieces_text())),
                    }
                }
                Ok(())
            }
            Patch::Drums(kit) => apply_drum_params(kit, params),
            Patch::Held(_, p) => params::apply(params::HELD, p, params),
            Patch::YinseSynth(inst, p) => p.apply(inst, params),
            Patch::Rack(rack, p) => p.apply(rack, params),
            Patch::Slice(_, p) => p.apply(params),
            Patch::DrumMachine(l, p) => p.apply(l, params),
            Patch::Sfz(_, cc) => {
                *cc = crate::sfz::parse_params(params)?;
                Ok(())
            }
            Patch::Ysvocal(_, p) => p.apply(params),
            Patch::YsSinger(p) => p.apply(params),
        }
    }

    /// 参数规格 + 当前值。
    fn param_info(&self) -> (Vec<ParamInfo>, String) {
        match self {
            Patch::Poly(p) => (
                params::describe(params::POLY, p, &[]),
                "A full sound (oscillators, filters, envelopes, LFOs, modulation matrix) is written with instrument_params \"patch\"; see `muser poly schema` for the structure; \
                 get the full JSON of a sound in the local sound library with `muser poly show <name>`.".into(),
            ),
            Patch::Fm(p) => (params::describe(params::FM, p, params::NEXT_FM), String::new()),
            Patch::String(p, _) => (params::describe(params::STRING, p, params::NEXT_STRING), String::new()),
            Patch::Singer(p) => (
                params::describe(params::SINGER, p, params::NEXT_SINGER),
                "Sings the note's `lyric` (pinyin, e.g. \"ming\", \"yue\"; English spellings approximately). One note at a time: overlapping notes are sung legato and glide. \
                 The initial consonant starts a little before the note so the vowel lands on the beat; -n / -ng close the note.".into(),
            ),
            Patch::Erhu(p) => (params::describe(params::BOWED, p, params::NEXT_BOWED), "One note at a time: a note that overlaps the next slides into it under one bow; a small gap is a new bow.".into()),
            Patch::Dizi(p) => (params::describe(params::DIZI, p, params::NEXT_DIZI), "One note at a time. Overlapping notes are slurred (连奏: the fingers change the note at once, no new tongue stroke); a note with `\"slide\": true` glides from the previous one (滑音); a small gap is a new tongued note (断奏, harder with `articulation`). Ornaments are short notes or `trill` / `half_trill`; `flutter` is 花舌, `accent` 剁音; shape the tone over a phrase by automating `breath` and `embouchure`.".into()),
            Patch::Zither(p) if p.table.is_some() => (
                params::describe(params::ZITHER, p, params::NEXT_ZITHER),
                "Extracted from recordings (`muser yinse extract`): each note's partials, two-stage decay, beating, stereo and attack noise come from the nearest recorded pitches and velocities. \
                 Struck open, no dampers by default (lower `release` to damp); `decay`, `high_decay`, `pluck_position` and the body parameters do not apply.".into(),
            ),
            Patch::Zither(p) if p.profile == &crate::zither::YANGQIN => (
                params::describe(params::ZITHER, p, params::NEXT_ZITHER),
                "Every pitch has its own course of strings, struck open (no pressing, no bends); keep to the pentatonic scale for the traditional sound (e.g. D E F# A B). \
                 There are no dampers: a note rings on after it ends, so `length` only matters for tremolo. Fast runs, alternating octaves and tremolo (轮音, the note's `tremolo`) suit it.".into(),
            ),
            Patch::Zither(p) if p.profile == &crate::zither::GUZHENG => (
                params::describe(params::ZITHER, p, params::NEXT_ZITHER),
                "Tuned to D pentatonic (D E F# A B); write the notes you want: other pitches are pressed (按音) from the string below. \
                 Every note follows its `bend` (按音、滑音, up to +/-24 semitones) and the automatic left-hand vibrato (揉弦) with continuous phase. \
                 Per note, \"technique\": \"harmonic\", \"harmonic\": 2 is a harmonic (泛音); glissandi (刮奏) are fast runs of pentatonic notes; tremolo (摇指) is the note's `tremolo`.".into(),
            ),
            Patch::Zither(p) => (
                params::describe(params::ZITHER, p, params::NEXT_ZITHER),
                "Choose technique: \"open\" (散音), \"pressed\" (按音), or \"harmonic\" (泛音); \"auto\" uses open notes at C2 D2 F2 G2 A2 C3 D3 and pressed notes elsewhere. \
                 Pitch is always the sounding pitch; harmonic=4 touches at one quarter of the string and preserves every fourth mode. \
                 Only pressed notes follow bend curves (up to +/-24 semitones), with continuous phase and hand-motion noise. \
                 Override individual notes with \"technique\": \"harmonic\", \"harmonic\": 2, or choose a track default. \
                 Open notes at other pitches extend the model beyond the seven-string tuning.".into(),
            ),
            Patch::Accordion(p) => (
                params::describe(params::ACCORDION, p, params::NEXT_ACCORDION),
                "Chords and bass in the left hand are plain notes in the low register. Shape phrases with `bellows` automation (louder and brighter together); `velocity` also pushes the bellows a little.".into(),
            ),
            Patch::Electric(p, _) => (
                params::describe(params::ELECTRIC, p, params::NEXT_ELECTRIC),
                "Palm-mute single notes with `\"mute\": true` on the note (depth: `mute`); bends with the note's `bend`. Chords of 3+ notes are strummed (`strum`). \
                 Made for amps: put a `distortion` with `\"cabinet\": \"guitar\"` (or a guitar amp plugin) after it for rock tones.".into(),
            ),
            Patch::Acid(p) => (
                params::describe(params::ACID, p, &[]),
                "Monophonic instrument: when the next note starts before the previous one ends, it glides over in the slide time".into(),
            ),
            Patch::Organ(p) => (params::describe(params::ORGAN, p, &[]), String::new()),
            Patch::Mallet(p, _) => (params::describe(params::MALLET, p, params::NEXT_MALLET), String::new()),
            Patch::Bowed(p, _) => (params::describe(params::BOWED, p, params::NEXT_BOWED), String::new()),
            Patch::Wind(p, _) => (params::describe(params::WIND, p, &[]), String::new()),
            Patch::Choir(p, _) => (params::describe(params::CHOIR, p, &[]), String::new()),
            Patch::Kit(kit, fallback) => {
                let first = &kit.kit.file.pieces[0].name;
                (
                    params::specs(params::KIT_PIECE, params::NEXT_KIT_PIECE),
                    format!(
                        "Set per piece, by name or key: {{ \"{first}\": {{ \"tune\": -2, \"decay\": 1.5 }}, \"{}\": {{ \"level\": 0.8 }} }}; automate as `piece.param` (e.g. \"{first}.tune\"). Pieces: {}{}",
                        kit.kit.file.pieces.last().map_or(0, |p| p.keys[0]),
                        kit.kit.pieces_text(),
                        fallback.as_ref().map_or_else(String::new, |rest| format!(
                            ". Other keys are played by the built-in kit {} (set like any drums.* kit; keys {})",
                            kit.kit.file.fallback.as_ref().map_or("", |f| f.instrument.as_str()),
                            kit_keys(rest)
                        ))
                    ),
                )
            }
            Patch::YinseSynth(inst, _) => (
                Vec::new(),
                crate::yinse_synth::PLAY.iter().chain(crate::yinse_synth::PARAMS.iter()).filter(|p| inst.vector.is_some() || !p.0.starts_with("vector_")).map(|(k, lo, hi, d)| format!("{k} ({lo} – {hi}): {d}")).collect::<Vec<_>>().join("; ")
                    + "; table1 … table4: another wavetable for oscillator 1 … 4 (yinse:wavetable/<owner>/<name> or a wav file)"
                    + &if inst.macro_names().is_empty() { String::new() } else { format!("; macros (0 – 1): {}", inst.macro_names().join(", ")) }
                    + if inst.layers.len() > 1 { "; `2.<name>` reaches one layer only" } else { "" },
            ),
            Patch::DrumMachine(l, _) => (
                Vec::new(),
                format!("per piece: <piece>.tune (semitones), <piece>.decay (a multiple of its own), <piece>.level_db; pieces and keys: {}", l.pieces_text()),
            ),
            Patch::Slice(l, _) => (
                Vec::new(),
                crate::slice::PARAMS.iter().map(|(k, lo, hi, d)| format!("{k} ({lo} – {hi}): {d}")).collect::<Vec<_>>().join("; ")
                    + &format!("; key {} plays slice 1, key {} the whole recording", l.file.first_key, l.file.first_key.saturating_sub(1)),
            ),
            Patch::Rack(rack, _) => (
                Vec::new(),
                format!(
                    "macros (0 – 1): {}; a device's knob: <device>.<parameter> (devices: {})",
                    if rack.macro_names().is_empty() { "none".to_string() } else { rack.macro_names().join(", ") },
                    rack.file.devices.iter().map(|d| format!("{} ({})", d.id, d.kind.name())).collect::<Vec<_>>().join(", ")
                ),
            ),
            Patch::Held(table, p) => (
                params::describe(params::HELD, p, params::NEXT_HELD),
                if table.mono {
                    "Solo instrument, one note at a time: a note that starts before the last one ends is slurred (no new attack, the fingers change the note); a slurred note with `\"slide\": true` glides from the previous one (滑音, time: `slide`). Per note: `flutter` (花舌, flutter tongue), `trill` / `half_trill` (颤音), `scoop` / `fall`, `bend` (up to 2 semitones), `accent`.".into()
                } else {
                    "Per note: `flutter` (flutter tongue / tremolo of the tone), `trill` / `half_trill`, `scoop` / `fall`, `accent`.".into()
                },
            ),
            Patch::Drums(kit) => (
                params::specs(params::PIECE, params::NEXT_PIECE),
                format!(
                    "Set per drum piece: {{ \"kick\": {{ \"tune\": -2, \"decay\": 1.5 }}, \"38\": {{ \"snap\": 0.8 }} }}. \
                     Keys can be a GM drum key number or an alias (kick snare clap closed_hat open_hat crash ride tom_low tom_mid tom_high ...). \
                     Drum keys supported by this kit: {}",
                    kit_keys(kit)
                ),
            ),
            Patch::Sfz(path, _) => (Vec::new(), sfz_controls_note(path)),
            Patch::Ysvocal(..) => (
                Vec::new(),
                crate::ysvocal::PARAMS.iter().map(|(k, lo, hi, d)| format!("{k} ({lo} – {hi}): {d}")).collect::<Vec<_>>().join("; "),
            ),
            Patch::YsSinger(..) => (
                Vec::new(),
                crate::yssinger::PARAMS.iter().map(|(k, lo, hi, d)| format!("{k} ({lo} – {hi}): {d}")).collect::<Vec<_>>().join("; "),
            ),
        }
    }

    /// 生成可演奏的乐器。
    fn instantiate(self) -> Result<TrackInstrument, String> {
        Ok(match self {
            Patch::Kit(kit, fallback) => {
                let rest = fallback.map(|k| Box::new(DrumsTunable { synth: Synth::new(DrumKitVoice::voices(24, k)), kit: k }) as Box<dyn Playable>);
                TrackInstrument::new(crate::kit::KitInstrument::new(&kit, rest), 9)
            }
            Patch::Drums(kit) => TrackInstrument::new(DrumsTunable { synth: Synth::new(DrumKitVoice::voices(24, kit)), kit }, 9),
            Patch::Held(table, p) => TrackInstrument::new(crate::held::Held::new(table, p), 0),
            Patch::YinseSynth(inst, p) => TrackInstrument::new(crate::yinse_synth::Layered::new(inst, p), 0),
            Patch::Rack(rack, p) => TrackInstrument::new(crate::rack::Playing::new(rack, &p), 0),
            Patch::Slice(l, p) => TrackInstrument::new(crate::slice::Slicer::new(l, p), 0),
            Patch::DrumMachine(l, p) => TrackInstrument::new(crate::drum_machine::Machine::new(l, p), 9),
            Patch::Poly(p) => tunable(Synth::with_voices(16, move || PolySynthVoice::new(p)), p, params::POLY, |v, p| v.set_params(p)),
            Patch::Fm(p) => tunable(Synth::with_voices(16, move || FmVoice::new(p)), p, params::FM, |v, p| v.set_params(p)),
            Patch::String(p, n) => tunable(Synth::with_voices(n, move || PluckedString::new(p)), p, params::STRING, |v, p| v.set_params(p)),
            Patch::Electric(p, n) => TrackInstrument::new(crate::electric::Electric::new(p, n), 0),
            Patch::Zither(p) => TrackInstrument::new(crate::zither::Zither::new(p), 0),
            Patch::Dizi(p) => TrackInstrument::new(crate::chinese::Dizi::new(p), 0),
            Patch::Erhu(p) => TrackInstrument::new(crate::chinese::Erhu::new(p), 0),
            Patch::Singer(p) => TrackInstrument::new(Singer::new(p), 0),
            Patch::Accordion(p) => {
                tunable(Synth::with_voices(16, move || crate::accordion::AccordionVoice::new(p)), p, params::ACCORDION, |v, p| v.set_params(p))
            }
            Patch::Acid(p) => {
                let mut s = Synth::with_voices(1, move || AcidVoice::new(p));
                s.set_legato(true);
                tunable(s, p, params::ACID, |v, p| v.set_params(p))
            }
            Patch::Organ(p) => tunable(Synth::new(OrganVoice::voices(16, p)), p, params::ORGAN, |v, p| v.set_params(p)),
            Patch::Mallet(p, n) => tunable(Synth::with_voices(n, move || MalletVoice::new(p)), p, params::MALLET, |v, p| v.set_params(p)),
            Patch::Bowed(p, n) => {
                let mut s = Synth::with_voices(n, move || BowedString::new(p));
                // 单音的拉弦乐器（二胡）：连着的音是一弓里的换指，按 portamento 滑过去。
                s.set_legato(n == 1);
                tunable(s, p, params::BOWED, |v, p| v.set_params(p))
            }
            Patch::Wind(p, n) => {
                let mut s = Synth::with_voices(n, move || WindVoice::new(p));
                // 单音的吹管（箫）：连着的音一口气吹下来，按 portamento 滑过去。
                s.set_legato(n == 1);
                tunable(s, p, params::WIND, |v, p| v.set_params(p))
            }
            Patch::Choir(p, n) => tunable(Synth::with_voices(n, move || ChoirVoice::new(p)), p, params::CHOIR, |v, p| v.set_params(p)),
            Patch::Sfz(path, cc) => sfz_instrument(&path, &cc)?,
            Patch::Ysvocal(path, p) => TrackInstrument::new(crate::ysvocal::Ysvocal::new(crate::ysvocal::load(&path)?, p), 0),
            Patch::YsSinger(..) => {
                return Err("a yssinger track is sung as a whole and cannot be played note by note (live mode and auditions do not support it)".into())
            }
        })
    }
}

/// 搬到 muser-yinse 音色库里去的内置乐器：旧名字 → 现在的写法。
pub fn moved_to_library(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "yinse.strike.luogu" | "luogu" => Some("yinse:kit/cloudbeer/jingju-luogu"),
        "yinse.strike.drums" => Some("yinse:kit/cloudbeer/acoustic-drums"),
        _ => None,
    }
}

/// 鼓组乐器（`drums.*`）有哪些鼓键；不是鼓组时为 `None`。
pub fn drum_kit_keys(name: &str) -> Option<Vec<u8>> {
    match lookup(name)?.1 {
        Patch::Drums(kit) => Some(kit.keys().collect()),
        Patch::DrumMachine(l, _) => Some(l.keys()),
        Patch::Kit(kit, fallback) => {
            let mut keys = kit.kit.keys();
            keys.extend(fallback.iter().flat_map(DrumKit::keys).filter(|k| !kit.kit.keys().contains(k)));
            keys.sort_unstable();
            Some(keys)
        }
        _ => None,
    }
}

fn apply_drum_params(kit: &mut DrumKit, params: &InstrumentParams) -> Result<(), String> {
    for (piece, value) in params {
        let key = params::piece_key(piece).ok_or_else(|| {
            format!(
                "unknown drum piece '{piece}': use a GM drum key number or an alias ({})",
                params::PIECE_ALIASES.iter().map(|(a, _)| *a).collect::<Vec<_>>().join(" ")
            )
        })?;
        let mut p = *kit.piece(key).ok_or_else(|| format!("this kit has no drum key {key} ({piece}), supported: {}", kit_keys(kit)))?;
        let obj = value.as_object().ok_or_else(|| format!("{piece}: expected an object, e.g. {{ \"tune\": -2 }}"))?;
        params::apply(params::PIECE, &mut p, obj).map_err(|e| format!("{piece}.{e}"))?;
        kit.set(key, Some(p));
    }
    Ok(())
}

fn kit_keys(kit: &DrumKit) -> String {
    kit.keys().map(|k| k.to_string()).collect::<Vec<_>>().join(",")
}

/// SFZ 采样器乐器（内置，manguebyte-sampler）。
/// `muser instruments sfz:…` 的说明：列出 .sfz 声明的控制器。
fn sfz_controls_note(path: &std::path::Path) -> String {
    let base =
        "The sound is defined by the .sfz file. Set controller values with instrument_params \"cc\" (applied at load), e.g. { \"cc\": { \"105\": 127 } }.";
    let mut out = base.to_string();
    if let Ok(c) = crate::sfz::read_controls(path) {
        if !c.is_empty() {
            let list: Vec<String> =
                c.iter().map(|(n, (label, v))| format!("cc{n}{} = {v}", if label.is_empty() { String::new() } else { format!(" ({label})") })).collect();
            out.push_str(&format!("This sound declares these controllers (default values): {}.", list.join(", ")));
        }
    }
    if let Ok((sw, def)) = crate::sfz::read_keyswitches(path) {
        if !sw.is_empty() {
            let list: Vec<String> = sw.iter().map(|(n, l)| if l.is_empty() { n.to_string() } else { format!("{n} ({l})") }).collect();
            out.push_str(&format!(
                "Keyswitch articulations (choose with instrument_params \"keyswitch\", default {}): {}.",
                def.map_or("the first".to_string(), |d| d.to_string()),
                list.join(", ")
            ));
        }
    }
    out
}

fn sfz_instrument(path: &std::path::Path, cc: &crate::sfz::Options) -> Result<TrackInstrument, String> {
    use manguebyte::sampler::Sampler;
    let loaded = crate::sfz::load_shared(path, cc)?;
    // 刚加载（不是共用已有的）时提示一次。
    if !loaded.warnings.is_empty() && std::sync::Arc::strong_count(&loaded) == 1 {
        eprintln!(
            "[muser] sfz '{}': opcodes not supported by the sampler (ignored): {}. The sound may differ slightly from the original design",
            path.display(),
            crate::sfz::summary(&loaded.warnings)
        );
    }
    let (mut sampler, loader) = Sampler::with_instrument(loaded.instrument.clone(), SFZ_VOICES);
    // 工程里给的控制器值：上游采样器按它实时调制（`<opcode>_onccN`）。
    for (&n, &v) in &loaded.cc {
        sampler.set_controller(u16::from(n), f32::from(v) / 127.0, 0);
    }
    Ok(TrackInstrument::new(SfzSampler { sampler, _loader: loader, _shared: loaded }, 0))
}

/// 完整的 SFZ 采样器：自己管理复音、按住的键与踏板，所以 `trigger=first` / `legato`（连奏：
/// 前一个键还按着时换用连奏采样）、`release` 等触发方式按 .sfz 的设计工作。
struct SfzSampler {
    sampler: manguebyte::sampler::Sampler<f32>,
    /// 采样器的加载端，需与采样器同生命周期。
    _loader: manguebyte::sampler::SamplerLoader,
    /// 共用的音色：用着就留在池里。
    _shared: std::sync::Arc<crate::sfz::Loaded>,
}

impl Playable for SfzSampler {
    fn prepare(&mut self, spec: &ProcessSpec) {
        Processor::prepare(&mut self.sampler, spec);
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, _accent: bool) {
        self.sampler.note_on(note, velocity);
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        self.sampler.note_off(note, velocity);
    }
    fn midi(&mut self, message: MidiMessage) {
        self.sampler.handle_event(&midi_event(message));
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        // 流式读的采样：先等磁盘读够（渲染比实时快；不等就会断音），结果与整个读进内存一样。
        // 渲染与播放都在自己的线程里算，不在声卡回调里，可以等。
        self._shared.instrument.wait_for_streams(std::time::Duration::from_secs(10));
        Processor::process(&mut self.sampler, buffer);
    }
    fn set_tuning(&mut self, tuning: &manguebyte::dsp::Tuning) {
        self.sampler.set_tuning(tuning);
    }
}

/// 同时发声的区域数（一个音可能叠几层区域，连奏时前一个音还在淡出）。
const SFZ_VOICES: usize = 64;

/// 内置（非 poly 预设）乐器条目。
struct Builtin {
    name: &'static str,
    aliases: &'static [&'static str],
    family: &'static str,
    drums: bool,
    range: (u8, u8),
    polyphony: usize,
    description: &'static str,
    patch: fn() -> Patch,
}

const DRUM_RANGE: (u8, u8) = (35, 81);

macro_rules! b {
    ($name:expr, [$($alias:expr),*], $family:expr, $drums:expr, $range:expr, $poly:expr, $desc:expr, $patch:expr) => {
        Builtin {
            name: $name,
            aliases: &[$($alias),*],
            family: $family,
            drums: $drums,
            range: $range,
            polyphony: $poly,
            description: $desc,
            patch: $patch,
        }
    };
}

static BUILTINS: &[Builtin] = &[
    // —— 鼓组 ——
    b!("drums.808", ["808"], "drums", true, DRUM_RANGE, 24, "TR-808 style: long-tail low kick, crisp clap; hip-hop / trap / electronic", || Patch::Drums(DrumKit::style_808())),
    b!("drums.909", ["909"], "drums", true, DRUM_RANGE, 24, "TR-909 style: punchy kick and cymbals; house / techno", || Patch::Drums(DrumKit::style_909())),
    b!("drums.606", ["606"], "drums", true, DRUM_RANGE, 24, "TR-606 style: light and crisp; acid / electro", || Patch::Drums(DrumKit::style_606())),
    b!("drums.cr78", ["cr78"], "drums", true, DRUM_RANGE, 24, "CR-78 style: soft and vintage, with shaker, cowbell and bongos", || Patch::Drums(DrumKit::style_cr78())),
    b!("drums.acoustic", ["acoustic"], "drums", true, DRUM_RANGE, 24, "Acoustic drum kit (physical modeling); pop / rock / jazz", || Patch::Drums(DrumKit::acoustic())),
    b!("drums.trap", ["trap"], "drums", true, DRUM_RANGE, 24, "trap kit: heavy kick, crisp snare and clap; suited to rapid closed-hat rolls", || Patch::Drums(DrumKit::trap())),
    b!("drums.techno", ["techno"], "drums", true, DRUM_RANGE, 24, "techno kit: kick with a rumbling tail, hard clap", || Patch::Drums(DrumKit::techno())),
    b!("drums.house", ["house"], "drums", true, DRUM_RANGE, 24, "house kit: four-on-the-floor kick, clap, shaker, congas", || Patch::Drums(DrumKit::house())),
    b!("drums.dnb", ["dnb", "drums.drum_and_bass"], "drums", true, DRUM_RANGE, 24, "drum & bass kit: tight snare and deep kick", || Patch::Drums(DrumKit::drum_and_bass())),
    b!("drums.lofi", ["lofi", "drums.lo_fi"], "drums", true, DRUM_RANGE, 24, "lo-fi kit: soft, dark, with a 12-bit sampled texture", || Patch::Drums(DrumKit::lo_fi())),
    // —— 通用合成器 ——
    b!("synth.poly", ["poly", "synth"], "synth", false, (36, 96), 16, "Initial sound of the polyphonic synth (fairly plain). For a specific sound use the poly.* presets", || Patch::Poly(PolySynthParams::default())),
    b!("synth.fm", ["fm"], "synth", false, (24, 96), 16, "Default sound of the four-operator FM synth; electronic and metallic, can be used for bass", || Patch::Fm(FmParams::default())),
    // —— 吉他 / 贝斯（物理建模拨弦）——
    b!("guitar.nylon", [], "guitar", false, (40, 84), 8, "Nylon-string classical guitar: warm and soft; suited to arpeggios, Latin, folk", || Patch::String(StringParams::nylon_guitar(), 8)),
    b!("guitar.steel", [], "guitar", false, (40, 84), 8, "Steel-string folk guitar: bright and crisp; suited to strumming and arpeggios", || Patch::String(StringParams::steel_guitar(), 8)),
    b!("yinse.pluck.electric_guitar", [], "guitar", false, (40, 88), 8, "Electric guitar, humbucker on the bridge pickup: long sustain, thick and biting; made for distortion (rock / metal riffs, power chords, leads). Palm mute per note", || Patch::Electric(crate::electric::ElectricParams::humbucker_bridge(), 8)),
    b!("yinse.pluck.electric_guitar_clean", [], "guitar", false, (40, 88), 8, "Electric guitar, single coil on the neck pickup through a built-in clean amp: clean, glassy and warm; funk, pop, blues and jazz comping, arpeggios", || Patch::Electric(crate::electric::ElectricParams::single_coil_neck(), 8)),
    b!("bass.finger", [], "bass", false, (28, 60), 4, "Fingerstyle electric bass: round and full; the standard bass for pop / funk / R&B", || Patch::String(StringParams::finger_bass(), 4)),
    b!("bass.slap", [], "bass", false, (28, 60), 4, "Slap bass: percussive and punchy; funk / disco", || Patch::String(StringParams::slap_bass(), 4)),
    b!("bass.acid", ["acid"], "bass", false, (24, 60), 1, "TB-303 style acid bass (monophonic, overlapping notes glide); acid house / techno", || Patch::Acid(AcidParams::classic())),
    b!("bass.acid_squelch", [], "bass", false, (24, 60), 1, "acid bass with higher resonance and envelope, a stronger squelch", || Patch::Acid(AcidParams::squelch())),
    b!("bass.acid_square", [], "bass", false, (24, 60), 1, "acid bass, square-wave version, more hollow", || Patch::Acid(AcidParams::square())),
    // —— 歌声（muser 自己的，yinse）——
    b!("yinse.voice.soprano", [], "voice", false, (60, 84), 1, "Singing voice, soprano: sings each note's lyric (pinyin or English) with a formant voice; legato glides, vibrato, slides and breaths", || Patch::Singer(crate::singer::SingerParams::preset(0))),
    b!("yinse.voice.alto", [], "voice", false, (55, 79), 1, "Singing voice, alto: warmer and lower than the soprano", || Patch::Singer(crate::singer::SingerParams::preset(1))),
    b!("yinse.voice.tenor", [], "voice", false, (48, 72), 1, "Singing voice, tenor", || Patch::Singer(crate::singer::SingerParams::preset(2))),
    b!("yinse.voice.bass", [], "voice", false, (40, 64), 1, "Singing voice, bass: deep and dark", || Patch::Singer(crate::singer::SingerParams::preset(3))),
    b!("yinse.voice.child", [], "voice", false, (60, 81), 1, "Singing voice, child: small and bright", || Patch::Singer(crate::singer::SingerParams::preset(4))),
    // —— 中国民族乐器（muser 自己的，yinse）——
    b!("yinse.pluck.pipa", [], "chinese", false, (45, 88), 12, "Pipa (琵琶): pear-shaped lute plucked with picks, four strings A2 D3 E3 A3, crisp and bright with about a second of ring; tremolo (轮指, ~16 a second) with the note's `tremolo`, bends (推拉) on fretted notes with `bend`, harmonics with `technique`", || Patch::Zither(crate::zither::ZitherParams::pipa())),
    b!("yinse.pluck.guqin", [], "chinese", false, (36, 84), 12, "Guqin (古琴): partials measured from a solo recording, with distinct open (散音), stopped (按音) and harmonic (泛音) techniques, sympathetic strings; continuous stopped-string slides (走手音) with `bend`", || Patch::Zither(crate::zither::ZitherParams::default())),
    b!("yinse.pluck.guzheng", [], "chinese", false, (38, 88), 24, "Guzheng (古筝): picked strings with partials measured from a solo recording, sympathetic strings; 21 strings tuned to D pentatonic D2-D6; other pitches are pressed (按音) from the string below; every plucked or pressed note follows bends and the left-hand vibrato (揉弦); harmonics (泛音) with `technique`", || Patch::Zither(crate::zither::ZitherParams::guzheng())),
    b!("yinse.strike.yangqin", [], "chinese", false, (43, 93), 24, "Yangqin (扬琴): hammered dulcimer struck with soft bamboo hammers, a crisp attack and a long, undamped ring; each note a slightly detuned course of strings, the other strings ringing along, in stereo; tremolo (轮音) with the note's `tremolo`", || Patch::Zither(crate::zither::ZitherParams::yangqin())),
    b!("yinse.blow.bangdi", ["yinse.blow.dizi"], "chinese", false, (67, 96), 1, "Bangdi (梆笛), the northern dizi (笛子; also yinse.blow.dizi): high bamboo transverse flute with a buzzing membrane (笛膜), bright and lively, made for tongue techniques (吐音、剁音、花舌、滑音); one note at a time, overlapping notes slur (a note with `slide` glides)", || Patch::Dizi(crate::chinese::DiziParams::dizi())),
    b!("yinse.blow.qudi", [], "chinese", false, (64, 91), 1, "Qudi (曲笛): the southern bamboo flute, larger and lower than the dizi, round, mellow and breathier with a lighter membrane; made for finger ornaments (颤音、叠音、打音) and Kunqu / Jiangnan tunes; one note at a time, overlapping notes slur (a note with `slide` glides)", || Patch::Dizi(crate::chinese::DiziParams::qudi())),
    b!("yinse.blow.hulusi", [], "chinese", false, (67, 81), 1, "Hulusi (葫芦丝): the Dai free-reed gourd pipe of Yunnan, soft, round and reedy like a gentle clarinet, its long notes pulsing in the breath; a drone pipe (`drone`) can sound under the melody; one note at a time, overlapping notes slur (a note with `slide` glides)", || Patch::Dizi(crate::chinese::hulusi())),
    b!("yinse.blow.suona", [], "chinese", false, (67, 95), 1, "Suona (唢呐): the loud double-reed horn with a brass bell, bright and raspy (rounder low, sharper high), a wide vibrato; weddings, festivals, 百鸟朝凤; one note at a time, overlapping notes slur, `scoop` / `fall` slide in from below and drop off the end", || Patch::Dizi(crate::chinese::suona())),
    b!("yinse.blow.suona_big", [], "chinese", false, (55, 84), 1, "Big suona (大唢呐): longer, with a big bell, a fourth or fifth below the suona; thick, rough and full, more low-mids; northern folk bands, weddings and funerals, opera accompaniment", || Patch::Dizi(crate::chinese::suona_big())),
    b!("yinse.blow.haidi", [], "chinese", false, (79, 103), 1, "Haidi (海笛, the small suona): short, with a tiny reed, a fourth to an octave above the suona; shrill, thin and the brightest, for bird calls and ornate high lines", || Patch::Dizi(crate::chinese::haidi())),
    b!("yinse.blow.xiao", [], "chinese", false, (55, 86), 1, "Xiao (箫, 洞箫): end-blown bamboo flute, low, dark and nearly pure, a soft attack; one note at a time, overlapping notes slur (a note with `slide` glides)", || Patch::Dizi(crate::chinese::xiao())),
    b!("yinse.bow.erhu", [], "chinese", false, (62, 96), 1, "Erhu (二胡): two-string fiddle with a python-skin resonator, nasal and singing, wide vibrato; slurred notes (legato clips) slide into each other. One note at a time", || Patch::Erhu(crate::chinese::erhu())),
    // —— 手风琴（muser 自己的，yinse）——
    b!("yinse.blow.accordion", [], "accordion", false, (41, 93), 16, "Accordion, musette register: three middle reeds tuned apart, the shimmering French sound; chanson, waltz musette, folk", || Patch::Accordion(crate::accordion::AccordionParams::musette())),
    b!("yinse.blow.accordion_dry", [], "accordion", false, (41, 93), 16, "Accordion, master register with the reeds nearly in tune: full and dry; tango, folk, polka, accompaniment", || Patch::Accordion(crate::accordion::AccordionParams::dry())),
    b!("yinse.blow.bandoneon", [], "accordion", false, (36, 88), 16, "Bandoneon: low and middle reeds an octave apart, dark and reedy; the tango sound", || Patch::Accordion(crate::accordion::AccordionParams::bandoneon())),
    // —— 风琴 ——
    b!("organ.jazz", [], "organ", false, (36, 96), 16, "Drawbar organ (Hammond style) jazz sound: soft, with percussion overtones", || Patch::Organ(OrganParams::jazz())),
    b!("organ.gospel", [], "organ", false, (36, 96), 16, "Gospel organ: full and bright; suited to chord beds", || Patch::Organ(OrganParams::gospel())),
    b!("organ.full", [], "organ", false, (36, 96), 16, "Full-drawbar organ: the fullest and loudest, rock organ", || Patch::Organ(OrganParams::full())),
    b!("organ.ballad", [], "organ", false, (36, 96), 16, "Ballad organ: soft and round; suited to slow-song beds", || Patch::Organ(OrganParams::ballad())),
    // —— 打击旋律乐器（模态合成）——
    b!("mallet.marimba", ["marimba"], "mallet", false, (45, 96), 12, "Marimba: warm and woody; suited to melodies and arpeggios", || Patch::Mallet(MalletParams::marimba(), 12)),
    b!("mallet.xylophone", ["xylophone"], "mallet", false, (65, 108), 12, "Xylophone: bright and short", || Patch::Mallet(MalletParams::xylophone(), 12)),
    b!("mallet.vibraphone", ["vibraphone"], "mallet", false, (53, 89), 12, "Vibraphone: metallic with a long tail; common in jazz and lo-fi", || Patch::Mallet(MalletParams::vibraphone(), 12)),
    b!("mallet.glockenspiel", ["glockenspiel"], "mallet", false, (79, 108), 12, "Glockenspiel: high, clear bell tones", || Patch::Mallet(MalletParams::glockenspiel(), 12)),
    b!("mallet.celesta", ["celesta"], "mallet", false, (60, 108), 12, "Celesta: soft bell tones, dreamy", || Patch::Mallet(MalletParams::celesta(), 12)),
    b!("mallet.kalimba", ["kalimba"], "mallet", false, (60, 88), 12, "Kalimba (thumb piano): crisp and gentle", || Patch::Mallet(MalletParams::kalimba(), 12)),
    b!("mallet.steel_pan", ["steel_pan"], "mallet", false, (60, 84), 12, "Steel pan: metallic Caribbean sound", || Patch::Mallet(MalletParams::steel_pan(), 12)),
    b!("mallet.tubular_bells", ["tubular_bells"], "mallet", false, (60, 77), 8, "Tubular bells: solemn bell tones with a long tail", || Patch::Mallet(MalletParams::tubular_bells(), 8)),
    // —— 弦乐（弓弦波导模型）——
    b!("strings.violin", ["violin"], "strings", false, (55, 100), 8, "Violin (bowed): melody lead", || Patch::Bowed(BowedParams::violin(), 8)),
    b!("strings.viola", ["viola"], "strings", false, (48, 88), 8, "Viola (bowed): darker and thicker than the violin", || Patch::Bowed(BowedParams::viola(), 8)),
    b!("strings.cello", ["cello"], "strings", false, (36, 76), 8, "Cello (bowed): warm and deep", || Patch::Bowed(BowedParams::cello(), 8)),
    b!("strings.contrabass", ["contrabass"], "strings", false, (28, 60), 8, "Double bass (bowed): the string bass voice", || Patch::Bowed(BowedParams::contrabass(), 8)),
    b!("strings.ensemble", ["strings"], "strings", false, (36, 96), 8, "String ensemble: many players together; suited to chord beds and lyrical passages", || Patch::Bowed(BowedParams::string_ensemble(), 8)),
    b!("strings.violin_pizz", [], "strings", false, (55, 100), 8, "Violin pizzicato: short and bouncy", || Patch::Bowed(BowedParams::violin_pizzicato(), 8)),
    b!("strings.cello_pizz", [], "strings", false, (36, 76), 8, "Cello pizzicato", || Patch::Bowed(BowedParams::cello_pizzicato(), 8)),
    b!("strings.contrabass_pizz", [], "strings", false, (28, 60), 8, "Double bass pizzicato: jazz walking bass", || Patch::Bowed(BowedParams::contrabass_pizzicato(), 8)),
    // —— 管乐（波导模型）——
    b!("wind.flute", ["flute"], "wind", false, (60, 96), 4, "Flute: light and clear", || Patch::Wind(WindParams::flute(), 4)),
    b!("wind.clarinet", ["clarinet"], "wind", false, (50, 91), 4, "Clarinet: round and woody", || Patch::Wind(WindParams::clarinet(), 4)),
    b!("wind.sax", ["sax", "wind.saxophone"], "wind", false, (49, 81), 4, "Saxophone: lead for jazz / pop", || Patch::Wind(WindParams::saxophone(), 4)),
    b!("wind.trumpet", ["trumpet"], "wind", false, (54, 82), 4, "Trumpet: bright and piercing", || Patch::Wind(WindParams::trumpet(), 4)),
    b!("wind.trombone", ["trombone"], "wind", false, (40, 72), 4, "Trombone: rich low-mid brass", || Patch::Wind(WindParams::trombone(), 4)),
    // —— 人声（共振峰合成）——
    b!("choir.aah", ["choir"], "choir", false, (48, 79), 8, "Choir 'aah': open and bright; suited to chord beds", || Patch::Choir(ChoirParams::aah_choir(), 8)),
    b!("choir.ooh", [], "choir", false, (48, 79), 8, "Choir 'ooh': soft and dark", || Patch::Choir(ChoirParams::ooh_choir(), 8)),
    b!("choir.solo", ["voice"], "choir", false, (48, 79), 2, "Solo voice (vowel)", || Patch::Choir(ChoirParams::solo_voice(), 2)),
];

/// 把 poly 预设名转成 `poly.` 后缀：小写，非字母数字变 `_`。
pub(crate) fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

/// poly 预设类别的推荐音域。
fn poly_range(category: poly::Category) -> (u8, u8) {
    use poly::Category as C;
    match category {
        C::Bass => (24, 60),
        C::Lead => (48, 96),
        C::Pad => (36, 84),
        C::Pluck => (48, 96),
        C::Keys => (36, 96),
        C::Brass => (40, 84),
        C::Fx => (36, 84),
    }
}

/// 按名称找到内置乐器或 poly 预设的音色（不实例化）。`sfz:` 也在这里处理。
/// 一件"预设"：别的一件乐器加上拧好的参数，存成一件新的（`yinse:preset/<作者>/<名字>`，或者一个文件的路径）。
/// 文件：`{ "format": "muser-yinse-preset", "name": …, "instrument": "<那件乐器>", "params": { … } }`。
pub const PRESET_FORMAT: &str = "muser-yinse-preset";

/// `yinse:` 后面的是不是一件预设；是的话给出它的文件内容。
pub fn preset_of(rel: &str) -> Option<serde_json::Value> {
    if !(rel.starts_with("preset/") || (std::path::Path::new(rel).is_absolute() && rel.ends_with(".yinse.json"))) {
        return None;
    }
    let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(crate::modal::resolve(rel)).ok()?).ok()?;
    (doc["format"] == PRESET_FORMAT).then_some(doc)
}

/// 一件预设说的到底是哪件乐器（预设套预设的一路找下去）；不是预设就是它自己。
pub fn behind_preset(name: &str) -> String {
    let mut now = name.trim().to_string();
    for _ in 0..4 {
        match now.strip_prefix("yinse:").and_then(preset_of).and_then(|d| d["instrument"].as_str().map(str::to_string)) {
            Some(inner) => now = inner,
            None => break,
        }
    }
    now
}

/// 预设的文件什么时候改的（渲染的缓存用）。
pub fn preset_version(rel: &str) -> String {
    let path = crate::modal::resolve(rel);
    std::fs::metadata(&path).ok().map_or_else(|| "missing".into(), |m| format!("{}:{:?}", m.len(), m.modified().ok()))
}

fn lookup(name: &str) -> Option<(InstrumentInfo, Patch)> {
    lookup_at(name, 0)
}

fn lookup_at(name: &str, depth: usize) -> Option<(InstrumentInfo, Patch)> {
    let trimmed = name.trim();
    // 预设：找到它说的那件乐器，把它存的参数先拧上（工程里写的 instrument_params 后拧，盖过它）
    if let Some(doc) = trimmed.strip_prefix("yinse:").and_then(preset_of).filter(|_| depth < 4) {
        let (mut info, mut patch) = lookup_at(doc["instrument"].as_str()?, depth + 1)?;
        let params: InstrumentParams = doc["params"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
        patch.apply(&params).ok()?;
        info.name = trimmed.to_string();
        if let Some(d) = doc["description"].as_str().filter(|d| !d.is_empty()) {
            info.description = d.to_string();
        }
        return Some((info, patch));
    }
    if let Some(path) = trimmed.strip_prefix("sfz:") {
        let path = crate::sfz::resolve(path.trim());
        return Some((
            InstrumentInfo {
                name: trimmed.to_string(),
                family: "sfz".into(),
                notes: NoteConvention::Pitched,
                range: (0, 127),
                polyphony: SFZ_VOICES,
                description: format!("SFZ sampler: {}", path.display()),
                params: Vec::new(),
                // 说明要解析整个 SFZ 文件（大音色库要几百毫秒）：只在 describe 里生成（param_info），校验、建乐器时不要。
                params_note: Default::default(),
            },
            Patch::Sfz(path, Default::default()),
        ));
    }
    if let Some(path) = trimmed.strip_prefix("ysvocal:") {
        let path = crate::ysvocal::resolve(path);
        return Some((
            InstrumentInfo {
                name: trimmed.to_string(),
                family: "voice".into(),
                notes: NoteConvention::Pitched,
                range: (36, 96),
                polyphony: 1,
                description: format!("ysvocal voicebank: sings each note's lyric from the recordings in {}", path.display()),
                params: Vec::new(),
                params_note: String::new(),
            },
            Patch::Ysvocal(path, Default::default()),
        ));
    }
    if let Some(spec) = trimmed.strip_prefix("yssinger:") {
        let path = crate::yssinger::resolve(spec);
        return Some((
            InstrumentInfo {
                name: trimmed.to_string(),
                family: "voice".into(),
                notes: NoteConvention::Pitched,
                range: (43, 72),
                polyphony: 1,
                description: format!(
                    "yssinger: a singer trained with muser-singer from chanted lyrics ({}); sings each note's pinyin lyric, the whole track at once",
                    path.display()
                ),
                params: Vec::new(),
                params_note: String::new(),
            },
            Patch::YsSinger(Default::default()),
        ));
    }
    if let Some(path) = trimmed.strip_prefix("yinse:").filter(|p| crate::kit::is_kit(p)) {
        let kit = crate::kit::load(path).ok()?;
        let fallback = match &kit.file.fallback {
            Some(f) => match lookup(&f.instrument)? {
                (_, Patch::Drums(mut rest)) => {
                    apply_drum_params(&mut rest, &f.params).ok()?;
                    Some(rest)
                }
                _ => return None,
            },
            None => None,
        };
        let mut keys = kit.keys();
        keys.extend(fallback.iter().flat_map(DrumKit::keys));
        return Some((
            InstrumentInfo {
                name: trimmed.to_string(),
                family: "drums".into(),
                notes: NoteConvention::GmDrums,
                range: (keys.iter().copied().min().unwrap_or(35), keys.iter().copied().max().unwrap_or(81)),
                polyphony: 48,
                description: format!("{} (yinse kit, {} pieces: {})", kit.file.name, kit.file.pieces.len(), kit.path.display()),
                params: Vec::new(),
                params_note: String::new(),
            },
            Patch::Kit(crate::kit::KitPatch::new(kit), fallback),
        ));
    }
    if let Some(path) = trimmed.strip_prefix("yinse:").filter(|p| crate::yinse_synth::is_synth(p)) {
        let inst = crate::yinse_synth::load(path).ok()?;
        return Some((
            InstrumentInfo {
                name: trimmed.to_string(),
                family: "yinse".into(),
                notes: NoteConvention::Pitched,
                range: inst.range.unwrap_or((12, 108)),
                polyphony: inst.polyphony(),
                description: format!(
                    "{}{} (yinse synth: {}: {})",
                    inst.name,
                    if inst.description.is_empty() { String::new() } else { format!(": {}", inst.description) },
                    inst.summary(),
                    inst.path.display()
                ),
                params: Vec::new(),
                params_note: String::new(),
            },
            Patch::YinseSynth(inst, crate::yinse_synth::Params::of(inst)),
        ));
    }
    if let Some(path) = trimmed.strip_prefix("yinse:").filter(|p| crate::drum_machine::is_drum(p)) {
        let l = crate::drum_machine::load(path).ok()?;
        let keys = l.keys();
        return Some((
            InstrumentInfo {
                name: trimmed.to_string(),
                family: "drums".into(),
                notes: NoteConvention::GmDrums,
                range: (keys.first().copied().unwrap_or(35), keys.last().copied().unwrap_or(81)),
                polyphony: 48,
                description: format!(
                    "{}{} (yinse drum machine, {} pieces: {})",
                    l.file.name,
                    if l.file.description.is_empty() { String::new() } else { format!(": {}", l.file.description) },
                    l.file.pieces.len(),
                    l.path.display()
                ),
                params: Vec::new(),
                params_note: String::new(),
            },
            Patch::DrumMachine(l, crate::drum_machine::Params::default()),
        ));
    }
    if let Some(path) = trimmed.strip_prefix("yinse:").filter(|p| crate::slice::is_slice(p)) {
        let l = crate::slice::load(path).ok()?;
        return Some((
            InstrumentInfo {
                name: trimmed.to_string(),
                family: "yinse".into(),
                notes: NoteConvention::Pitched,
                range: l.range(),
                polyphony: 32,
                description: format!(
                    "{}{} ({}: {})",
                    l.file.name,
                    if l.file.description.is_empty() { String::new() } else { format!(": {}", l.file.description) },
                    l.summary(),
                    l.path.display()
                ),
                params: Vec::new(),
                params_note: String::new(),
            },
            Patch::Slice(l, crate::slice::Params::default()),
        ));
    }
    if let Some(path) = trimmed.strip_prefix("yinse:").filter(|p| crate::rack::is_rack(p)) {
        let rack = crate::rack::load(path).ok()?;
        return Some((
            InstrumentInfo {
                name: trimmed.to_string(),
                family: "yinse".into(),
                notes: NoteConvention::Pitched,
                range: rack.file.range.unwrap_or((12, 108)),
                polyphony: rack.polyphony(),
                description: format!(
                    "{}{} ({}: {})",
                    rack.file.name,
                    if rack.file.description.is_empty() { String::new() } else { format!(": {}", rack.file.description) },
                    rack.summary(),
                    rack.path.display()
                ),
                params: Vec::new(),
                params_note: String::new(),
            },
            Patch::Rack(rack, crate::rack::Params::default()),
        ));
    }
    if let Some(path) = trimmed.strip_prefix("yinse:").filter(|p| crate::held::is_held(p)) {
        let table = crate::held::load(path).ok()?;
        let (lo, hi) = table.range();
        return Some((
            InstrumentInfo {
                name: trimmed.to_string(),
                family: "yinse".into(),
                notes: NoteConvention::Pitched,
                range: ((lo - 3.0).max(0.0).round() as u8, (hi + 5.0).min(127.0).round() as u8),
                polyphony: crate::held::Held::voices(table),
                description: format!(
                    "{} (yinse held instrument: {} pitches, {} dynamic layers: {})",
                    table.name,
                    table.notes.len(),
                    table.notes[0].layers.len(),
                    crate::modal::resolve(path).display()
                ),
                params: Vec::new(),
                params_note: String::new(),
            },
            Patch::Held(table, crate::held::HeldParams::of(table)),
        ));
    }
    if let Some(path) = trimmed.strip_prefix("yinse:") {
        let (table, profile) = crate::modal::load(path).ok()?;
        let (lo, hi) = table.range();
        return Some((
            InstrumentInfo {
                name: trimmed.to_string(),
                family: "yinse".into(),
                notes: NoteConvention::Pitched,
                range: ((lo - 3.0).max(0.0).round() as u8, (hi + 3.0).min(127.0).round() as u8),
                polyphony: profile.voices(),
                description: format!(
                    "{} (yinse modal instrument extracted from {} recordings: {}); articulations: {}",
                    table.name,
                    table.notes.len(),
                    crate::modal::resolve(path).display(),
                    Some(table.articulations().join(", ")).filter(|a| !a.is_empty()).unwrap_or_else(|| "none".into())
                ),
                params: Vec::new(),
                params_note: String::new(),
            },
            Patch::Zither(crate::zither::ZitherParams::from_table(table, profile)),
        ));
    }
    let key = trimmed.to_ascii_lowercase();
    if let Some(b) = BUILTINS.iter().find(|b| b.name == key || b.aliases.contains(&key.as_str())) {
        return Some((builtin_info(b), (b.patch)()));
    }
    let suffix = key.strip_prefix("poly.")?;
    let preset = poly::PRESETS.iter().find(|p| slug(p.name) == suffix)?;
    Some((preset_info(preset), Patch::Poly(preset.params)))
}

fn builtin_info(b: &Builtin) -> InstrumentInfo {
    InstrumentInfo {
        name: b.name.to_string(),
        family: b.family.to_string(),
        notes: if b.drums { NoteConvention::GmDrums } else { NoteConvention::Pitched },
        range: b.range,
        polyphony: b.polyphony,
        description: b.description.to_string(),
        params: Vec::new(),
        params_note: String::new(),
    }
}

fn preset_info(preset: &poly::Preset) -> InstrumentInfo {
    InstrumentInfo {
        name: format!("poly.{}", slug(preset.name)),
        family: format!("poly/{}", preset.category.name()),
        notes: NoteConvention::Pitched,
        range: poly_range(preset.category),
        polyphony: 16,
        description: format!("{}：{}", preset.name, preset.description),
        params: Vec::new(),
        params_note: String::new(),
    }
}

/// 所有内置乐器（含 68 个 poly 预设）的描述，不含参数详情。
pub fn catalog() -> Vec<InstrumentInfo> {
    BUILTINS.iter().map(builtin_info).chain(poly::PRESETS.iter().map(preset_info)).collect()
}

/// 按名称查描述（大小写不敏感，支持别名），含可调参数及当前取值。插件乐器返回 `None`。
pub fn describe(name: &str) -> Option<InstrumentInfo> {
    let (mut info, patch) = lookup(name)?;
    let (params, note) = patch.param_info();
    info.params = params;
    info.params_note = note;
    Some(info)
}

/// 所有可用的内置乐器名（用于错误提示与文档）。另有 `plugin:路径`、`sfz:路径`。
pub fn available() -> Vec<String> {
    catalog().into_iter().map(|i| i.name).collect()
}

/// 不实例化乐器、不加载插件或采样，检查乐器名与 `instrument_params`。
/// `plugin:` 只检查语法；`sfz:` 检查文件存在。
/// `@label`（给人和 agent 看的音色名，见 muser view 的音色面板）对任何乐器都只是注释。
/// 去掉 muser 自己用、乐器不认识的键：`@label`（显示名）、`@consonants`（唱音节时辅音的音量，见 lyric.rs）、
/// `@bend`（`"track"`：弯音都发在音轨自己的通道上，见 render.rs）。
fn without_label(params: &InstrumentParams) -> std::borrow::Cow<'_, InstrumentParams> {
    // `@arp`：false = 这件乐器自己带的琶音器先不走（演奏的页面上由那里的开关管，见 resolve_for）
    const OURS: [&str; 4] = ["@label", "@consonants", "@bend", "@arp"];
    if OURS.iter().any(|k| params.contains_key(*k)) {
        let mut p = params.clone();
        OURS.iter().for_each(|k| {
            p.remove(*k);
        });
        std::borrow::Cow::Owned(p)
    } else {
        std::borrow::Cow::Borrowed(params)
    }
}

pub fn check(name: &str, params: &InstrumentParams) -> Result<(), InstrumentError> {
    let params = &*without_label(params);
    let trimmed = name.trim();
    // 音频音轨：没有乐器，声音来自 clip 上的音频文件（crate::audio）。
    if trimmed == muser_core::audio::INSTRUMENT {
        return match params.is_empty() {
            true => Ok(()),
            false => Err(InstrumentError::Param {
                detail: "an audio track has no instrument parameters (set volume with gain_db or the clip's audio.gain_db)".into(),
            }),
        };
    }
    if let Some(rest) = trimmed.strip_prefix("plugin:") {
        if rest.trim().is_empty() {
            return Err(InstrumentError::PluginLoad { path: String::new(), detail: "missing plugin path after plugin:".into() });
        }
        let (path, id) = crate::plugin::split_spec(rest);
        return crate::plugin::check_params(path, id, params).map_err(|detail| InstrumentError::Param { detail });
    }
    // 预设：查它说的那件乐器，参数是它存的再叠上这里给的
    if let Some(doc) = trimmed.strip_prefix("yinse:").and_then(preset_of) {
        let mut merged: InstrumentParams = doc["params"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
        merged.extend(params.iter().map(|(k, v)| (k.clone(), v.clone())));
        let inner = doc["instrument"].as_str().unwrap_or("").to_string();
        if behind_preset(&inner).strip_prefix("yinse:").and_then(preset_of).is_some() {
            return Err(InstrumentError::Load { detail: format!("'{trimmed}': presets nested too deep") });
        }
        return check(&inner, &merged);
    }
    if let Some(path) = trimmed.strip_prefix("yinse:") {
        if crate::kit::is_kit(path) {
            let kit = crate::kit::load(path).map_err(|detail| InstrumentError::Load { detail })?;
            if let Some(f) = kit.file.fallback.as_ref().filter(|f| !matches!(lookup(&f.instrument), Some((_, Patch::Drums(_))))) {
                return Err(InstrumentError::Load {
                    detail: format!("'{}': fallback '{}' is not a built-in drum kit (drums.*)", kit.path.display(), f.instrument),
                });
            }
        } else if crate::drum_machine::is_drum(path) {
            crate::drum_machine::load(path).map_err(|detail| InstrumentError::Load { detail })?;
        } else if crate::slice::is_slice(path) {
            crate::slice::load(path).map_err(|detail| InstrumentError::Load { detail })?;
        } else if crate::rack::is_rack(path) {
            crate::rack::load(path).map_err(|detail| InstrumentError::Load { detail })?;
        } else if crate::yinse_synth::is_synth(path) {
            crate::yinse_synth::load(path).map_err(|detail| InstrumentError::Load { detail })?;
        } else if crate::held::is_held(path) {
            crate::held::load(path).map_err(|detail| InstrumentError::Load { detail })?;
        } else {
            crate::modal::load(path).map_err(|detail| InstrumentError::Load { detail })?;
        }
    }
    if let Some(path) = trimmed.strip_prefix("ysvocal:") {
        crate::ysvocal::load(&crate::ysvocal::resolve(path)).map_err(|detail| InstrumentError::Load { detail })?;
    }
    if let Some(spec) = trimmed.strip_prefix("yssinger:") {
        crate::yssinger::load(&crate::yssinger::resolve(spec)).map_err(|detail| InstrumentError::Load { detail })?;
    }
    if let Some(new) = moved_to_library(trimmed) {
        let short = new.trim_start_matches("yinse:");
        return Err(InstrumentError::Load {
            detail: format!("'{trimmed}' moved to the muser-yinse library: write \"{new}\" and install it with `muser yinse install {short}` (`muser migrate --from 0.6.0` renames it in a project)"),
        });
    }
    let (_, mut patch) = lookup(trimmed).ok_or_else(|| InstrumentError::Unknown { name: name.to_string() })?;
    if let Patch::Sfz(path, _) = &patch {
        if !path.is_file() {
            let hint = if path.is_relative() {
                "(relative paths are searched in the sound library directories of MUSER_SFZ_PATH and two levels of subdirectories)"
            } else {
                ""
            };
            return Err(InstrumentError::Load { detail: format!("cannot find SFZ file '{}'{hint}", path.display()) });
        }
    }
    patch.apply(params).map_err(|detail| InstrumentError::Param { detail })
}

/// 自动化目标参数的规格、行为与静态值（已应用 `instrument_params`）。
pub(crate) fn automation_param(
    name: &str,
    instrument_params: &InstrumentParams,
    param: &str,
) -> Result<(params::InstParamSpec, params::Automatable, f64), String> {
    let trimmed = name.trim();
    if trimmed == muser_core::audio::INSTRUMENT {
        return Err("an audio track has no instrument parameters to automate (use target gain_db for volume)".into());
    }
    if trimmed.starts_with("sfz:") {
        return Err("parameter automation for sfz instruments is not supported yet".into());
    }
    if trimmed.starts_with("plugin:") {
        return Err("internal error: plugin parameter automation must go through automate::plugin_rule".into());
    }
    let (_, mut patch) = lookup(trimmed).ok_or_else(|| format!("unknown instrument '{name}'"))?;
    patch.apply(instrument_params)?;

    fn find<P>(defs: &[params::ParamDef<P>], p: &P, param: &str, next: &[&str]) -> Result<(params::InstParamSpec, params::Automatable, f64), String> {
        let list = || defs.iter().filter(|d| params::automatable(&d.spec, next) != params::Automatable::No).map(|d| d.spec.name).collect::<Vec<_>>().join(", ");
        let d = defs.iter().find(|d| d.spec.name == param).ok_or_else(|| format!("unknown parameter '{param}', automatable: {}", list()))?;
        let a = params::automatable(&d.spec, next);
        if a == params::Automatable::No {
            return Err(format!("parameter '{param}' cannot be automated (switches, choices, integers); automatable: {}", list()));
        }
        let base = (d.get)(p).as_f64().ok_or_else(|| format!("parameter '{param}' has no effect on this sound (no filter enabled)"))?;
        Ok((d.spec, a, base))
    }

    match &patch {
        Patch::Poly(p) => find(params::POLY, p, param, &[]),
        Patch::Fm(p) => find(params::FM, p, param, params::NEXT_FM),
        Patch::String(p, _) => find(params::STRING, p, param, params::NEXT_STRING),
        Patch::Electric(p, _) => find(params::ELECTRIC, p, param, params::NEXT_ELECTRIC),
        Patch::Accordion(p) => find(params::ACCORDION, p, param, params::NEXT_ACCORDION),
        Patch::Zither(p) => find(params::ZITHER, p, param, params::NEXT_ZITHER),
        Patch::Dizi(p) => find(params::DIZI, p, param, params::NEXT_DIZI),
        Patch::Erhu(p) => find(params::BOWED, p, param, params::NEXT_BOWED),
        Patch::Singer(p) => find(params::SINGER, p, param, params::NEXT_SINGER),
        Patch::Acid(p) => find(params::ACID, p, param, &[]),
        Patch::Organ(p) => find(params::ORGAN, p, param, &[]),
        Patch::Mallet(p, _) => find(params::MALLET, p, param, params::NEXT_MALLET),
        Patch::Bowed(p, _) => find(params::BOWED, p, param, params::NEXT_BOWED),
        Patch::Wind(p, _) => find(params::WIND, p, param, &[]),
        Patch::Choir(p, _) => find(params::CHOIR, p, param, &[]),
        Patch::Kit(kit, fallback) => {
            let (piece, field) =
                param.split_once('.').ok_or_else(|| format!("percussion parameters are written as `piece.param`, e.g. \"kick.tune\", got '{param}'"))?;
            match (kit.kit.index(piece), fallback) {
                (Some(i), _) => find(params::KIT_PIECE, &kit.set[i], field, params::NEXT_KIT_PIECE),
                (None, Some(rest)) => {
                    let key = params::piece_key(piece).ok_or_else(|| format!("unknown piece '{piece}'"))?;
                    let p = rest.piece(key).ok_or_else(|| format!("this kit has no drum key {key} ({piece})"))?;
                    find(params::PIECE, p, field, params::NEXT_PIECE)
                }
                (None, None) => Err(format!("unknown piece '{piece}'")),
            }
        }
        Patch::Held(_, p) => find(params::HELD, p, param, params::NEXT_HELD),
        Patch::DrumMachine(l, p) => {
            let (value, min, max) =
                p.value(l, param).ok_or_else(|| format!("unknown parameter '{param}' of this drum machine (<piece>.tune, <piece>.decay, <piece>.level_db)"))?;
            let name: &'static str = Box::leak(param.to_string().into_boxed_str());
            let spec = params::InstParamSpec { name, kind: params::ParamKind::Number { min, max, unit: "", integer: false, names: &[] }, description: "" };
            Ok((spec, params::Automatable::NextNote, value))
        }
        Patch::Slice(_, p) => {
            let (value, min, max) = p.value(param).ok_or_else(|| format!("unknown parameter '{param}' of a slice instrument"))?;
            let name: &'static str = Box::leak(param.to_string().into_boxed_str());
            let spec = params::InstParamSpec { name, kind: params::ParamKind::Number { min, max, unit: "", integer: false, names: &[] }, description: "" };
            Ok((spec, params::Automatable::Live, value))
        }
        Patch::Rack(rack, _) => {
            let (value, min, max) = rack.knob(param).ok_or_else(|| format!("unknown parameter '{param}' of this rack (a macro, or <device>.<parameter>)"))?;
            let name: &'static str = Box::leak(param.to_string().into_boxed_str());
            let spec = params::InstParamSpec { name, kind: params::ParamKind::Number { min, max, unit: "", integer: false, names: &[] }, description: "" };
            Ok((spec, params::Automatable::Live, value))
        }
        Patch::YinseSynth(inst, p) => {
            let (value, min, max) = p.value(inst, param).ok_or_else(|| format!("unknown parameter '{param}' of this synth"))?;
            // 名字要活得够久：自动化的名字是什么就留什么（工程里的名字不多，漏掉的这点内存不要紧）
            let name: &'static str = Box::leak(param.to_string().into_boxed_str());
            let spec = params::InstParamSpec { name, kind: params::ParamKind::Number { min, max, unit: "", integer: false, names: &[] }, description: "" };
            Ok((spec, params::Automatable::Live, value))
        }
        Patch::Drums(kit) => {
            let (piece, field) =
                param.split_once('.').ok_or_else(|| format!("drum kit parameters are written as `piece.param`, e.g. \"kick.tune\", got '{param}'"))?;
            let key = params::piece_key(piece).ok_or_else(|| format!("unknown drum piece '{piece}'"))?;
            let p = kit.piece(key).ok_or_else(|| format!("this kit has no drum key {key} ({piece})"))?;
            find(params::PIECE, p, field, params::NEXT_PIECE)
        }
        Patch::Sfz(..) => Err("parameter automation for sfz instruments is not supported yet".into()),
        Patch::Ysvocal(..) => Err("ysvocal voicebank parameters cannot be automated yet".into()),
        Patch::YsSinger(..) => Err("yssinger parameters cannot be automated (the track is sung as a whole)".into()),
    }
}

/// 兼容旧接口：只检查名称。
pub fn check_name(name: &str) -> Result<(), InstrumentError> {
    check(name, &InstrumentParams::new())
}

// ---------------------------------------------------------------------------
// 解析
// ---------------------------------------------------------------------------

/// 解析失败。
#[derive(Debug, thiserror::Error)]
pub enum InstrumentError {
    #[error("unknown instrument '{name}'. See all with `muser instruments`; common: drums.808 / drums.acoustic / synth.poly / poly.moog_bass / guitar.nylon / strings.ensemble / mallet.marimba; also sfz:/path/to.sfz")]
    Unknown { name: String },
    #[error("invalid instrument_params: {detail} (for built-in instruments see `muser instruments <name>`, for plugins `muser plugin params <plugin>` to list tunable parameters)")]
    Param { detail: String },
    #[error("{detail}")]
    Load { detail: String },
    #[error("plugin instrument unavailable: this muser build has no plugin host enabled (the `host` feature); release and default builds include it, so do not remove it with --no-default-features")]
    HostDisabled,
    #[error("failed to load plugin instrument '{path}': {detail}")]
    PluginLoad { path: String, detail: String },
}

/// 兼容旧名。
pub type UnknownInstrument = InstrumentError;

/// 把乐器名 + 参数解析为就绪的乐器（插件按 48 kHz / 512 帧激活）。大小写不敏感。
pub fn resolve_with(name: &str, params: &InstrumentParams) -> Result<TrackInstrument, InstrumentError> {
    resolve_for(name, params, &ProcessSpec { sample_rate: 48_000.0, max_block_size: 512, num_channels: 2 })
}

/// 同 [`resolve_with`]，插件按给定的采样率与块大小激活。
pub fn resolve_for(name: &str, params: &InstrumentParams, spec: &ProcessSpec) -> Result<TrackInstrument, InstrumentError> {
    let own_arp = params.get("@arp").and_then(serde_json::Value::as_bool) != Some(false);
    let params = &*without_label(params);
    let trimmed = name.trim();
    if let Some(rest) = trimmed.strip_prefix("plugin:") {
        return resolve_plugin(rest, params, spec);
    }
    let (info, mut patch) = lookup(trimmed).ok_or_else(|| InstrumentError::Unknown { name: name.to_string() })?;
    patch.apply(params).map_err(|detail| InstrumentError::Param { detail })?;
    if !own_arp {
        if let Patch::YinseSynth(_, p) = &mut patch {
            p.no_arp = true;
        }
    }
    let trim = trim_of(&info, &patch, params);
    let mut inst = patch.instantiate().map_err(|detail| InstrumentError::Load { detail })?;
    inst.trim = decibels::db_to_gain(trim) as f32;
    // 预设或者机架带着琶音器：套在外面
    if let Some(setup) = outer_arp(trimmed).filter(|_| own_arp) {
        let inner = std::mem::replace(&mut inst.inner, Box::new(Silent));
        inst.inner = Box::new(Arped { inner, arp: crate::arp::Arp::new(setup), sr: spec.sample_rate, bpm: 120.0, piece: AudioBuffer::new(2, 64) });
    }
    Ok(inst)
}

/// 先把工程里 `sfz:` 音色的采样加载进进程内的共享池（[`crate::sfz::load_shared`]），在调用的线程里做。
/// 现场演奏在播放线程之外调它、拿着返回值：播放线程换上新工程时直接取用，不在那里读几秒钟的采样（Salamander 约 9 秒）。
pub fn preload_sfz(project: &muser_core::Project) -> Result<Vec<std::sync::Arc<crate::sfz::Loaded>>, String> {
    let mut out = Vec::new();
    for t in &project.tracks {
        if !t.instrument.trim().starts_with("sfz:") {
            continue;
        }
        let Some((_, mut patch)) = lookup(&t.instrument) else { continue };
        patch.apply(&without_label(&t.instrument_params)).map_err(|e| format!("track '{}': {e}", t.name))?;
        if let Patch::Sfz(path, cc) = &patch {
            out.push(crate::sfz::load_shared(path, cc).map_err(|e| format!("track '{}': {e}", t.name))?);
        }
    }
    Ok(out)
}

/// 这件内置乐器在输出端补的校准增益（dB）；SFZ、插件、音频轨、不认识的乐器为 0。`muser migrate` 用它把旧工程的 `gain_db` 换算过来。
pub fn calibration_db(name: &str, params: &InstrumentParams) -> f64 {
    let params = &*without_label(params);
    let Some((info, mut patch)) = lookup(name.trim()) else { return 0.0 };
    if patch.apply(params).is_err() {
        return 0.0;
    }
    trim_of(&info, &patch, params)
}

/// 校准跟着乐器名（调了参数的预设仍按预设校准）；`synth.poly` 内嵌完整音色（`patch`）时，和某个预设一样就用那个预设的
/// 校准（内嵌预设 = 预设本身），自己设计的音色不校准（音色库里存的音色照旧）。
fn trim_of(info: &InstrumentInfo, patch: &Patch, params: &InstrumentParams) -> f64 {
    let level_name = match patch {
        Patch::Poly(p) if info.name == "synth.poly" && params.contains_key("patch") => {
            poly::PRESETS.iter().find(|x| x.params == *p).map(|x| format!("poly.{}", slug(x.name)))
        }
        // 音色库里的一套鼓：校准写在文件里。
        Patch::Kit(kit, _) => return kit.kit.file.level_db.clamp(-30.0, 30.0),
        Patch::Held(table, _) => return table.level_db.clamp(-30.0, 30.0),
        // 波表音色：音量写在文件里（level_db），这里不另外校准
        Patch::YinseSynth(..) | Patch::Rack(..) | Patch::Slice(..) | Patch::DrumMachine(..) => return 0.0,
        // 音色库里录音提取的拨弦 / 敲击乐器：校准写在文件里（内置的古琴、古筝也是这种表，它们照名字查下面的表）
        Patch::Zither(p) if info.family == "yinse" => return p.table.map_or(0.0, |t| t.level_db.clamp(-30.0, 30.0)),
        _ => Some(info.name.clone()),
    };
    level_name.map_or(0.0, |n| crate::levels::trim_db(&n))
}

/// 用乐器自身的默认音色解析。
pub fn resolve(name: &str) -> Result<TrackInstrument, InstrumentError> {
    resolve_with(name, &InstrumentParams::new())
}

// ---------------------------------------------------------------------------
// 插件乐器（host 特性）
// ---------------------------------------------------------------------------

/// 第三方插件乐器：持有宿主激活的 processor，把音符累积成事件，
/// 在每个 `process` 块通过 `process_with` 喂给插件。
///
/// 渲染循环会在每个子块开始前触发到点的 note_on/note_off，再 `process`；
/// 由于子块恰好在事件处切分，这里把事件记为 offset 0 即可做到样本精确。
#[cfg(feature = "host")]
struct PluginInstrument {
    // 先 drop 音频半，再 drop 控制半。
    processor: manguebyte::host::any::AnyProcessor,
    opened: crate::plugin::Opened,
    pending: manguebyte::prelude::EventBuffer,
    clock: crate::transport::Clock,
    sample_rate: f64,
    blocks: u32,
    /// 多声道输出：插件按全部主输出声道处理，再按 `@outputs` 混成立体声。
    wide: Option<WideOutput>,
}

/// 插件主输出的宽缓冲、辅助输出的缓冲和混音方案；`taps` 是送到总线的各路（每块重写）。
#[cfg(feature = "host")]
struct WideOutput {
    buffer: AudioBuffer<f32>,
    aux: Vec<AudioBuffer<f32>>,
    mix: Vec<crate::plugin::OutputMix>,
    taps: Vec<AudioBuffer<f32>>,
}

#[cfg(feature = "host")]
impl PluginInstrument {
    /// 交给插件的缓冲：有 `@outputs` 时是宽缓冲（加上辅助输出），按方案混进 `buffer` 与各路直接输出；否则就是调用方的立体声缓冲。
    fn run(
        processor: &mut manguebyte::host::any::AnyProcessor,
        wide: &mut Option<WideOutput>,
        buffer: &mut AudioBuffer<f32>,
        ctx: &manguebyte::prelude::ProcessContext,
    ) {
        let Some(wide) = wide else {
            processor.process_with(buffer, ctx);
            return;
        };
        let frames = buffer.num_frames();
        for b in std::iter::once(&mut wide.buffer).chain(wide.aux.iter_mut()).chain(wide.taps.iter_mut()) {
            if frames > b.capacity() {
                b.resize(b.num_channels(), frames);
            }
            b.set_num_frames(frames);
            b.clear();
        }
        if wide.aux.is_empty() {
            processor.process_with(&mut wide.buffer, ctx);
        } else if let Some(p) = processor.as_vst3_mut() {
            p.process_with_aux(&mut wide.buffer, ctx, &mut wide.aux);
        } else if let Some(p) = processor.as_clap_mut() {
            p.process_with_aux(&mut wide.buffer, ctx, &mut wide.aux);
        } else if let Some(p) = processor.as_lv2_mut() {
            p.process_with_aux(&mut wide.buffer, ctx, &mut wide.aux);
        } else if let Some(p) = processor.as_au_mut() {
            p.process_with_aux(&mut wide.buffer, ctx, &mut wide.aux);
        } else {
            processor.process_with(&mut wide.buffer, ctx);
        }
        for ch in 0..buffer.num_channels().min(2) {
            buffer.channel_mut(ch).fill(0.0);
        }
        for m in &wide.mix {
            let dst = match m.tap {
                Some(t) => &mut wide.taps[t],
                None => &mut *buffer,
            };
            for (side, gain) in [(0, m.left), (1, m.right)] {
                if side >= dst.num_channels() {
                    continue;
                }
                let src = match m.aux {
                    // 辅助输出是立体声（单声道两边都取第一路）
                    Some(k) => wide.aux[k].channel(side.min(wide.aux[k].num_channels().saturating_sub(1))),
                    None => wide.buffer.channel(m.channel),
                };
                for (d, s) in dst.channel_mut(side).iter_mut().zip(src) {
                    *d += s * gain;
                }
            }
        }
    }

    /// 等插件在后台线程加载完采样：静音喂给它，按真实时间推进 `seconds` 秒。
    fn warm_up(&mut self, seconds: f64, spec: &ProcessSpec) {
        use manguebyte::prelude::ProcessContext;
        let frames = spec.max_block_size.clamp(32, 1024);
        let mut scratch = AudioBuffer::<f32>::new(spec.num_channels.max(2), frames);
        let none = manguebyte::prelude::EventBuffer::with_capacity(1);
        let start = std::time::Instant::now();
        while start.elapsed().as_secs_f64() < seconds {
            scratch.clear();
            let transport = self.clock.now(self.sample_rate);
            let ctx = ProcessContext::new(&none, &transport);
            Self::run(&mut self.processor, &mut self.wide, &mut scratch, &ctx);
            let _ = self.opened.plugin.pump();
            std::thread::sleep(std::time::Duration::from_secs_f64(frames as f64 / self.sample_rate));
        }
    }
}

#[cfg(feature = "host")]
impl Playable for PluginInstrument {
    fn prepare(&mut self, spec: &ProcessSpec) {
        let wide_spec = self.wide.as_ref().map(|w| ProcessSpec { num_channels: w.buffer.num_channels(), ..*spec });
        let spec = wide_spec.as_ref().unwrap_or(spec);
        self.processor.prepare(spec);
        if let Err(w) = self.opened.settle(&mut self.processor, spec) {
            eprintln!("[muser] warning: {w}");
        }
        if self.opened.warmup > 0.0 {
            self.warm_up(self.opened.warmup, spec);
        }
    }
    fn note_on(&mut self, note: NoteRef, velocity: f32, _accent: bool) {
        use manguebyte::prelude::{Event, EventKind};
        let _ = self.pending.push(Event { offset: 0, kind: EventKind::NoteOn { note, velocity } });
    }
    fn note_off(&mut self, note: NoteRef, velocity: f32) {
        use manguebyte::prelude::{Event, EventKind};
        let _ = self.pending.push(Event { offset: 0, kind: EventKind::NoteOff { note, velocity } });
    }
    fn midi(&mut self, message: MidiMessage) {
        let _ = self.pending.push(midi_event(message));
    }
    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        use manguebyte::prelude::ProcessContext;
        let transport = self.clock.now(self.sample_rate);
        let ctx = ProcessContext::new(&self.pending, &transport);
        Self::run(&mut self.processor, &mut self.wide, buffer, &ctx);
        self.pending.clear();
        self.clock.advance(buffer.num_frames());
        self.blocks = self.blocks.wrapping_add(1);
        if self.blocks.is_multiple_of(16) {
            let _ = self.opened.plugin.pump();
        }
    }
    fn taps(&self) -> &[AudioBuffer<f32>] {
        self.wide.as_ref().map_or(&[], |w| w.taps.as_slice())
    }
    /// 自动化：`name` 为插件参数的数字 id（字符串形式），值为插件自动化刻度。
    fn set_param(&mut self, name: &str, value: f64) {
        if let Ok(id) = name.parse::<u32>() {
            let _ = self.opened.plugin.set_param(manguebyte::ParamId(id), value);
        }
    }
}

/// 解析 `plugin:` 乐器。`spec`：`/path/to.vst3` 或 `/path.vst3#插件id`。
#[cfg(feature = "host")]
fn resolve_plugin(spec: &str, params: &InstrumentParams, ps: &ProcessSpec) -> Result<TrackInstrument, InstrumentError> {
    let (path, id) = crate::plugin::split_spec(spec);
    let load_err = |detail: String| InstrumentError::PluginLoad { path: path.to_string(), detail };
    let mut opened = crate::plugin::Opened::open(path, id).map_err(load_err)?;
    opened.apply(params).map_err(|detail| InstrumentError::Param { detail })?;
    let wide = opened.outputs.clone().map(|mix| {
        let aux = if mix.iter().any(|m| m.aux.is_some()) {
            opened.aux_output_channels().into_iter().map(|c| AudioBuffer::new(c.max(1), ps.max_block_size)).collect()
        } else {
            Vec::new()
        };
        let taps = mix.iter().filter(|m| m.tap.is_some()).map(|_| AudioBuffer::new(2, ps.max_block_size)).collect();
        WideOutput { buffer: AudioBuffer::new(opened.main_output_channels(), ps.max_block_size), aux, mix, taps }
    });
    let processor = opened.activate_any(ps.sample_rate, ps.max_block_size).map_err(load_err)?;
    Ok(TrackInstrument::new(
        PluginInstrument {
            processor,
            opened,
            pending: manguebyte::prelude::EventBuffer::with_capacity(256),
            clock: crate::transport::clock(),
            sample_rate: ps.sample_rate,
            blocks: 0,
            wide,
        },
        0,
    ))
}

#[cfg(not(feature = "host"))]
fn resolve_plugin(_spec: &str, _params: &InstrumentParams, _ps: &ProcessSpec) -> Result<TrackInstrument, InstrumentError> {
    Err(InstrumentError::HostDisabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_is_accepted_by_every_instrument() {
        let mut p = InstrumentParams::new();
        p.insert("@label".into(), serde_json::json!("Warm keys"));
        for name in ["poly.wurly", "guitar.steel", "drums.808", "audio"] {
            check(name, &p).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }

    #[test]
    fn catalog_has_all_presets_and_unique_names() {
        let cat = catalog();
        assert_eq!(cat.iter().filter(|i| i.family.starts_with("poly/")).count(), 68);
        let mut names: Vec<_> = cat.iter().map(|i| i.name.clone()).collect();
        names.sort();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "instrument names must be unique");
    }

    #[test]
    fn every_catalog_entry_resolves() {
        for info in catalog() {
            assert!(resolve(&info.name).is_ok(), "{} should resolve", info.name);
        }
    }

    #[test]
    fn aliases_and_case_insensitive() {
        assert!(resolve("808").is_ok());
        assert!(resolve("POLY.MOOG_BASS").is_ok());
        assert_eq!(describe("marimba").unwrap().name, "mallet.marimba");
        assert!(check_name("no.such").is_err());
        // 非 host 只检查语法；host 下会加载插件，不存在的路径报错。
        #[cfg(not(feature = "host"))]
        assert!(check_name("plugin:/x.vst3").is_ok());
        #[cfg(feature = "host")]
        assert!(check_name("plugin:/x.vst3").unwrap_err().to_string().contains("cannot find plugin"));
        assert!(check_name("plugin:").is_err());
    }

    #[test]
    fn slug_rules() {
        assert_eq!(slug("Moog Bass"), "moog_bass");
        assert_eq!(slug("FM Electric Piano"), "fm_electric_piano");
    }
}
