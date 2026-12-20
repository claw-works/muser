//! `muser desk`：不开浏览器就能弹。把一件乐器接到这台机器的声卡上，MIDI 键盘直接进 muser（[`crate::midi_in`]）；
//! 再跑一次换一件乐器、拧它的旋钮，或者停。
//!
//! 背后是同一个 `muser yinse edit` 的进程（演奏台那一页也是它）：没有在跑就在后台起一个，在跑就跟它说。
//! 所以页面想开也能开（看得见、能拧），不开也照样弹。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

/// 跟本机那个进程说一句（HTTP，只在 127.0.0.1 上）。
fn call(port: u16, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).context("not running")?;
    s.set_read_timeout(Some(Duration::from_secs(60))).ok();
    let text = body.map(Value::to_string).unwrap_or_default();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}",
        text.len()
    )?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw)?;
    let raw = String::from_utf8_lossy(&raw);
    let (head, rest) = raw.split_once("\r\n\r\n").ok_or_else(|| anyhow!("no answer"))?;
    let v: Value = serde_json::from_str(rest.trim()).unwrap_or(Value::Null);
    if !head.lines().next().is_some_and(|l| l.contains(" 200")) {
        bail!("{}", v["error"].as_str().unwrap_or_else(|| head.lines().next().unwrap_or("failed")));
    }
    Ok(v)
}

