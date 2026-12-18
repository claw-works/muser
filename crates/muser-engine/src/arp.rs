//! 琶音器：按着的几个键，照一个顺序一个一个地弹出来，跟着速度走。也是"音序"音色的那个东西——
//! `steps` 给每一步一个力度（0 是空一步），`transpose` 给每一步移几个半音，按一个键就是一条走着的句子。
//!
//! 两个地方用它：音色自己的（波表合成器文件里的 `arp`，离线渲染也算）、现场演奏的（`keys`，哪件乐器都行，不属于乐器）。

use serde::{Deserialize, Serialize};

pub const MODES: &[&str] = &["up", "down", "updown", "random", "played", "chord"];

/// 琶音器的设置。
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ArpSetup {
    pub on: bool,
    /// 顺序：`up` 从低到高、`down` 从高到低、`updown` 上去再下来、`random` 乱着来、`played` 照按下的先后、`chord` 每一步几个音一起。
    pub mode: String,
    /// 一步几拍（0.25 = 十六分音符，0.5 = 八分，0.333 = 八分三连音）。
    pub rate: f64,
    /// 每个音响这一步的几成（1 = 连着，0.5 = 断开一半）。
    pub gate: f64,
    /// 走几个八度（1 = 只有按的那些音）。
    pub octaves: u8,
    /// 摇摆：双数的那一步晚多少（占一步的几成，0 … 0.5）。
    pub swing: f64,
    /// 松手以后接着走，按新的才换（现场演奏用）。
    pub latch: bool,
    /// 每一步的力度（乘在按键的力度上；0 = 这一步空着）。空的 = 每一步都是 1。走完了从头再来。
    pub steps: Vec<f64>,
    /// 每一步移几个半音（和 `steps` 一样长地循环；空的 = 不移）。
    pub transpose: Vec<i32>,
}

impl Default for ArpSetup {
    fn default() -> Self {
        Self { on: true, mode: "up".into(), rate: 0.25, gate: 0.8, octaves: 1, swing: 0.0, latch: false, steps: Vec::new(), transpose: Vec::new() }
    }
}

impl ArpSetup {
    pub fn check(&self) -> Result<(), String> {
        if !MODES.contains(&self.mode.as_str()) {
            return Err(format!("arp.mode '{}': one of {}", self.mode, MODES.join(", ")));
        }
        if !(0.02..=16.0).contains(&self.rate) || !(0.05..=1.0).contains(&self.gate) || !(1..=4).contains(&self.octaves) || !(0.0..=0.5).contains(&self.swing) {
            return Err("arp: rate 0.02 … 16 beats a step, gate 0.05 … 1, octaves 1 … 4, swing 0 … 0.5".into());
        }
        if self.steps.len() > 64
            || self.transpose.len() > 64
            || self.steps.iter().any(|v| !(0.0..=2.0).contains(v))
            || self.transpose.iter().any(|t| t.abs() > 48)
        {
            return Err("arp: up to 64 steps; a step's velocity 0 … 2 (0 = a rest), its transpose within four octaves".into());
        }
        Ok(())
    }
}

/// 琶音器出来的一件事。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    On(u8, f32),
    Off(u8),
}

/// 走着的琶音器：收按下 / 松开，[`Arp::advance`] 往前走一段，吐出该弹、该放的音。
pub struct Arp {
    pub setup: ArpSetup,
    /// 按着的键：（键, 力度, 松手了没有——latch 的时候留着）。照按下的先后。
    held: Vec<(u8, f32, bool)>,
    /// 正响着的：（键, 还有多少个样本放掉）。
    sounding: Vec<(u8, f64)>,
    /// 离下一步还有多少个样本；走到第几步了（数顺序用、数 steps 用）。
    wait: f64,
    index: usize,
    step: usize,
    rng: u32,
}

impl Arp {
    pub fn new(setup: ArpSetup) -> Self {
        Self { setup, held: Vec::new(), sounding: Vec::new(), wait: 0.0, index: 0, step: 0, rng: 0x2545_F491 }
    }

