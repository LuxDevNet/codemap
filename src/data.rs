// Data layer: walk a folder/repo/zip into FileEntrys, then derive the graph
// (tree, edges, tests) exactly like the web engine does, in Rust.

use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_FILES: usize = 20_000;
pub const MAX_TEXT_FILE: u64 = 600_000;
pub const TEXT_BUDGET: u64 = 60_000_000;

static SKIP: &[&str] = &[
    ".git", ".ssh", ".aws", ".gnupg", "node_modules", "target", "dist", "build", "out", "vendor",
    ".venv", "venv", "__pycache__", ".next", ".gradle", ".idea", "coverage", "Pods", "obj",
];

fn binary_re() -> Regex {
    Regex::new(r"(?i)\.(png|jpe?g|gif|webp|ico|wav|mp3|mp4|mid|ttf|otf|woff2?|zip|gz|pdf|exe|dll|so|dylib|bin|class|jar|wasm)$").unwrap()
}
fn secret_re() -> Regex {
    Regex::new(r"(?i)(^|/)(\.env[^/]*|id_rsa|id_ed25519)$|\.(pem|key|pfx|p12)$|(^|/)(credentials|secrets?)(\.[a-z]+)?$").unwrap()
}

#[derive(Clone, serde::Serialize)]
pub struct FileEntry {
    pub p: String,
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

pub fn collect(root: &Path) -> Vec<FileEntry> {
    let bin = binary_re();
    let secret = secret_re();
    let mut files = Vec::new();
    let mut budget = TEXT_BUDGET;
    let walker = walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            e.file_name()
                .to_str()
                .map(|n| !SKIP.contains(&n))
                .unwrap_or(true)
        });
    for entry in walker.flatten() {
        if !entry.file_type().is_file() || entry.path_is_symlink() {
            continue;
        }
        let rel = match entry.path().strip_prefix(root) {
            Ok(p) => p.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let mut text = None;
        if !bin.is_match(&rel) && !secret.is_match(&rel) && size < MAX_TEXT_FILE && budget > 0 {
            if let Ok(bytes) = fs::read(entry.path()) {
                budget = budget.saturating_sub(size);
                text = Some(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
        files.push(FileEntry { p: rel, size, text });
        if files.len() >= MAX_FILES {
            break;
        }
    }
    files
}

pub fn collect_zip(path: &Path) -> Result<(String, Vec<FileEntry>), String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut names = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(enclosed) = entry.enclosed_name() else { continue };
        let out = tmp.path().join(&enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        {
            use std::io::Write as _;
            let Ok(mut out_file) = std::fs::File::create(&out) else { continue };
            let _ = out_file.write_all(
                &{
                    let mut buf = Vec::new();
                    use std::io::Read as _;
                    let _ = entry.read_to_end(&mut buf);
                    buf
                },
            );
        }
        names.push(enclosed.to_string_lossy().replace('\\', "/"));
    }
    // name: first common top folder, else the zip file name
    let mut name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "zip".into());
    if let Some(top) = names.first().and_then(|n| n.split('/').next()) {
        if !top.is_empty() && names.iter().all(|n| n.starts_with(&format!("{top}/"))) {
            name = top.to_string();
        }
    }
    let files = collect(tmp.path());
    Ok((name, files))
}

pub fn open_repo(url: &str) -> Result<(String, Vec<FileEntry>), String> {
    let url = url.trim().trim_end_matches('/');
    let name = url
        .rsplit('/')
        .next()
        .unwrap_or("repo")
        .trim_end_matches(".git")
        .to_string();
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let dest = tmp.path().join("repo");
    let status = std::process::Command::new("git")
        .args(["clone", "--depth", "1", "--", url])
        .arg(&dest)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .output()
        .map_err(|e| e.to_string())?;
    if !status.status.success() {
        let err = String::from_utf8_lossy(&status.stderr);
        return Err(err.lines().last().unwrap_or("git clone failed").into());
    }
    Ok((name, collect(&dest)))
}

// ---------------------------------------------------------------- graph model

#[derive(Clone, serde::Serialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub line: usize,
    pub code: String,
}