/// 那个进程在不在；不在就在后台起一个，等它开始听。
fn ensure(port: u16, project: Option<&str>) -> Result<bool> {
    if call(port, "GET", "/api/live/now", None).is_ok() {
        return Ok(false);
    }
    if TcpStream::connect(("127.0.0.1", port)).is_ok() {
        bail!("port {port} is used by something else (an older muser? quit it, or pass --port)");
    }
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["yinse", "edit", "--port", &port.to_string()]);
    if let Some(p) = project {
        cmd.args(["--project", p]);
    }
    let log = std::env::temp_dir().join(format!("muser-desk-{port}.log"));
    let out = std::fs::File::create(&log).with_context(|| log.display().to_string())?;
    cmd.stdin(std::process::Stdio::null()).stdout(out.try_clone()?).stderr(out);
    // 跟这条命令脱开：这条命令回去以后它接着跑
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    }
    let mut child = cmd.spawn().context("cannot start the desk in the background")?;
    let t0 = Instant::now();
    while call(port, "GET", "/api/live/now", None).is_err() {
        if let Ok(Some(status)) = child.try_wait() {
            bail!("the desk exited ({status}): {}", std::fs::read_to_string(&log).unwrap_or_default().trim());
        }
        if t0.elapsed() > Duration::from_secs(20) {
            bail!("the desk did not start within 20 seconds (see {})", log.display());
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    Ok(true)
}

fn spec_of(name: &str) -> String {
    // 工程里 "instrument" 能写的都行；只写了名字或 owner/name 的当音色库里的合成器、机架、鼓机找
    if name.contains(':') || name.contains('.') {
        name.to_string()
    } else {
        crate::synth_cmd::spec_of(name)
    }
}

fn describe(now: &Value, port: u16) -> String {
    let mut out = Vec::new();
    if now["playing"].as_bool().unwrap_or(false) {
        let st = &now["status"];
        let params = now["params"].as_object().filter(|o| !o.is_empty()).map(|o| format!("  {}", Value::Object(o.clone()))).unwrap_or_default();
        out.push(format!("playing: {}{params}", now["spec"].as_str().unwrap_or("?")));
        out.push(format!(
            "sound card: {} · {} Hz · about {} ms from key to sound",
            st["device"].as_str().unwrap_or("?"),
            st["sample_rate"],
            st["buffer_ms"].as_f64().map_or_else(|| "?".into(), |v| format!("{v:.0}"))
        ));
    } else {
        out.push("not playing (muser desk <instrument> starts)".into());
    }
    let devices: Vec<&str> = now["midi"]["devices"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    out.push(if devices.is_empty() {
        "MIDI keyboards: none found (plug one in at any time; or open the page and play with the computer keyboard)".into()
    } else {
        format!("MIDI keyboards: {}", devices.join(", "))
    });
    out.push(format!("the page, if you want to see it or turn knobs: http://127.0.0.1:{port}/"));
    out.push(
        "another instrument: muser desk <instrument>   a knob: muser desk bright=0.3   a pattern for held chords: muser desk --arp alberti (--arp off)".into(),
    );
    out.push("stop: muser desk --off   quit: muser desk --quit".into());
    out.join("\n")
}

#[allow(clippy::fn_params_excessive_bools, clippy::too_many_arguments)]
pub fn run(
    args: &[String],
    tempo: Option<f64>,
    arp: Option<&str>,
    project: Option<&str>,
    port: u16,
    off: bool,
    quit: bool,
    open: bool,
    as_json: bool,
) -> Result<()> {
    let (sets, names): (Vec<&String>, Vec<&String>) = args.iter().partition(|a| a.contains('=') && !a.contains(':'));
    if names.len() > 1 {
        bail!("one instrument at a time (got {})", names.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "));
    }
    let mut params = serde_json::Map::new();
    for s in &sets {
        let (k, v) = s.split_once('=').ok_or_else(|| anyhow!("{s}: name=value"))?;
        params.insert(k.trim().to_string(), serde_json::from_str(v.trim()).unwrap_or_else(|_| json!(v.trim())));
    }
    if quit || off {
        if call(port, "GET", "/api/live/now", None).is_err() {
            println!("the desk is not running");
            return Ok(());
        }
        call(port, "POST", "/api/live/off", Some(&json!({})))?;
        if quit {
            let _ = call(port, "POST", "/api/quit", Some(&json!({})));
            println!("the desk has quit");
        } else {
            println!("stopped (the desk is still there: muser desk <instrument> plays again; muser desk --quit ends it)");
        }
        return Ok(());
    }
    let started = ensure(port, project)?;
    let before = call(port, "GET", "/api/live/now", None)?;
    if let Some(name) = names.first() {
        let spec = spec_of(name);
        let body = json!({ "spec": spec, "params": params, "tempo": tempo.or_else(|| before["tempo"].as_f64()).unwrap_or(120.0) });
        call(port, "POST", "/api/live/on", Some(&body)).map_err(|e| anyhow!("{spec}: {e}"))?;
    } else if !params.is_empty() {
        if !before["playing"].as_bool().unwrap_or(false) {
            bail!("nothing is playing: give an instrument (muser desk <instrument> {})", sets.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" "));
        }
        for (name, value) in &params {
            let v = value.as_f64().ok_or_else(|| anyhow!("{name}: a number"))?;
            call(port, "POST", "/api/live/param", Some(&json!({ "name": name, "value": v })))?;
        }
    } else if let Some(t) = tempo {
        if before["playing"].as_bool().unwrap_or(false) {
            call(port, "POST", "/api/live/set", Some(&json!({ "spec": before["spec"], "params": before["params"], "tempo": t })))?;
        }
    }
    // 演奏用的琶音器：一个有名字的伴奏型，或者关掉
    if let Some(name) = arp {
        let setup = if matches!(name, "off" | "none") {
            Value::Null
        } else {
            let p = muser_engine::arp::pattern(name).ok_or_else(|| {
                anyhow!(
                    "no pattern '{name}'. There are:\n{}",
                    muser_engine::arp::PATTERNS.iter().map(|p| format!("  {:<14} {}", p.0, p.2)).collect::<Vec<_>>().join("\n")
                )
            })?;
            serde_json::to_value(p)?
        };
        let t = tempo.or_else(|| before["tempo"].as_f64()).unwrap_or(120.0);
        call(port, "POST", "/api/live/arp", Some(&json!({ "arp": setup, "tempo": t })))?;
        println!("{}", if setup.is_null() { "arpeggiator: off".to_string() } else { format!("arpeggiator: {name} at {t} bpm (hold a chord)") });
    }
    // MIDI 的口子每秒看一遍：刚起来的话等它看完头一遍
    if started {
        std::thread::sleep(Duration::from_millis(1200));
    }
    let now = call(port, "GET", "/api/live/now", None)?;
    if open {
        crate::web::open_browser(&format!("http://127.0.0.1:{port}/"));
    }
    if as_json {
        println!("{}", serde_json::to_string_pretty(&now)?);
    } else {
        println!("{}", describe(&now, port));
    }
    Ok(())
}
