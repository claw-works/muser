//! `muser studio [工程]`：一个页面把给人用的几个界面合在一起——首页（打开本地工程）、混音·录音（`muser view`）、
//! Live（`muser live`）、歌词（`muser lyrics edit`）、录字（`muser voice record`）、歌手（`muser singer record`）、音色（`muser yinse edit`），顶上一排菜单随时切换。
//!
//! 每个界面还是它自己的那个服务（自己的端口），由这里按当前的工程起、停；页面上各占一个 iframe，切走不关，
//! 切回来还是原样（没保存的改动还在）。换一个工程时把跟着工程走的那几个停掉。这些子进程的标准输入接在这里的管道上：
//! 这个进程没了，它们读到结尾就自己退出（见 [`crate::web::bind`]）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use serde_json::{json, Value};

use crate::web::{header, host_allowed, query, read_body, respond_json};

const PAGE: &str = include_str!("studio.html");
/// 这里起、停的页面。Live 不在里面：它由 agent 起（`muser live start`），这里只看有没有一场正在进行。
const TOOLS: [&str; 6] = ["mix", "lyrics", "voice", "singer", "synth", "loop"];

struct Tool {
    child: Child,
    port: u16,
    log: PathBuf,
}

#[derive(Default)]
struct Studio {
    project: Option<PathBuf>,
    /// 录字用的音源文件夹：首页上设定的（记着，下次还在）。不跟着工程自动换——工程用的可能是别人的音源，
    /// 不能把自己录的字录进去；工程里 `ysvocal:<文件夹>` 指着的那个只在页面上提示一下。
    voicebank: Option<PathBuf>,
    recent: Vec<String>,
    tools: BTreeMap<&'static str, Tool>,
    /// 这个进程什么时候起的：页面看到它变了就知道 studio 重启过，自己重新载入。
    started: u128,
}

pub(crate) fn settings_file() -> PathBuf {
    muser_engine::plugin::cache_dir().join("studio.json")
}

fn expand(path: &str) -> PathBuf {
    PathBuf::from(muser_engine::plugin::expand_home(path.trim()).into_owned())
}

