//! `muser view` / `muser poly edit` 共用的本地网页服务小工具。
//!
//! 服务只绑定 127.0.0.1；[`host_allowed`] 再拒绝 Host / Origin 不是本机的请求（防 DNS rebinding）。

use std::collections::BTreeMap;

use serde_json::Value;

/// 在 127.0.0.1 上监听 `port`；被占用时依次试后面 20 个端口。返回服务和实际端口。
pub(crate) fn bind(port: u16) -> anyhow::Result<(tiny_http::Server, u16)> {
    // 由 `muser studio` 起的：标准输入接在它的管道上，它没了（读到结尾）这里就跟着退出，不留下占着端口的进程。
    if std::env::var_os("MUSER_STUDIO_CHILD").is_some() {
        std::thread::spawn(|| {
            let mut sink = Vec::new();
            let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
            std::process::exit(0);
        });
    }
    let mut last = None;
    for p in (port..=port.saturating_add(20)).take(21) {
        match tiny_http::Server::http(("127.0.0.1", p)) {
            Ok(s) => {
                if p != port {
                    println!("port {port} is in use, using {p}");
                }
                return Ok((s, p));
            }
            Err(e) => last = Some(e),
        }
    }
    Err(anyhow::anyhow!("cannot listen on 127.0.0.1:{port} (or the next 20 ports): {}", last.map(|e| e.to_string()).unwrap_or_default()))
}

pub(crate) fn header(name: &str, value: &str) -> tiny_http::Header {
    tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("合法的 header")
}

pub(crate) fn respond_json(req: tiny_http::Request, status: u16, v: &Value) {
    let r = tiny_http::Response::from_string(v.to_string())
        .with_status_code(status)
        .with_header(header("Content-Type", "application/json; charset=utf-8"))
        .with_header(header("Cache-Control", "no-store"));
    let _ = req.respond(r);
}

/// 只接受发往本机地址的请求（防 DNS rebinding：别的网站把域名解析到 127.0.0.1 来调用本服务）。
pub(crate) fn host_allowed(req: &tiny_http::Request, port: u16) -> bool {
    let ok = |v: &str| v == format!("127.0.0.1:{port}") || v == format!("localhost:{port}");
    let get = |name: &str| req.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name)).map(|h| h.value.as_str().to_string());
    let host_ok = get("Host").is_some_and(|h| ok(&h));
    let origin_ok = get("Origin").is_none_or(|o| o.strip_prefix("http://").is_some_and(ok));
    host_ok && origin_ok
}

pub(crate) fn query(url: &str) -> BTreeMap<String, String> {
    url.split_once('?')
        .map(|(_, q)| q.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect())
        .unwrap_or_default()
}

pub(crate) fn read_body<T: serde::de::DeserializeOwned>(req: &mut tiny_http::Request) -> Result<T, String> {
    let mut body = String::new();
    std::io::Read::read_to_string(&mut req.as_reader(), &mut body).map_err(|_| "failed to read the request".to_string())?;
    if body.trim().is_empty() {
        body = "{}".into();
    }
    serde_json::from_str(&body).map_err(|e| format!("malformed request: {e}"))
}

