use axum::body::Bytes;
use axum::extract::{Multipart, State};
use axum::http::{header::CONTENT_TYPE, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock};
use tempfile::NamedTempFile;
use walkdir::WalkDir;

const HTML: &str = include_str!("../codemap.html");
const THREE_JS: &[u8] = include_bytes!("../vendor/three.module.min.js");
const ORBIT_JS: &[u8] = include_bytes!("../vendor/addons/controls/OrbitControls.js");
const MAX_FILES: usize = 20_000;
const MAX_TEXT_FILE: u64 = 600_000;
const TEXT_BUDGET: u64 = 60_000_000;

static SKIP: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        ".git", ".ssh", ".aws", ".gnupg", "node_modules", "target", "dist", "build", "out",
        "vendor", ".venv", "venv", "__pycache__", ".next", ".gradle", ".idea", "coverage",
        "Pods", "obj",
    ]
    .into_iter()
    .collect()
});

static BINARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.(png|jpe?g|gif|webp|ico|wav|mp3|mp4|mid|ttf|otf|woff2?|zip|gz|pdf|exe|dll|so|dylib|bin|class|jar|wasm)$").unwrap()
});
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|/)(\.env[^/]*|id_rsa|id_ed25519)$|\.(pem|key|pfx|p12)$|(^|/)(credentials|secrets?)(\.[a-z]+)?$").unwrap()
});
static URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(https?://|ssh://|git@)[\w.@:/~+-]+$").unwrap()
});
static HOST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z0-9_][\w.-]*(@[A-Za-z0-9_][\w.-]*)?$").unwrap()
});
static REMOTE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^((?:[\w.-]+@)?[\w.-]{2,}):([/~].*)$").unwrap()
});
static TREE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(https://(?:github\.com/[\w.-]+/[\w.-]+|huggingface\.co/(?:(?:datasets|spaces)/)?[\w.-]+(?:/[\w.-]+)?))/tree/([\w.-]+)/?$").unwrap()
});

#[derive(Clone)]
struct AppState {
    target: String,
    port: u16,
    html: Arc<String>,
}

#[derive(Serialize, Clone)]
struct FileEntry {
    p: String,
    size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

type ApiError = (StatusCode, Json<Value>);

fn api_error(status: StatusCode, message: impl Into<String>) -> ApiError {
    (status, Json(json!({ "error": message.into() })))
}

fn allowed(headers: &HeaderMap, port: u16) -> bool {
    let expected_host = format!("127.0.0.1:{port}");
    if headers.get("host").and_then(|v| v.to_str().ok()) != Some(expected_host.as_str()) {
        return false;
    }
    if headers.get("x-codemap").and_then(|v| v.to_str().ok()) != Some("1") {
        return false;
    }
    if let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) {
        let expected_origin = format!("http://127.0.0.1:{port}");
        if origin != expected_origin {
            return false;
        }
    }
    true
}

fn check_allowed(headers: &HeaderMap, port: u16) -> Result<(), ApiError> {
    if allowed(headers, port) {
        Ok(())
    } else {
        Err(api_error(StatusCode::FORBIDDEN, "refused"))
    }
}