impl Studio {
    fn load() -> Self {
        let v: Value = std::fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        Self {
            recent: v["recent"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)).collect(),
            voicebank: v["voicebank"].as_str().map(PathBuf::from),
            started: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()),
            ..Self::default()
        }
    }

    fn remember(&self) {
        let v = json!({ "recent": self.recent, "voicebank": self.voicebank.as_ref().map(|p| p.display().to_string()) });
        let file = settings_file();
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(file, v.to_string());
    }

    fn stop(&mut self, tool: &str) {
        if let Some(mut t) = self.tools.remove(tool) {
            let _ = t.child.kill();
            let _ = t.child.wait();
        }
    }

    /// 打开一个工程：先当工程读一遍（读不了就不换），跟着旧工程走的界面都停掉。
    fn open(&mut self, path: &Path) -> Result<(), String> {
        let path = path.canonicalize().map_err(|e| format!("{}: {e}", path.display()))?;
        read_project(&path)?;
        for tool in TOOLS {
            self.stop(tool);
        }
        let shown = path.display().to_string();
        self.recent.retain(|p| *p != shown);
        self.recent.insert(0, shown);
        self.recent.truncate(12);
        self.project = Some(path);
        self.remember();
        Ok(())
    }

    /// 这个界面起着就返回它的端口；没起就起一个，等它能连上。
    fn start(&mut self, tool: &'static str) -> Result<u16, String> {
        if let Some(t) = self.tools.get_mut(tool) {
            if matches!(t.child.try_wait(), Ok(None)) {
                return Ok(t.port);
            }
            self.tools.remove(tool);
        }
        let project = self.project.clone().ok_or("open a project first")?;
        let project_arg = project.display().to_string();
        // 先试它平常的端口（地址不变，浏览器记着的设置还在），被占了再随便找一个空的
        let usual = match tool {
            "mix" => 8737,
            "lyrics" => 8743,
            "loop" => 8739,
            "singer" => 8745,
            "synth" => 8747,
            _ => 8741,
        };
        let free = |p: u16| std::net::TcpListener::bind(("127.0.0.1", p)).and_then(|l| l.local_addr()).map(|a| a.port());
        let port = free(usual).or_else(|_| free(0)).map_err(|e| e.to_string())?;
        let port_arg = port.to_string();
        let mut args: Vec<String> = match tool {
            "mix" => vec!["view".into(), project_arg],
            "lyrics" => vec!["lyrics".into(), "edit".into(), project_arg],
            // 乐句 / 哼歌：存在工程旁边的 loops/ 里
            "loop" => vec!["loop".into(), "edit".into(), "--project".into(), project_arg],
            // 歌手（练自己的声音）：歌手在页面里选；带着工程，这首歌的句子排在前面
            "singer" => vec!["singer".into(), "record".into(), "--for".into(), project_arg],
            // 波表音色：存在工程旁边的 yinse/ 里
            "synth" => vec!["yinse".into(), "edit".into(), "--project".into(), project_arg],
            "voice" => {
                let bank = self.voicebank.clone().ok_or("choose the voicebank folder first (on the home page)")?;
                let mut a = vec!["voice".into(), "record".into(), bank.display().to_string()];
                // 工程里有歌词：只录这首歌唱到的字；没有就是整张音节表
                if read_project(&project).is_ok_and(|p| !muser_engine::voice_record::syllables_of(&p).is_empty()) {
                    a.extend(["--for".into(), project_arg]);
                }
                a
            }
            _ => return Err(format!("no such page: {tool}")),
        };
        args.extend(["--port".into(), port_arg]);
        let log = std::env::temp_dir().join(format!("muser-studio-{tool}.log"));
        let out = std::fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut child = Command::new(exe)
            .args(&args)
            .env("MUSER_STUDIO_CHILD", "1")
            .stdin(Stdio::piped())
            .stdout(out)
            .stderr(err)
            .spawn()
            .map_err(|e| format!("cannot start muser {}: {e}", args.join(" ")))?;
        // 等它开始听端口（混音页先渲染一遍、Live 先起声卡：给足时间）；中途退出了就把它说的话带回来
        let t0 = std::time::Instant::now();
        loop {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            let said =
                || std::fs::read_to_string(&log).unwrap_or_default().lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("muser {} exited ({status}):\n{}", args.join(" "), said()));
            }
            if t0.elapsed().as_secs() > 120 {
                let _ = child.kill();
                return Err(format!("muser {} did not start within two minutes:\n{}", args.join(" "), said()));
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        self.tools.insert(tool, Tool { child, port, log });
        Ok(port)
    }

    fn state(&mut self) -> Value {
        let project = self.project.as_ref().map(|p| match read_project(p) {
            Ok(project) => {
                let sung = muser_engine::voice_record::syllables_of(&project).len();
                let meter = project.time_signature;
                let per_bar = f64::from(meter.numerator) * 4.0 / f64::from(meter.denominator);
                json!({
                    "path": p.display().to_string(),
                    "file": p.file_name().map(|n| n.to_string_lossy().into_owned()),
                    "name": project.name,
                    "tempo": project.tempo,
                    "bars": (project.duration_beats().0 / per_bar).ceil(),
                    "seconds": project.duration_beats().0 * 60.0 / project.tempo.max(1.0),
                    "tracks": project.tracks.iter().map(|t| json!({ "name": t.name, "instrument": t.instrument })).collect::<Vec<_>>(),
                    "syllables": sung,
                    "voicebank": project.tracks.iter().find_map(|t| t.instrument.trim().strip_prefix("ysvocal:").map(|f| muser_engine::ysvocal::resolve(f).display().to_string())),
                })
            }
            Err(e) => json!({ "path": p.display().to_string(), "error": e }),
        });
        let mut tools = serde_json::Map::new();
        for name in TOOLS {
            let running = self.tools.get_mut(name).and_then(|t| matches!(t.child.try_wait(), Ok(None)).then(|| (t.port, t.log.display().to_string())));
            if running.is_none() {
                self.tools.remove(name);
            }
            tools.insert(name.into(), running.map_or(Value::Null, |(port, log)| json!({ "url": format!("http://127.0.0.1:{port}/"), "log": log })));
        }
        // agent 起的 live（它把端口写在临时目录里）：还在的话页面上可以直接看
        let live = muser_engine::live_client::find_port(None)
            .ok()
            .filter(|&p| muser_engine::live_client::request(Some(p), "GET", "/api/status", None).is_ok())
            .map(|p| json!({ "url": format!("http://127.0.0.1:{p}/") }));
        tools.insert("live".into(), live.unwrap_or(Value::Null));
        json!({
            "project": project,
            "started": self.started.to_string(),
            "voicebank": self.voicebank.as_ref().map(|p| p.display().to_string()),
            "recent": self.recent.iter().filter(|p| Path::new(p).exists()).collect::<Vec<_>>(),
            "tools": tools,
            "cwd": std::env::current_dir().ok().map(|p| p.display().to_string()),
            "home": muser_engine::plugin::home_dir().map(|p| p.display().to_string()),
            // 放音源的文件夹（`$MUSER_YSVOCAL_PATH` 的头一个）：选音源文件夹时从这里看起
            "voices": muser_engine::ysvocal::roots().first().map(|p| p.display().to_string()),
        })
    }
}