#[derive(Clone, serde::Serialize)]
pub struct TestCase {
    pub name: String,
    pub line: usize,
    pub result: Option<String>,
}

#[derive(Clone, serde::Serialize)]
pub struct TestFile {
    pub file: String,
    pub cases: Vec<TestCase>,
    pub asserts: usize,
    pub status: String,
}

pub struct Graph {
    pub name: String,
    pub files: Vec<FileEntry>,
    pub edges: Vec<Edge>,
    pub tests: Vec<TestFile>,
    pub out: HashMap<String, Vec<usize>>,
    pub inn: HashMap<String, Vec<usize>>,
    pub test_by: HashMap<String, usize>,
}

pub struct TreeNode {
    pub name: String,
    pub p: String,
    pub dir: bool,
    pub kids: Vec<usize>,
    pub parent: Option<usize>,
    pub n_files: usize,
    pub lines: u64,
    pub depth: usize,
}

pub struct Tree {
    pub nodes: Vec<TreeNode>,
    pub by_path: HashMap<String, usize>,
    pub root: usize,
}

fn keys_of<'n>(
    keys: &[(bool, String)],
    nodes: &'n [TreeNode],
    ix: usize,
) -> (&'n bool, &'n String) {
    // keys unused placeholder to satisfy closure borrow shape
    let n = &nodes[ix];
    (&n.dir, &n.name)
}

impl Tree {
    pub fn build(files: &[FileEntry]) -> Tree {
        let mut nodes = vec![TreeNode {
            name: String::new(),
            p: String::new(),
            dir: true,
            kids: vec![],
            parent: None,
            n_files: 0,
            lines: 0,
            depth: 0,
        }];
        let mut by_path = HashMap::new();
        by_path.insert(String::new(), 0usize);
        for f in files {
            let mut acc = String::new();
            let mut cur = 0usize;
            for (i, part) in f.p.split('/').enumerate() {
                acc = if acc.is_empty() { part.to_string() } else { format!("{acc}/{part}") };
                let next = match by_path.get(&acc) {
                    Some(&ix) => ix,
                    None => {
                        let ix = nodes.len();
                        nodes.push(TreeNode {
                            name: part.to_string(),
                            p: acc.clone(),
                            dir: i < f.p.split('/').count() - 1,
                            kids: vec![],
                            parent: Some(cur),
                            n_files: 0,
                            lines: 0,
                            depth: i + 1,
                        });
                        by_path.insert(acc.clone(), ix);
                        nodes[cur].kids.push(ix);
                        ix
                    }
                };
                nodes[cur].n_files += 1;
                cur = next;
            }
            let lines = f.text.as_ref().map(|t| t.lines().count() as u64).unwrap_or(0);
            nodes[cur].lines = lines;
        }
        // sort: dirs first, then alpha
        let order: Vec<usize> = {
            fn walk(nodes: &mut Vec<TreeNode>, ix: usize, out: &mut Vec<usize>) {
                let keys: Vec<(bool, String)> = nodes[ix]
                    .kids
                    .iter()
                    .map(|&c| (nodes[c].dir, nodes[c].name.clone()))
                    .collect();
                let mut kids = nodes[ix].kids.clone();
                kids.sort_by(|&a, &b| keys_of(&keys, nodes, b).cmp(&keys_of(&keys, nodes, a)));
                nodes[ix].kids = kids;
                let kids = nodes[ix].kids.clone();
                for k in kids {
                    out.push(k);
                    walk(nodes, k, out);
                }
            }
            let mut out = vec![];
            walk(&mut nodes, 0, &mut out);
            out
        };
        let _ = order;
        Tree { nodes, by_path, root: 0 }
    }
}