fn collect(root: &Path) -> Vec<FileEntry> {
    let mut files = Vec::new();
    let mut budget = TEXT_BUDGET;
    let walker = WalkDir::new(root).sort_by_file_name().into_iter().filter_entry(|e| {
        e.file_name()
            .to_str()
            .map(|name| !SKIP.contains(name))
            .unwrap_or(true)
    });
    for entry in walker.flatten() {
        if !entry.file_type().is_file() || entry.path_is_symlink() {
            continue;
        }
        let path = entry.path();
        let Ok(rel_path) = path.strip_prefix(root) else {
            continue;
        };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let mut file = FileEntry {
            p: rel.clone(),
            size,
            text: None,
        };
        if !BINARY.is_match(&rel)
            && !SECRET.is_match(&rel)
            && size < MAX_TEXT_FILE
            && budget > 0
        {
            if let Ok(bytes) = fs::read(path) {
                budget = budget.saturating_sub(size);
                file.text = Some(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
        files.push(file);
        if files.len() >= MAX_FILES {
            break;
        }
    }
    files
}

fn strip_common_top(files: &mut [FileEntry]) {
    let Some(first) = files.first() else {
        return;
    };
    let Some(top) = first.p.split('/').next() else {
        return;
    };
    if top.is_empty() || !files.iter().all(|f| f.p.starts_with(&format!("{top}/"))) {
        return;
    }
    let prefix = format!("{top}/");
    for file in files {
        file.p = file.p.strip_prefix(&prefix).unwrap_or(&file.p).to_string();
    }
}

fn open_server(host: &str, folder: &str, port: &str) -> Result<Value, String> {
    if !HOST_RE.is_match(host) || folder.is_empty() || (!port.is_empty() && !port.chars().all(|c| c.is_ascii_digit())) {
        return Err("give the server as user@host and a folder path".into());
    }
    let skip_list: Vec<&str> = SKIP.iter().copied().collect();
    let script = format!(
        r#"import json, os, re, sys
from pathlib import Path
SKIP = {skip:?}
BINARY = re.compile({binary:?}, re.I)
SECRET = re.compile({secret:?}, re.I)
def collect(root):
    files, budget = [], 60_000_000
    for folder, dirs, names in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in SKIP)
        for name in sorted(names):
            path = Path(folder, name)
            if path.is_symlink() or not path.is_file():
                continue
            rel = path.relative_to(root).as_posix()
            size = path.stat().st_size
            entry = {{"p": rel, "size": size}}
            if not BINARY.search(rel) and not SECRET.search(rel) and size < 600_000 and budget > 0:
                try:
                    entry["text"] = path.read_text("utf-8", errors="replace")
                    budget -= size
                except OSError:
                    pass
            files.append(entry)
            if len(files) >= 20000:
                return files
    return files
root = Path({folder:?}).expanduser().resolve()
if not root.is_dir():
    sys.exit('no such folder on the server: ' + str(root))
sys.stdout.write(json.dumps({{"name": root.name or "root", "files": collect(root)}}))
"#,
        skip = skip_list,
        binary = BINARY.as_str(),
        secret = SECRET.as_str(),
        folder = folder,
    );
    let mut command = Command::new("ssh");
    command.args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=20"]);
    if !port.is_empty() {
        command.args(["-p", port]);
    }
    command.args(["--", host, "python3", "-"]);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(script.as_bytes()).map_err(|e| e.to_string())?;
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut error = stderr.lines().last().unwrap_or("ssh failed").to_string();
        if error.contains("Host key verification") {
            error.push_str(" Connect once with ssh in a terminal to accept the server's key.");
        }
        return Err(error);
    }
    serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())
}

fn open_target(target: &str) -> Result<Value, String> {
    let mut target = target.to_string();
    if let Some(rest) = target.strip_prefix("hf:") {
        target = format!("https://huggingface.co/{rest}");
    }
    if target.starts_with("github.com/") || target.starts_with("huggingface.co/") {
        target = format!("https://{target}");
    }
    if URL_RE.is_match(&target) {
        let mut target = target.trim_end_matches('/').to_string();
        let mut branch: Vec<String> = Vec::new();
        if let Some(caps) = TREE_RE.captures(&target) {
            let new_target = caps[1].to_string();
            let branch_name = caps[2].to_string();
            target = new_target;
            branch.push("--branch".into());
            branch.push(branch_name);
        }
        let name = target
            .split('/')
            .next_back()
            .unwrap_or("repo")
            .split(':')
            .next_back()
            .unwrap_or("repo")
            .trim_end_matches(".git");
        let name = if name.is_empty() { "repo" } else { name };
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let dest = tmp.path().join("repo");
        let mut command = Command::new("git");
        command.args(["clone", "--depth", "1"]);
        command.args(&branch);
        command.args(["--", &target, dest.to_str().unwrap_or("repo")]);
        command.env("GIT_TERMINAL_PROMPT", "0");
        command.env("GIT_LFS_SKIP_SMUDGE", "1");
        let output = command.output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(stderr.lines().last().unwrap_or("git clone failed").to_string());
        }
        return Ok(json!({ "name": name, "files": collect(&dest) }));
    }
    if let Some(caps) = REMOTE_RE.captures(&target) {
        if !Path::new(&target).exists() {
            return open_server(&caps[1], &caps[2], "");
        }
    }
    let root = PathBuf::from(&target).canonicalize().map_err(|e| e.to_string())?;
    if !root.is_dir() {
        return Err(format!("not a folder or repo URL: {target}"));
    }
    let name = root.file_name().and_then(|n| n.to_str()).unwrap_or("root");
    Ok(json!({ "name": name, "files": collect(&root) }))
}

fn mask_bytes(out: &mut [u8], a: usize, b: usize) {
    for byte in &mut out[a..b] {
        if *byte != b'\n' && *byte != b'\r' {
            *byte = b' ';
        }
    }
}