fn read_project(path: &Path) -> Result<muser_core::Project, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(muser_core::Project::from_json(&text).map_err(|e| format!("{}: not a muser project ({e})", path.display()))?.at_file(path))
}

/// 一个 json 文件像不像工程：名字是 `.muser.json`，或者开头那一段里有 `"tracks"`。
fn looks_like_project(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name.ends_with(".muser.json") {
        return true;
    }
    let mut head = vec![0u8; 4096];
    let n = std::fs::File::open(path).and_then(|mut f| std::io::Read::read(&mut f, &mut head)).unwrap_or(0);
    let head = String::from_utf8_lossy(&head[..n]);
    head.contains("\"tracks\"") || head.contains("\"tempo\"")
}

pub(crate) use muser_engine::ysvocal::is_voicebank;

/// 一个文件夹里的子文件夹和工程文件（给"打开工程"、选音源文件夹用）。
fn browse(dir: &Path) -> Result<Value, String> {
    let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
    let (mut dirs, mut files, mut banks) = (Vec::new(), Vec::new(), Vec::new());
    for entry in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            // 音源里按音高分的子文件夹（A3、C4）不算：要选的是它上面那个
            if is_voicebank(&path) && muser_engine::voice_record::parse_note(&name).is_none() {
                banks.push(name.clone());
            }
            dirs.push(name);
        } else if name.to_lowercase().ends_with(".json") && looks_like_project(&path) {
            let modified =
                entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs());
            files.push(json!({ "name": name, "path": path.display().to_string(), "modified": modified }));
        }
    }
    dirs.sort_by_key(|d| d.to_lowercase());
    files.sort_by_key(|f| f["name"].as_str().unwrap_or_default().to_lowercase());
    Ok(json!({
        "dir": dir.display().to_string(),
        "parent": dir.parent().map(|p| p.display().to_string()),
        "dirs": dirs,
        "projects": files,
        "voicebanks": banks,
        "is_voicebank": is_voicebank(&dir),
    }))
}

#[derive(serde::Deserialize)]
struct PathBody {
    path: String,
}

#[derive(serde::Deserialize)]
struct ThemeBody {
    name: String,
}

/// 主题：现在是哪个、有哪些（名字和两个代表色，给页面画色块）、现在的样式。
fn theme_state() -> serde_json::Value {
    let pick = |vars: &str, key: &str, or: &str| vars.split(';').find_map(|kv| kv.strip_prefix(key)).unwrap_or(or).to_string();
    json!({
        "name": crate::web::theme_name(),
        "themes": crate::web::THEMES.iter().map(|(id, label, vars)| json!({ "id": id, "label": label, "accent": pick(vars, "--accent:", "#72e5c2"), "bg": pick(vars, "--bg:", "#080a11") })).collect::<Vec<_>>(),
        "css": crate::web::theme_css(),
    })
}

#[derive(serde::Deserialize)]
struct ToolBody {
    tool: String,
}

