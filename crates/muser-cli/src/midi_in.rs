//! MIDI 键盘直接进 muser：键、力度、弯音轮、调制轮、延音踏板不经过浏览器，从系统的 MIDI 口子直接送到正在响的那件乐器
//! （[`muser_engine::keys::KeysInput`]）。页面只是看：有哪些设备、哪些键按着（[`MidiIn::wait`]，有变化才回）。
//! 插上、拔掉都认（每秒看一遍有哪些口子）。

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use midir::{Ignore, MidiInput, MidiInputConnection};
use muser_engine::keys::KeysInput;
use serde_json::{json, Value};

struct Seen {
    /// 每变一回加一：页面拿着上回的数来问，不一样了才回。
    seq: u64,
    devices: Vec<String>,
    /// 每个键现在的力度（0 = 没按着）。
    held: [u8; 128],
    /// 最近按下的一个键和它的力度。
    last: Option<(u8, u8)>,
    /// 弯音轮（−8192 … 8191，轮子上的原样）、调制轮、踏板。
    bend: i16,
    wheel: u8,
    pedal: bool,
    error: Option<String>,
}

struct Shared {
    seen: Mutex<Seen>,
    changed: Condvar,
    /// 送到哪：正在响的那件乐器（没有在弹就是 None，键只显示不出声）。
    target: Mutex<Option<KeysInput>>,
    /// 弯音轮推到头是几个半音（引擎里满偏是 ±24）。
    bend_range: Mutex<f64>,
}

/// 系统的 MIDI 输入。丢掉也不停（线程跟着进程走）。
pub struct MidiIn {
    shared: Arc<Shared>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 一条 MIDI 消息：送给乐器，记下来给页面看。
fn message(shared: &Shared, data: &[u8]) {
    let Some(&status) = data.first() else { return };
    let (a, b) = (data.get(1).copied().unwrap_or(0) & 0x7f, data.get(2).copied().unwrap_or(0) & 0x7f);
    let target = lock(&shared.target).clone();
    let mut seen = lock(&shared.seen);
    match status & 0xf0 {
        0x90 if b > 0 => {
            if let Some(t) = &target {
                t.note_on(a, f32::from(b) / 127.0);
            }
            seen.held[usize::from(a)] = b;
            seen.last = Some((a, b));
        }
        0x80 | 0x90 => {
            if let Some(t) = &target {
                t.note_off(a);
            }
            seen.held[usize::from(a)] = 0;
        }
        0xe0 => {
            let raw = ((i32::from(b) << 7) | i32::from(a)) - 8192;
            if let Some(t) = &target {
                let range = *lock(&shared.bend_range);
                t.bend((f64::from(raw) * range / 24.0).round().clamp(-8192.0, 8191.0) as i16);
            }
            seen.bend = raw as i16;
        }
        0xb0 if a == 64 => {
            if let Some(t) = &target {
                t.pedal(b >= 64);
            }
            seen.pedal = b >= 64;
        }
        0xb0 if a == 1 => {
            if let Some(t) = &target {
                t.wheel(b);
            }
            seen.wheel = b;
        }
        // 触后：整个键盘一个力（0xd0，力在第一个字节），或者一个键一个（0xa0）。页面不画它，不用叫醒
        0xd0 | 0xa0 => {
            if let Some(t) = &target {
                if status & 0xf0 == 0xd0 {
                    t.press(None, a);
                } else {
                    t.press(Some(a), b);
                }
            }
            return;
        }
        _ => return,
    }
    seen.seq += 1;
    drop(seen);
    shared.changed.notify_all();
}

/// 看一遍现在有哪些口子：新的接上，没了的放掉。
fn scan(shared: &Arc<Shared>, open: &mut HashMap<String, MidiInputConnection<()>>) -> Result<(), String> {
    let probe = MidiInput::new("muser").map_err(|e| format!("MIDI: {e}"))?;
    let mut names = Vec::new();
    for port in probe.ports() {
        let id = port.id();
        let name = probe.port_name(&port).unwrap_or_else(|_| "MIDI".into());
        names.push((id.clone(), name.clone()));
        if open.contains_key(&id) {
            continue;
        }
        // 接一个口子要用掉一个 MidiInput：每个口子各开一个
        let Ok(mut input) = MidiInput::new("muser") else { continue };
        input.ignore(Ignore::All);
        let Some(port) = input.ports().into_iter().find(|p| p.id() == id) else { continue };
        let sh = Arc::clone(shared);
        if let Ok(conn) = input.connect(&port, "muser-in", move |_, data, ()| message(&sh, data), ()) {
            open.insert(id, conn);
        }
    }
    let before = open.len();
    open.retain(|id, _| names.iter().any(|(i, _)| i == id));
    let devices: Vec<String> = names.iter().filter(|(id, _)| open.contains_key(id)).map(|(_, n)| n.clone()).collect();
    let mut seen = lock(&shared.seen);
    if seen.devices != devices || before != open.len() {
        if before != open.len() {
            // 拔掉的那一个上按着的键回不来了：都算松开
            seen.held = [0; 128];
            if let Some(t) = lock(&shared.target).as_ref() {
                t.all_off();
            }
        }
        seen.devices = devices;
        seen.seq += 1;
        drop(seen);
        shared.changed.notify_all();
    }
    Ok(())
}

/// 等一秒。macOS 上设备插拔的通知是送到这条线程的 run loop 里的：不转它，新插的键盘看不见。
fn idle() {
    #[cfg(target_os = "macos")]
    {
        use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop};
        // SAFETY: 读一个系统给的常量。
        let mode = unsafe { kCFRunLoopDefaultMode };
        CFRunLoop::run_in_mode(mode, Duration::from_secs(1), false);
        // run loop 里没有东西的时候马上就回来：补足这一秒
        std::thread::sleep(Duration::from_millis(200));
    }
    #[cfg(not(target_os = "macos"))]
    std::thread::sleep(Duration::from_secs(1));
}