/// 用系统浏览器打开 `url`；打不开时提示手动打开。
pub(crate) fn open_browser(url: &str) {
    let (opener, mut cmd) = if cfg!(target_os = "macos") {
        ("open", std::process::Command::new("open"))
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", ""]);
        ("start", c)
    } else {
        ("xdg-open", std::process::Command::new("xdg-open"))
    };
    if let Err(e) = cmd.arg(url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn() {
        eprintln!("[muser] cannot open a browser ({opener}: {e}); open {url} manually");
    }
}

// —— 主题 ——
//
// 各个页面的颜色都走同一套变量（--bg --panel --line --text --dim --faint --accent --accent-2 …）。主题是这套变量的另一组值，
// 页面发出去的时候接在页面自己的样式后面（[`themed`]）；选了哪个记在用户配置目录的 `theme` 文件里（各页面是各自的端口，
// 浏览器里记的东西彼此看不见，所以记在这边）。配置目录里的 `theme.css` 是用户自己的，接在最后，什么都能盖。
// 这是第一档：页面骨架的颜色（背景、面板、线、文字、强调色）跟着换；画布里按轨分的颜色、少数写死的颜色不动。

/// 内置的主题：(名字, 显示的名字, 变量)。第一个是页面自己的颜色，什么都不盖。
pub(crate) const THEMES: &[(&str, &str, &str)] = &[
    ("midnight", "Midnight", ""),
    (
        "graphite",
        "Graphite",
        "--bg:#0b0b0d;--panel:rgba(24,24,27,.92);--panel-2:#111114;--surface:#17171b;--line:#2a2a30;--line-hi:#3d3d46;--text:#f2f2f4;--dim:#9c9ca6;--faint:#686871;--accent:#9ecbff;--accent-2:#c3a6ff;--button:#1b1b20;--button-hover:#25252b;--button-line:#55555f;--on-accent:#0b1118;",
    ),
    (
        "ocean",
        "Ocean",
        "--bg:#06101a;--panel:rgba(12,26,40,.92);--panel-2:#0a1622;--surface:#0e1d2c;--line:#1d3247;--line-hi:#2b4864;--text:#eef6ff;--dim:#8aa3ba;--faint:#58708a;--accent:#5cc8ff;--accent-2:#7f95ff;--button:#10202f;--button-hover:#162a3d;--button-line:#3d6183;--on-accent:#04121c;",
    ),
    (
        "ember",
        "Ember",
        "--bg:#120b08;--panel:rgba(34,23,18,.92);--panel-2:#180f0b;--surface:#20150f;--line:#3a2a22;--line-hi:#553c2f;--text:#fbf3ee;--dim:#b39c90;--faint:#7c665b;--accent:#ff9d5c;--accent-2:#ffcf6b;--button:#241812;--button-hover:#2f2018;--button-line:#6b4b3b;--on-accent:#1c0d04;",
    ),
    (
        "forest",
        "Forest",
        "--bg:#08110c;--panel:rgba(16,30,22,.92);--panel-2:#0b1710;--surface:#102016;--line:#213a2b;--line-hi:#31543f;--text:#f0f8f2;--dim:#8fab99;--faint:#5d7868;--accent:#8fe07a;--accent-2:#d6e36b;--button:#12231a;--button-hover:#182d22;--button-line:#3f6a50;--on-accent:#06140a;",
    ),
    (
        "rose",
        "Rose",
        "--bg:#120911;--panel:rgba(32,18,30,.92);--panel-2:#180c16;--surface:#20111e;--line:#3a2338;--line-hi:#553351;--text:#fbf0f8;--dim:#b394ad;--faint:#7c6078;--accent:#ff7eb6;--accent-2:#b28cff;--button:#241322;--button-hover:#2f1a2c;--button-line:#6c4267;--on-accent:#1c0612;",
    ),
];

fn theme_file() -> std::path::PathBuf {
    muser_engine::profile::config_dir().join("theme")
}

/// 现在选的主题（没选过、文件里写的不认识：第一个）。
pub(crate) fn theme_name() -> String {
    let name = std::fs::read_to_string(theme_file()).unwrap_or_default();
    let name = name.trim();
    THEMES.iter().find(|t| t.0 == name).unwrap_or(&THEMES[0]).0.to_string()
}

pub(crate) fn set_theme(name: &str) -> Result<(), String> {
    let theme = THEMES
        .iter()
        .find(|t| t.0 == name)
        .ok_or_else(|| format!("no such theme: {name} (there are: {})", THEMES.iter().map(|t| t.0).collect::<Vec<_>>().join(", ")))?;
    let file = theme_file();
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(&file, theme.0).map_err(|e| format!("{}: {e}", file.display()))
}

/// 现在这个主题的样式：变量，加上用户自己的 `theme.css`（有的话）。
pub(crate) fn theme_css() -> String {
    let name = theme_name();
    let vars = THEMES.iter().find(|t| t.0 == name).map_or("", |t| t.2);
    let mut css = if vars.is_empty() { String::new() } else { format!(":root{{{vars}}}") };
    if let Ok(own) = std::fs::read_to_string(muser_engine::profile::config_dir().join("theme.css")) {
        // 嵌在页面里的 <style> 里：不让它提前把标签关掉
        css.push('\n');
        css.push_str(&own.replace("</", "<\\/"));
    }
    css
}

/// 页面发出去之前接上主题：样式放在 `<head>` 的最后（盖过页面自己的变量），外面（muser studio）换了主题时发消息过来，就地换掉。
/// `muserColor("--accent", 0.3)` 给画布用（画布不认 CSS 变量）：读现在的变量，带上透明度。
pub(crate) fn themed(page: &str) -> String {
    let add = format!(
        r#"<style id="muser-theme">{}</style>
<script>
(() => {{
  let cache = {{}};
  window.muserColor = (name, alpha) => {{
    const key = name + "/" + alpha; if (cache[key]) return cache[key];
    const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
    let out = v;
    if (alpha !== undefined) {{
      const m = /^#([0-9a-f]{{3}}|[0-9a-f]{{6}})$/i.exec(v);
      if (m) {{ const h = m[1].length === 3 ? [...m[1]].map((c) => c + c).join("") : m[1]; out = `rgba(${{parseInt(h.slice(0, 2), 16)}},${{parseInt(h.slice(2, 4), 16)}},${{parseInt(h.slice(4, 6), 16)}},${{alpha}})`; }}
    }}
    return (cache[key] = out);
  }};
  window.addEventListener("message", (e) => {{
    if (e.source !== window.parent || !e.data || typeof e.data.muserTheme !== "string") return;
    document.getElementById("muser-theme").textContent = e.data.muserTheme; cache = {{}};
    window.dispatchEvent(new Event("resize"));   // 画布重画一遍
  }});
}})();
</script>
</head>"#,
        theme_css()
    );
    page.replacen("</head>", &add, 1)
}