fn strip_comments(text: &str, ext: &str) -> String {
    let line_markers: &[&str] = match ext {
        ".py" | ".sh" | ".bash" | ".zsh" | ".yaml" | ".yml" | ".toml" | ".rb" | ".rake"
        | ".gemspec" | ".ps1" | ".psm1" | ".psd1" | ".pl" | ".pm" | ".r" | ".ex" | ".exs"
        | ".erl" | ".hrl" => &["#"],
        ".rs" | ".ts" | ".tsx" | ".js" | ".jsx" | ".mjs" | ".cjs" | ".java" | ".c"
        | ".h" | ".cc" | ".cpp" | ".hpp" | ".cxx" | ".hxx" | ".hh" | ".cs" | ".go"
        | ".swift" | ".kt" | ".kts" | ".scala" | ".sc" | ".dart" | ".groovy" | ".gradle"
        | ".mm" | ".php" => &["//"],
        ".sql" | ".sqlite" | ".sqlite3" | ".lua" | ".hs" | ".lhs" => &["--"],
        ".css" | ".scss" | ".less" => &[],
        _ => return text.to_string(),
    };
    let block: Option<(&str, &str)> = match ext {
        ".html" | ".htm" | ".xml" | ".svg" => Some(("<!--", "-->")),
        ".py" | ".sh" | ".bash" | ".zsh" | ".yaml" | ".yml" | ".toml" | ".rb" | ".rake"
        | ".gemspec" | ".ps1" | ".psm1" | ".psd1" | ".pl" | ".pm" | ".r" | ".ex" | ".exs"
        | ".erl" | ".hrl" => None,
        _ => Some(("/*", "*/")),
    };
    let bytes = text.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    let n = bytes.len();
    while i < n {
        if ext != ".css" && ext != ".scss" && ext != ".less"
            && bytes[i..].starts_with(b"///")
        {
            let mut j = i + 3;
            while j < n && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j < n && bytes[j] == b'<' {
                let end = bytes[i..].iter().position(|&b| b == b'\n').map(|x| i + x).unwrap_or(n);
                i = end;
                continue;
            }
        }
        for marker in line_markers {
            if bytes[i..].starts_with(marker.as_bytes()) {
                let end = bytes[i..].iter().position(|&b| b == b'\n').map(|x| i + x).unwrap_or(n);
                mask_bytes(&mut out, i, end);
                i = end;
                break;
            }
        }
        if i >= n {
            break;
        }
        if let Some((start, end)) = block {
            if bytes[i..].starts_with(start.as_bytes()) {
                let close = bytes[i + start.len()..]
                    .windows(end.len())
                    .position(|w| w == end.as_bytes())
                    .map(|x| i + start.len() + x + end.len())
                    .unwrap_or(n);
                mask_bytes(&mut out, i, close);
                i = close;
                continue;
            }
        }
        let ch = bytes[i];
        if ch == b'"' || ch == b'\'' || ch == b'`' {
            let quote = ch;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn clean_comments(root: &Path) -> Result<Value, String> {
    let mut cleaned = Vec::new();
    let walker = WalkDir::new(root).sort_by_file_name().into_iter().filter_entry(|e| {
        e.file_name()
            .to_str()
            .map(|name| !SKIP.contains(name))
            .unwrap_or(true)
    });
    for entry in walker.flatten() {
        if !entry.file_type().is_file() || entry.path_is_symlink() {
            continue;
        }
        let path = entry.path();
        let ext = path.extension().and_then(|e| e.to_str()).map(|e| format!(".{}", e.to_lowercase())).unwrap_or_default();
        let rel = path.strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        if BINARY.is_match(&rel) || SECRET.is_match(&rel) {
            continue;
        }
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        let stripped = strip_comments(&text, &ext);
        if stripped != text {
            fs::write(path, stripped).map_err(|e| e.to_string())?;
            cleaned.push(rel);
        }
    }
    Ok(json!({ "cleaned": cleaned.len(), "files": cleaned }))
}

fn extract_zip(zip_path: &Path, name: &str) -> Result<Value, String> {
    let file = File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let out_path = tmp.path().join(enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out_file = File::create(&out_path).map_err(|e| e.to_string())?;
        io::copy(&mut entry, &mut out_file).map_err(|e| e.to_string())?;
    }
    let mut files = collect(tmp.path());
    strip_common_top(&mut files);
    Ok(json!({ "name": name, "files": files }))
}

async fn index(State(state): State<AppState>) -> Html<String> {
    Html(state.html.to_string())
}

async fn three_js() -> impl IntoResponse {
    ([(CONTENT_TYPE, "application/javascript; charset=utf-8")], Bytes::from_static(THREE_JS))
}

async fn orbit_js() -> impl IntoResponse {
    ([(CONTENT_TYPE, "application/javascript; charset=utf-8")], Bytes::from_static(ORBIT_JS))
}

async fn ping(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    check_allowed(&headers, state.port)?;
    Ok(Json(json!({ "target": state.target })))
}

async fn initial(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    check_allowed(&headers, state.port)?;
    if state.target.is_empty() {
        return Err(api_error(StatusCode::NOT_FOUND, "not found"));
    }
    let target = state.target.clone();
    let result = tokio::task::spawn_blocking(move || open_target(&target))
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    result
        .map(Json)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}

async fn repo(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    check_allowed(&headers, state.port)?;
    if let Some(ssh) = body.get("ssh") {
        let host = ssh.get("host").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let path = ssh.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let port = ssh.get("port").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let result = tokio::task::spawn_blocking(move || open_server(&host, &path, &port))
            .await
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        return result
            .map(Json)
            .map_err(|e| api_error(StatusCode::BAD_REQUEST, e));
    }
    let mut url = body.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if Regex::new(r"^[\w.-]+/[\w.-]+$").unwrap().is_match(&url) {
        url = format!("https://github.com/{url}");
    }
    if !(url.starts_with("hf:")
        || url.starts_with("github.com/")
        || url.starts_with("huggingface.co/")
        || URL_RE.is_match(&url))
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "use a GitHub, Hugging Face or git URL",
        ));
    }
    let result = tokio::task::spawn_blocking(move || open_target(&url))
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    result
        .map(Json)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}