impl MidiIn {
    pub fn start() -> MidiIn {
        let shared = Arc::new(Shared {
            seen: Mutex::new(Seen { seq: 1, devices: Vec::new(), held: [0; 128], last: None, bend: 0, wheel: 0, pedal: false, error: None }),
            changed: Condvar::new(),
            target: Mutex::new(None),
            bend_range: Mutex::new(2.0),
        });
        let sh = Arc::clone(&shared);
        let spawned = std::thread::Builder::new().name("muser-midi".into()).spawn(move || {
            let mut open = HashMap::new();
            loop {
                if let Err(e) = scan(&sh, &mut open) {
                    let mut seen = lock(&sh.seen);
                    if seen.error.as_deref() != Some(e.as_str()) {
                        seen.error = Some(e);
                        seen.seq += 1;
                        sh.changed.notify_all();
                    }
                }
                idle();
            }
        });
        if let Err(e) = spawned {
            lock(&shared.seen).error = Some(format!("MIDI: {e}"));
        }
        MidiIn { shared }
    }

    /// 键送到哪件正在响的乐器（None：只显示，不出声）。
    pub fn set_target(&self, target: Option<KeysInput>) {
        *lock(&self.shared.target) = target;
    }

    /// 弯音轮推到头是几个半音（1 … 24）。
    pub fn set_bend_range(&self, semitones: f64) {
        *lock(&self.shared.bend_range) = semitones.clamp(1.0, 24.0);
    }

    /// 现在的样子；`since` 是页面上回拿到的 `seq`：一样的话等到有变化（最多等 `wait`）再回。
    pub fn wait(&self, since: u64, wait: Duration) -> Value {
        let until = Instant::now() + wait;
        let mut seen = lock(&self.shared.seen);
        while seen.seq == since {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            seen = self.shared.changed.wait_timeout(seen, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        let held: Vec<[u8; 2]> = seen.held.iter().enumerate().filter(|(_, v)| **v > 0).map(|(k, v)| [k as u8, *v]).collect();
        json!({ "seq": seen.seq, "devices": seen.devices, "held": held, "last": seen.last.map(|(k, v)| [k, v]),
                "bend": seen.bend, "wheel": seen.wheel, "pedal": seen.pedal, "error": seen.error,
                "sounding": lock(&self.shared.target).is_some() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 要系统的 MIDI（CoreMIDI / ALSA 的 sequencer），所以平时不跑：`cargo test -p muser-cli midi_in -- --ignored`。
    /// 开一个虚拟的 MIDI 口子当键盘：在 muser 起来之后才"插上"，按键、松键、弯音、踏板都看得到；"拔掉"以后设备没了、键都松了。
    #[test]
    #[ignore = "needs the system's MIDI service"]
    #[cfg(unix)]
    fn a_keyboard_plugged_in_later_is_heard() {
        use midir::os::unix::VirtualOutput;
        let midi = MidiIn::start();
        std::thread::sleep(Duration::from_millis(1500)); // 头一遍看完
        let before = midi.wait(0, Duration::from_secs(1))["devices"].as_array().map_or(0, Vec::len);
        let mut out = midir::MidiOutput::new("muser-test").expect("midi out").create_virtual("muser test keyboard").expect("virtual port");
        let wait_for = |what: &dyn Fn(&Value) -> bool| {
            let (mut seq, until) = (0, Instant::now() + Duration::from_secs(6));
            loop {
                let v = midi.wait(seq, Duration::from_millis(500));
                if what(&v) {
                    return v;
                }
                assert!(Instant::now() < until, "timed out; last: {v}");
                seq = v["seq"].as_u64().unwrap_or(0);
            }
        };
        // 机器上可能真插着键盘、有人在弹：只看这个测试自己按的两个键（最低的那几个，一般的键盘上没有）
        let has = |v: &Value, key: u8, vel: u8| v["held"].as_array().is_some_and(|h| h.contains(&json!([key, vel])));
        let v = wait_for(&|v| v["devices"].as_array().is_some_and(|d| d.len() == before + 1));
        assert!(v["devices"].to_string().contains("muser test keyboard"), "{v}");
        std::thread::sleep(Duration::from_millis(300));
        out.send(&[0x90, 22, 100]).expect("send");
        let v = wait_for(&|v| has(v, 22, 100));
        assert_eq!(v["sounding"], false);
        out.send(&[0xb0, 64, 127]).expect("send");
        out.send(&[0xe0, 0, 96]).expect("send");
        wait_for(&|v| v["pedal"] == true && v["bend"] == 4096);
        out.send(&[0x80, 22, 0]).expect("send");
        wait_for(&|v| !has(v, 22, 100));
        out.send(&[0x90, 24, 80]).expect("send");
        wait_for(&|v| has(v, 24, 80));
        drop(out);
        let v = wait_for(&|v| v["devices"].as_array().is_some_and(|d| d.len() == before));
        assert!(!has(&v, 24, 80), "keys held on an unplugged keyboard are let go: {v}");
    }
}