    pub fn note_on(&mut self, key: u8, velocity: f32) {
        // latch：手都松开以后按新的 = 换一组
        if self.setup.latch && !self.held.is_empty() && self.held.iter().all(|h| h.2) {
            self.held.clear();
        }
        if self.held.is_empty() {
            // 头一个键：从头起，马上弹
            (self.wait, self.index, self.step) = (0.0, 0, 0);
        }
        self.held.retain(|h| h.0 != key);
        self.held.push((key, velocity, false));
    }

    pub fn note_off(&mut self, key: u8) {
        if self.setup.latch {
            self.held.iter_mut().filter(|h| h.0 == key).for_each(|h| h.2 = true);
        } else {
            self.held.retain(|h| h.0 != key);
        }
    }

    /// 全部放掉（停了、换设置了）：把还响着的音的"放"吐出来。
    pub fn stop(&mut self, emit: &mut dyn FnMut(Event)) {
        self.held.clear();
        for (k, _) in self.sounding.drain(..) {
            emit(Event::Off(k));
        }
    }

    /// 现在这一圈要弹的音（照顺序排好、铺到几个八度上）。
    fn notes(&self) -> Vec<(u8, f32)> {
        let mut base: Vec<(u8, f32)> = self.held.iter().map(|h| (h.0, h.1)).collect();
        if self.setup.mode != "played" {
            base.sort_by_key(|n| n.0);
        }
        let mut all: Vec<(u8, f32)> = (0..i32::from(self.setup.octaves))
            .flat_map(|o| base.iter().filter_map(move |(k, v)| u8::try_from(i32::from(*k) + 12 * o).ok().filter(|k| *k <= 127).map(|k| (k, *v))))
            .collect();
        match self.setup.mode.as_str() {
            "down" => all.reverse(),
            "updown" if all.len() > 2 => {
                let back: Vec<(u8, f32)> = all[1..all.len() - 1].iter().rev().copied().collect();
                all.extend(back);
            }
            _ => {}
        }
        all
    }