async fn upload_zip(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Json<Value>, ApiError> {
    check_allowed(&headers, state.port)?;
    let mut temp = NamedTempFile::new()
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut filename = "upload".to_string();
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?
    {
        if field.name() == Some("file") {
            if let Some(name) = field.file_name() {
                filename = name.to_string();
            }
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?
            {
                temp.write_all(&chunk)
                    .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            }
        }
    }
    let name = filename.trim_end_matches(".zip").to_string();
    let path = temp.path().to_path_buf();
    let result = tokio::task::spawn_blocking(move || extract_zip(&path, &name))
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    result
        .map(Json)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}

async fn clean(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    check_allowed(&headers, state.port)?;
    if state.target.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "no local target to clean"));
    }
    let target = state.target.clone();
    let result = tokio::task::spawn_blocking(move || {
        let root = PathBuf::from(&target).canonicalize().map_err(|e| e.to_string())?;
        if !root.is_dir() {
            return Err(format!("not a local folder: {target}"));
        }
        clean_comments(&root)
    })
    .await
    .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    result
        .map(Json)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}

async fn fallback() -> impl IntoResponse {
    api_error(StatusCode::NOT_FOUND, "not found")
}

fn main() {
    let target = std::env::args().nth(1).unwrap_or_default();
    let html = HTML.to_string();
    let port: u16 = std::env::var("CODEMAP_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let std_listener = std::net::TcpListener::bind(("127.0.0.1", port))
        .expect("bind 127.0.0.1");
    std_listener.set_nonblocking(true).expect("nonblocking");
    let port = std_listener.local_addr().unwrap().port();
    let state = AppState {
        target,
        port,
        html: Arc::new(html),
    };
    let app = Router::new()
        .route("/", get(index))
        .route("/vendor/three.module.min.js", get(three_js))
        .route("/vendor/addons/controls/OrbitControls.js", get(orbit_js))
        .route("/api/ping", get(ping))
        .route("/api/initial", get(initial))
        .route("/api/repo", post(repo))
        .route("/api/upload/zip", post(upload_zip))
        .fallback(fallback)
        .with_state(state);
    let address = format!("http://127.0.0.1:{port}/");
    println!("codemap is running at {address}");
    let server = std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(std_listener).expect("listener");
            if let Err(e) = axum::serve(listener, app).await {
                eprintln!("server error: {e}");
            }
        });
    });
    if std::env::var_os("CODEMAP_NO_BROWSER").is_some() {
        let _ = server.join();
        return;
    }
    if std::env::var_os("CODEMAP_BROWSER").is_some() {
        let _ = webbrowser::open(&address);
        let _ = server.join();
        return;
    }
    let event_loop = tao::event_loop::EventLoop::new();
    let window = tao::window::WindowBuilder::new()
        .with_title("codemap")
        .with_inner_size(tao::dpi::LogicalSize::new(1280.0, 860.0))
        .build(&event_loop)
        .expect("window");
    let _webview = wry::WebViewBuilder::new(&window)
        .with_url(&address)
        .build()
        .expect("webview");
    event_loop.run(move |event, _, control_flow| {
        *control_flow = tao::event_loop::ControlFlow::Wait;
        if let tao::event::Event::WindowEvent {
            event: tao::event::WindowEvent::CloseRequested,
            ..
        } = event
        {
            *control_flow = tao::event_loop::ControlFlow::Exit;
        }
    });
}