pub fn build_graph(name: &str, files: Vec<FileEntry>) -> Graph {
    let edges = crate::analyze::analyze(&files);
    let tests = crate::analyze::find_tests(&files, &edges);
    let mut out: HashMap<String, Vec<usize>> = HashMap::new();
    let mut inn: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, e) in edges.iter().enumerate() {
        out.entry(e.from.clone()).or_default().push(i);
        inn.entry(e.to.clone()).or_default().push(i);
    }
    let test_by = tests
        .iter()
        .enumerate()
        .map(|(i, t)| (t.file.clone(), i))
        .collect();
    Graph { name: name.into(), files, edges, tests, out, inn, test_by }
}

// ------------------------------------------------------------------ analyzer

pub fn analyze_files(files: &[FileEntry]) -> (Vec<Edge>, Vec<TestFile>) {
    let edges = crate::analyze::analyze(files);
    let tests = crate::analyze::find_tests(files, &edges);
    (edges, tests)
}

pub fn lang_of(path: &str) -> Option<&'static str> {
    let ext = path.rsplit('.').next()?;
    let ext = if path.contains('.') { ext } else { "" };
    Some(match ext {
        "rs" => "rust",
        "js" | "mjs" | "cjs" | "jsx" => "js",
        "ts" | "tsx" => "ts",
        "py" => "py",
        "go" => "go",
        "java" | "kt" | "scala" => "jvm",
        "cs" => "cs",
        "rb" => "ruby",
        "php" => "php",
        "swift" => "swift",
        "dart" => "dart",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" | "cxx" => "cpp",
        "md" => "md",
        "json" | "toml" | "yaml" | "yml" | "lock" | "cfg" | "ini" | "xml" | "html" | "css"
        | "scss" | "sh" | "bat" | "ps1" => "data",
        _ => return None,
    })
}

pub fn audit(files: &[FileEntry]) -> Vec<(String, String, usize)> {
    // (rule, file, line) — canon dirs, TODO markers, hardcoded values, PII
    let mut out = Vec::new();
    let tops: HashSet<&str> = files.iter().filter_map(|f| f.p.split('/').next()).collect();
    for d in ["ludvig", "spine", "docs"] {
        if !tops.contains(d) {
            out.push(("canon".into(), String::new(), 0));
        }
    }
    let re_todo = Regex::new(r"(TODO|FIXME|HACK|XXX|deprecated|console\.log|debugger)").unwrap();
    let re_hard = Regex::new(r"(#[0-9a-fA-F]{3,8}\b|rgba?\(|\b\d+px\b)").unwrap();
    let re_pii = Regex::new(
        r"([A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}|\b\d{3}-\d{2}-\d{4}\b|AKIA[0-9A-Z]{16}|sk-[A-Za-z0-9]{16,})",
    )
    .unwrap();
    for f in files {
        let Some(text) = &f.text else { continue };
        if !["rust", "js", "ts", "py", "go", "c", "cpp", "data", "md"].contains(&lang_of(&f.p).unwrap_or("")) {
            continue;
        }
        for (i, line) in text.lines().enumerate() {
            let t = line.trim();
            if re_todo.is_match(line) {
                out.push(("deadcode".into(), f.p.clone(), i + 1));
            }
            if re_hard.is_match(line) && !f.p.starts_with("ludvig/") {
                out.push(("hardcoded".into(), f.p.clone(), i + 1));
            }
            if re_pii.is_match(line) {
                out.push(("pii".into(), f.p.clone(), i + 1));
            }
            let _ = t;
        }
    }
    out
}

pub fn parse_json_config(path: &str, files: &[FileEntry]) -> Option<Value> {
    files
        .iter()
        .find(|f| f.p == path)
        .and_then(|f| f.text.as_ref())
        .and_then(|t| serde_json::from_str(t).ok())
}

pub fn strip_prefix_dir<'a>(p: &'a str, dir: &str) -> &'a str {
    if dir.is_empty() {
        return p;
    }
    p.strip_prefix(dir).and_then(|r| r.strip_prefix('/')).unwrap_or(p)
}

pub fn parent_of(p: &str) -> Option<&str> {
    let ix = p.rfind('/')?;
    Some(&p[..ix])
}

pub fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}