fn handle(mut req: tiny_http::Request, port: u16, studio: &Mutex<Studio>) {
    use tiny_http::Method;
    if !host_allowed(&req, port) {
        respond_json(req, 403, &json!({ "error": "only requests from the local page are accepted" }));
        return;
    }
    let url = req.url().to_string();
    let route = url.split('?').next().unwrap_or("").to_string();
    let err = |req: tiny_http::Request, e: String| respond_json(req, 400, &json!({ "error": e }));
    let tool_of = |name: &str| TOOLS.iter().copied().find(|t| *t == name).ok_or_else(|| format!("no such page: {name}"));
    match (req.method(), route.as_str()) {
        (Method::Get, "/") => {
            let r = tiny_http::Response::from_string(crate::web::themed(PAGE))
                .with_header(header("Content-Type", "text/html; charset=utf-8"))
                .with_header(header("Cache-Control", "no-store"));
            let _ = req.respond(r);
        }
        (Method::Get, "/favicon.ico") => {
            let _ = req.respond(tiny_http::Response::empty(204));
        }
        (Method::Get, "/api/state") => {
            let state = studio.lock().unwrap().state();
            respond_json(req, 200, &state);
        }
        (Method::Get, "/api/theme") => respond_json(req, 200, &theme_state()),
        (Method::Post, "/api/theme") => match read_body::<ThemeBody>(&mut req).and_then(|b| crate::web::set_theme(&b.name)) {
            Ok(()) => respond_json(req, 200, &theme_state()),
            Err(e) => err(req, e),
        },
        (Method::Get, "/api/browse") => {
            let q = query(&url);
            let dir = q.get("dir").map(|d| percent_decode(d)).filter(|d| !d.is_empty());
            let dir = dir.map(|d| expand(&d)).or_else(|| std::env::current_dir().ok()).unwrap_or_default();
            match browse(&dir) {
                Ok(v) => respond_json(req, 200, &v),
                Err(e) => err(req, e),
            }
        }
        (Method::Post, "/api/open") => match read_body::<PathBody>(&mut req) {
            Ok(b) => {
                let mut s = studio.lock().unwrap();
                match s.open(&expand(&b.path)) {
                    Ok(()) => {
                        let state = s.state();
                        respond_json(req, 200, &state);
                    }
                    Err(e) => err(req, e),
                }
            }
            Err(e) => err(req, e),
        },
        (Method::Post, "/api/voicebank") => match read_body::<PathBody>(&mut req) {
            Ok(b) => {
                let mut s = studio.lock().unwrap();
                s.stop("voice");
                let dir = expand(&b.path);
                if !dir.is_dir() {
                    drop(s);
                    return err(req, format!("{}: not a folder", dir.display()));
                }
                s.voicebank = Some(dir.canonicalize().unwrap_or(dir));
                s.remember();
                let state = s.state();
                respond_json(req, 200, &state);
            }
            Err(e) => err(req, e),
        },
        // 在浏览到的文件夹里新建一个（放新的音源）
        (Method::Post, "/api/mkdir") => match read_body::<PathBody>(&mut req) {
            Ok(b) => {
                let path = expand(&b.path);
                match std::fs::create_dir(&path) {
                    Ok(()) => respond_json(req, 200, &json!({ "path": path.display().to_string() })),
                    Err(e) => err(req, format!("{}: {e}", path.display())),
                }
            }
            Err(e) => err(req, e),
        },
        (Method::Post, "/api/start") => match read_body::<ToolBody>(&mut req).and_then(|b| tool_of(&b.tool)) {
            Ok(tool) => {
                let mut s = studio.lock().unwrap();
                match s.start(tool) {
                    Ok(p) => respond_json(req, 200, &json!({ "url": format!("http://127.0.0.1:{p}/") })),
                    Err(e) => err(req, e),
                }
            }
            Err(e) => err(req, e),
        },
        (Method::Post, "/api/stop") => match read_body::<ToolBody>(&mut req).and_then(|b| tool_of(&b.tool)) {
            Ok(tool) => {
                let mut s = studio.lock().unwrap();
                s.stop(tool);
                let state = s.state();
                respond_json(req, 200, &state);
            }
            Err(e) => err(req, e),
        },
        _ => respond_json(req, 404, &json!({ "error": "not found" })),
    }
}

/// 网址里的 `%XX` 和 `+`。
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()).is_some() => {
                out.push(u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("20"), 16).unwrap_or(b' '));
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn serve(project: Option<&str>, port: u16, open: bool) -> Result<()> {
    let mut studio = Studio::load();
    if let Some(p) = project {
        studio.open(&expand(p)).map_err(|e| anyhow!(e))?;
    }
    let (server, port) = crate::web::bind(port)?;
    let url = format!("http://127.0.0.1:{port}/");
    println!("muser studio started: {url}  (local only, no auth; Ctrl+C to quit)");
    match &studio.project {
        Some(p) => println!("project: {}", p.display()),
        None => println!("no project yet: open one on the page"),
    }
    if open {
        crate::web::open_browser(&url);
    }
    let (server, studio) = (Arc::new(server), Arc::new(Mutex::new(studio)));
    for req in server.incoming_requests() {
        let studio = studio.clone();
        std::thread::spawn(move || handle(req, port, &studio));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_paths_in_urls() {
        assert_eq!(percent_decode("%2FUsers%2Fme%2Fmy+songs%2F%E6%AD%8C"), "/Users/me/my songs/歌");
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn lists_projects_and_folders() {
        let d = std::env::temp_dir().join(format!("muser-studio-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a.muser.json"), "{}").unwrap();
        std::fs::write(d.join("b.json"), r#"{"name":"x","tempo":120,"tracks":[]}"#).unwrap();
        std::fs::write(d.join("c.json"), r#"{"format":"yinse"}"#).unwrap();
        std::fs::write(d.join("notes.txt"), "x").unwrap();
        let v = browse(&d).unwrap();
        assert_eq!(v["dirs"], json!(["sub"]));
        assert_eq!(v["projects"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["a.muser.json", "b.json"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