    /// 往前走 `frames` 个样本（`sr` 采样率、`bpm` 速度）。这一段里该发生的事都吐出来（先放后弹）。
    pub fn advance(&mut self, frames: usize, sr: f64, bpm: f64, emit: &mut dyn FnMut(Event)) {
        let n = frames as f64;
        // 到时候的先放
        let mut i = 0;
        while i < self.sounding.len() {
            self.sounding[i].1 -= n;
            if self.sounding[i].1 <= 0.0 {
                emit(Event::Off(self.sounding.remove(i).0));
            } else {
                i += 1;
            }
        }
        if self.held.is_empty() {
            self.wait = 0.0;
            return;
        }
        self.wait -= n;
        let len = (self.setup.rate * 60.0 / bpm.max(20.0) * sr).max(32.0);
        while self.wait <= 0.0 {
            let notes = self.notes();
            if notes.is_empty() {
                break;
            }
            let pattern = self.setup.steps.len().max(self.setup.transpose.len()).max(1);
            let at = self.step % pattern;
            let level = if self.setup.steps.is_empty() { 1.0 } else { self.setup.steps[at % self.setup.steps.len()] };
            let shift = if self.setup.transpose.is_empty() { 0 } else { self.setup.transpose[at % self.setup.transpose.len()] };
            // 这一步多长：摇摆让单数步（0 起数）长一点、双数步短一点
            let this =
                if self.setup.swing > 0.0 { len * if self.step.is_multiple_of(2) { 1.0 + self.setup.swing } else { 1.0 - self.setup.swing } } else { len };
            if level > 0.0 {
                let chosen: Vec<(u8, f32)> = match self.setup.mode.as_str() {
                    "chord" => notes.clone(),
                    "random" => {
                        self.rng ^= self.rng << 13;
                        self.rng ^= self.rng >> 17;
                        self.rng ^= self.rng << 5;
                        vec![notes[self.rng as usize % notes.len()]]
                    }
                    _ => vec![notes[self.index % notes.len()]],
                };
                for (k, v) in chosen {
                    let Some(key) = u8::try_from(i32::from(k) + shift).ok().filter(|k| *k <= 127) else { continue };
                    // 同一个键还响着：先放
                    if let Some(p) = self.sounding.iter().position(|s| s.0 == key) {
                        self.sounding.remove(p);
                        emit(Event::Off(key));
                    }
                    emit(Event::On(key, (v * level as f32).clamp(0.02, 1.0)));
                    self.sounding.push((key, (this * self.setup.gate).max(16.0) + self.wait));
                }
                self.index += 1;
            }
            self.step += 1;
            self.wait += this;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 走 `beats` 拍（120 拍一分钟、48 kHz，一块 64 个样本），记下弹了哪些键、在第几个十六分音符上。
    fn run(arp: &mut Arp, beats: f64) -> Vec<(u8, usize)> {
        let (mut out, mut at) = (Vec::new(), 0usize);
        while (at as f64) < beats * 24_000.0 {
            arp.advance(64, 48_000.0, 120.0, &mut |e| {
                if let Event::On(k, _) = e {
                    out.push((k, ((at as f64) / 6000.0).round() as usize));
                }
            });
            at += 64;
        }
        out
    }

    #[test]
    fn plays_the_held_notes_in_order_and_in_time() {
        let mut a = Arp::new(ArpSetup::default());
        for k in [64, 60, 67] {
            a.note_on(k, 0.8);
        }
        // 从低到高、十六分音符一步
        assert_eq!(run(&mut a, 1.5)[..6], [(60, 0), (64, 1), (67, 2), (60, 3), (64, 4), (67, 5)]);
        // 松手就停；再按从头起
        for k in [60, 64, 67] {
            a.note_off(k);
        }
        assert!(run(&mut a, 1.0).is_empty());
        let keys = |mode: &str, octaves: u8| -> Vec<u8> {
            let mut a = Arp::new(ArpSetup { mode: mode.into(), octaves, ..Default::default() });
            for k in [64, 60, 67] {
                a.note_on(k, 0.8);
            }
            run(&mut a, 2.0).iter().map(|n| n.0).collect()
        };
        assert_eq!(keys("down", 1)[..4], [67, 64, 60, 67]);
        assert_eq!(keys("updown", 1)[..6], [60, 64, 67, 64, 60, 64]);
        assert_eq!(keys("played", 1)[..4], [64, 60, 67, 64]);
        assert_eq!(keys("up", 2)[..7], [60, 64, 67, 72, 76, 79, 60]);
        assert_eq!(keys("chord", 1)[..6], [60, 64, 67, 60, 64, 67]);
        assert!(keys("random", 1).iter().all(|k| [60, 64, 67].contains(k)));
    }

    #[test]
    fn steps_make_a_sequence_and_every_note_is_let_go() {
        // 一个键、四步的句子：响、空、高八度、轻的五度
        let mut a = Arp::new(ArpSetup { steps: vec![1.0, 0.0, 1.0, 0.5], transpose: vec![0, 0, 12, 7], gate: 0.5, ..Default::default() });
        a.note_on(48, 0.8);
        let (mut on, mut off, mut vel) = (Vec::new(), 0, Vec::new());
        for _ in 0..(48_000 / 64) {
            a.advance(64, 48_000.0, 120.0, &mut |e| match e {
                Event::On(k, v) => {
                    on.push(k);
                    vel.push(v);
                }
                Event::Off(_) => off += 1,
            });
        }
        assert_eq!(on[..6], [48, 60, 55, 48, 60, 55]);
        assert!((vel[2] - 0.4).abs() < 1e-6 && (vel[0] - 0.8).abs() < 1e-6);
        a.note_off(48);
        a.advance(48_000, 48_000.0, 120.0, &mut |e| {
            if matches!(e, Event::Off(_)) {
                off += 1;
            }
        });
        assert_eq!(off, on.len(), "every note that was started is let go");
        // latch：松了手还走，按新的换
        let mut l = Arp::new(ArpSetup { latch: true, ..Default::default() });
        l.note_on(60, 0.8);
        l.note_off(60);
        assert!(run(&mut l, 0.5).len() >= 2);
        l.note_on(72, 0.8);
        assert!(run(&mut l, 0.5).iter().all(|n| n.0 == 72));
        assert!(ArpSetup { mode: "sideways".into(), ..Default::default() }.check().is_err());
    }
}
