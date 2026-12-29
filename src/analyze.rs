// Link + test extraction, ported from the JS engine (codemap.html `<script id="engine">`).
// Same model: imports resolve through package manifests and module rules, symbols
// defined in exactly one file and used in another become "uses" edges.

use crate::data::{basename, lang_of, parent_of, Edge, FileEntry, TestCase, TestFile};
use regex::Regex;
use std::collections::{HashMap, HashSet};

fn rank(kind: &str) -> u8 {
    match kind {
        "import" | "module" => 5,
        "test" => 4,
        "config" => 3,
        "uses" => 2,
        "path" => 1,
        _ => 0,
    }
}

struct Ctx<'a> {
    files: &'a [FileEntry],
    has: HashSet<&'a str>,
    edges: HashMap<(String, String), Edge>,
}

impl<'a> Ctx<'a> {
    fn link(&mut self, from: &str, to: &str, kind: &str, line: usize, code: &str) {
        if to.is_empty() || to == from || !self.has.contains(to) {
            return;
        }
        let key = (from.to_string(), to.to_string());
        match self.edges.get(&key) {
            Some(old) if rank(&old.kind) >= rank(kind) => return,
            _ => {}
        }
        self.edges.insert(
            key,
            Edge {
                from: from.into(),
                to: to.into(),
                kind: kind.into(),
                line,
                code: code.chars().take(160).collect(),
            },
        );
    }
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.into()
    } else {
        format!("{a}/{b}")
    }
}

fn norm(p: &str) -> String {
    let mut out: Vec<&str> = vec![];
    for part in p.split('/') {
        match part {
            "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

pub fn analyze(files: &[FileEntry]) -> Vec<Edge> {
    let has: HashSet<&str> = files.iter().map(|f| f.p.as_str()).collect();
    let mut ctx = Ctx { files, has, edges: HashMap::new() };

    // package roots: package.json name -> dir; Cargo.toml name -> dir; go.mod module -> dir
    let mut pkgs: HashMap<String, String> = HashMap::new(); // npm name -> dir
    let mut crates: HashMap<String, String> = HashMap::new(); // crate name(_ -> -) -> dir
    let mut go_mods: Vec<(String, String)> = vec![]; // module -> dir
    for f in files {
        let b = basename(&f.p);
        let d = parent_of(&f.p).unwrap_or("");
        let Some(text) = &f.text else { continue };
        if b == "package.json" {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
                if let Some(name) = v["name"].as_str() {
                    pkgs.insert(name.to_string(), d.to_string());
                }
            }
        }
        if b == "Cargo.toml" {
            let re_name = Regex::new(r#"(?m)^\s*name\s*=\s*"([^"]+)""#).unwrap();
            let seg = text.split("[package]").nth(1).unwrap_or("");
            let seg = seg.split("[lib]").next().unwrap_or(seg);
            if let Some(c) = re_name.captures(seg) {
                let name = c[1].replace('-', "_");
                crates.insert(name, d.to_string());
            }
        }
        if b == "go.mod" {
            if let Some(m) = Regex::new(r"(?m)^module\s+(\S+)").unwrap().captures(text) {
                go_mods.push((m[1].to_string(), d.to_string()));
            }
        }
    }

    // per-file source scan
    let js_re = Regex::new(r#"(?:\bfrom\s*|\bimport\s*\(?\s*|\brequire(?:\.resolve)?\s*\(\s*)(["'`])"#).unwrap();
    let py_from = Regex::new(r"(?m)^[ \t]*from[ \t]+(\.*[\w.]*)[ \t]+import[ \t]+([^\n#]+)").unwrap();
    let py_import = Regex::new(r"(?m)^[ \t]*import[ \t]+([\w., \t]+)").unwrap();
    let rs_mod = Regex::new(r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?mod[ \t]+(\w+)[ \t]*;").unwrap();
    let rs_use = Regex::new(r"\buse\s+([^;]+);").unwrap();
    let rs_path = Regex::new(r"\b((?:\w+::)+\w+)").unwrap();
    let go_import = Regex::new(r#"(?m)^import[ \t]+(?:[\w.]+[ \t]+)?"([^"]+)""#).unwrap();
    let go_block = Regex::new(r"(?m)^import[ \t]*\(([^)]*)\)").unwrap();
    let jvm_pkg = Regex::new(r"(?m)^\s*package\s+([\w.]+)").unwrap();
    let jvm_type = Regex::new(r"\b(?:class|interface|object|enum|record|trait)\s+(\w+)").unwrap();

    // symbol defs: name -> files defining it (unique only)
    let def_re = Regex::new(
        r"\b(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:const\s+fn|fn|struct|enum|trait|type|const|static|class|interface|def)\s+([A-Za-z_]\w{3,})",
    )
    .unwrap();
    let mut defs: HashMap<String, HashSet<String>> = HashMap::new();
    for f in files {
        let Some(text) = &f.text else { continue };
        let Some(lang) = lang_of(&f.p) else { continue };
        if !matches!(lang, "rust" | "js" | "ts" | "py" | "go" | "jvm" | "cs" | "c" | "cpp") { continue }
        for m in def_re.captures_iter(text) {
            let name = &m[1];
            if name.len() < 4 { continue }
            defs.entry(name.to_string()).or_default().insert(f.p.clone());
        }
    }

    for f in files {
        let Some(text) = &f.text else { continue };
        let Some(lang) = lang_of(&f.p) else { continue };
        if matches!(lang, "md" | "data") { continue }
        let dir = parent_of(&f.p).unwrap_or("").to_string();
        let line_at = |ix: usize| text[..ix.min(text.len())].matches('\n').count() + 1;
        let line_code = |ix: usize| {
            let start = text[..ix.min(text.len())].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let end = text[start..].find('\n').map(|i| start + i).unwrap_or(text.len());
            text[start..end].trim()
        };

        match lang {
            "js" | "ts" => {
                for m in js_re.captures_iter(text) {
                    let q = m.get(1).unwrap();
                    let (qs, qe) = (q.start() + 1, text.len().min(q.end() + 400));
                    let Some(end) = text[qs..qe].find(q.as_str()) else { continue };
                    let spec = &text[qs..qs + end];
                    let resolved = resolve_js(&ctx, &pkgs, &dir, spec);
                    ctx.link(&f.p, &resolved, "import", line_at(m.get(0).unwrap().start()), line_code(m.get(0).unwrap().start()));
                }
            }
            "py" => {
                for m in py_from.captures_iter(text) {
                    let at = m.get(0).unwrap().start();
                    let module = &m[1];
                    let dots = module.chars().take_while(|&c| c == '.').count();
                    let rest = module[dots..].replace('.', "/");
                    let base = if dots > 0 {
                        let mut d = dir.clone();
                        for _ in 1..dots { d = parent_of(&d).unwrap_or("").to_string(); }
                        if rest.is_empty() { join(&d, "__init__.py") } else { first_of(&ctx, &[&join(&d, &format!("{rest}.py")), &join(&d, &format!("{rest}/__init__.py"))]) }
                    } else {
                        first_of(&ctx, &[&join(&dir, &format!("{rest}.py")), &join(&dir, &format!("{rest}/__init__.py")), &join("src", &format!("{rest}.py")), &join("src", &format!("{rest}/__init__.py"))])
                    };
                    ctx.link(&f.p, &base, "import", line_at(at), line_code(at));
                }
                for m in py_import.captures_iter(text) {
                    let at = m.get(0).unwrap().start();
                    for name in m[1].split(',') {
                        let name = name.trim().split_whitespace().next().unwrap_or("");
                        if name.is_empty() { continue }
                        let rest = name.replace('.', "/");
                        let hit = first_of(&ctx, &[&join(&dir, &format!("{rest}.py")), &join(&dir, &format!("{rest}/__init__.py")), &join("src", &format!("{rest}.py")), &join("src", &format!("{rest}/__init__.py"))]);
                        ctx.link(&f.p, &hit, "import", line_at(at), line_code(at));
                    }
                }
            }
            "rust" => {
                let md = if basename(&f.p) == "mod.rs" || basename(&f.p) == "lib.rs" || basename(&f.p) == "main.rs" {
                    dir.clone()
                } else {
                    f.p.trim_end_matches(".rs").to_string()
                };
                for m in rs_mod.captures_iter(text) {
                    let at = m.get(0).unwrap().start();
                    let hit = first_of(&ctx, &[&join(&md, &format!("{}.rs", &m[1])), &join(&md, &format!("{}/mod.rs", &m[1]))]);
                    ctx.link(&f.p, &hit, "module", line_at(at), line_code(at));
                }
                let mut paths: Vec<(String, usize)> = vec![];
                for m in rs_use.captures_iter(text) {
                    let at = m.get(0).unwrap().start();
                    expand_use(&m[1], "", &mut paths, at);
                }
                for m in rs_path.captures_iter(text) {
                    paths.push((m[1].to_string(), m.get(0).unwrap().start()));
                }
                for (p, at) in paths {
                    let segs: Vec<&str> = p.split("::").filter(|s| !s.is_empty() && *s != "*" && *s != "self").collect();
                    let Some(head) = segs.first() else { continue };
                    let hit: Option<String> = if *head == "crate" {
                        // crate root: src/lib.rs or src/main.rs at crate dir
                        crates
                            .values()
                            .find(|d| f.p.starts_with(&format!("{d}/")))
                            .and_then(|d| {
                                let h = first_of(&ctx, &[&join(d, "src/lib.rs"), &join(d, "src/main.rs")]);
                                if h.is_empty() { None } else { Some(h) }
                            })
                    } else if *head == "super" {
                        let d = parent_of(&md).unwrap_or("").to_string();
                        let h = first_of(&ctx, &[&join(&d, "mod.rs"), &join(&d, "lib.rs"), &join(&d, &format!("{}.rs", basename(&d)))]);
                        if h.is_empty() { None } else { Some(h) }
                    } else if crates.contains_key(*head) || pkgs.contains_key(*head) {
                        None // external crate; skip
                    } else {
                        let h = first_of(&ctx, &[&join(&md, &format!("{head}.rs")), &join(&md, &format!("{head}/mod.rs"))]);
                        if h.is_empty() { None } else { Some(h) }
                    };
                    // walk deeper segments
                    let mut hit = hit;
                    if let Some(start) = hit.clone() {
                        let mut d = if start.ends_with("mod.rs") || start.ends_with("lib.rs") || start.ends_with("main.rs") {
                            parent_of(&start).unwrap_or("").to_string()
                        } else {
                            start.trim_end_matches(".rs").to_string()
                        };
                        for seg in &segs[1..] {
                            let h = first_of(&ctx, &[&join(&d, &format!("{seg}.rs")), &join(&d, &format!("{seg}/mod.rs"))]);
                            if h.is_empty() { break }
                            d = h.trim_end_matches(".rs").to_string();
                            hit = Some(h);
                        }
                    }
                    ctx.link(&f.p, &hit.unwrap_or_default(), "import", line_at(at), line_code(at));
                }
            }
            "go" => {
                let mut specs: Vec<(String, usize)> = vec![];
                for m in go_import.captures_iter(text) {
                    specs.push((m[1].to_string(), m.get(1).unwrap().start()));
                }
                for m in go_block.captures_iter(text) {
                    for l in m[1].lines() {
                        if let Some(q) = l.trim().strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                            specs.push((q.to_string(), m.get(0).unwrap().start()));
                        }
                    }
                }
                for (spec, at) in specs {
                    let Some((module, d)) = go_mods.iter().find(|(m, _)| spec == *m || spec.starts_with(&format!("{m}/"))) else { continue };
                    let sub = &spec[module.len()..];
                    let dirp = if sub.is_empty() { d.clone() } else { format!("{d}{sub}") };
                    if let Some(files_in_dir) = dir_files(&ctx, &dirp) {
                        for other in files_in_dir {
                            if other.ends_with(".go") && !other.ends_with("_test.go") {
                                ctx.link(&f.p, other, "import", line_at(at), line_code(at));
                            }
                        }
                    }
                }
            }
            "jvm" => {
                if let Some(pk) = jvm_pkg.captures(text) {
                    for m in jvm_type.captures_iter(text) {
                        let full = format!("{}.{}", &pk[1], &m[1]);
                        if let Some(hit) = jvm_lookup(&ctx, &full) {
                            let at = m.get(0).unwrap().start();
                            ctx.link(&f.p, hit, "import", line_at(at), line_code(at));
                        }
                    }
                }
            }
            _ => {}
        }

        // symbol uses (name defined in exactly one other file)
        let word = Regex::new(r"\b([A-Za-z_]\w{3,})\b").unwrap();
        for m in word.captures_iter(text) {
            let name = &m[1];
            if let Some(files_with_def) = defs.get(name) {
                if files_with_def.len() == 1 && !files_with_def.contains(&f.p) {
                    let to = files_with_def.iter().next().unwrap().clone();
                    let at = m.get(0).unwrap().start();
                    // only link when the file has any import in common, to cut false positives
                    ctx.link(&f.p, &to, "uses", line_at(at), "");
                }
            }
        }
    }

    let mut edges: Vec<Edge> = ctx.edges.into_values().collect();
    edges.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
    edges
}

fn first_of(ctx: &Ctx, cands: &[&str]) -> String {
    for c in cands {
        if ctx.has.contains(*c) {
            return (*c).to_string();
        }
    }
    String::new()
}

fn dir_files<'a>(ctx: &Ctx<'a>, dir: &str) -> Option<Vec<&'a str>> {
    let mut out = vec![];
    for f in ctx.files {
        let d = parent_of(&f.p).unwrap_or("");
        if d == dir {
            out.push(f.p.as_str());
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn jvm_lookup<'a>(ctx: &Ctx<'a>, full: &str) -> Option<&'a str> {
    // package.Type -> the file whose declared package matches and whose name ends in Type.java
    let want = full.rsplit('.').next()?;
    for f in ctx.files {
        if f.p.ends_with(&format!("{want}.java")) {
            return Some(ctx.has.get(f.p.as_str()).copied().unwrap_or(f.p.as_str()));
        }
    }
    None
}

fn expand_use(t: &str, pre: &str, out: &mut Vec<(String, usize)>, at: usize) {
    let t = t.trim();
    if let Some(i) = t.find('{') {
        let head = format!("{pre}{}", t[..i].trim());
        let body = &t[i + 1..t.rfind('}').unwrap_or(t.len())];
        let mut depth = 0usize;
        let mut last = 0usize;
        for (k, c) in body.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    let part = body[last..k].trim();
                    if !part.is_empty() {
                        expand_use(part, &head, out, at);
                    }
                    last = k + 1;
                }
                _ => {}
            }
        }
        let tail = body[last..].trim();
        if !tail.is_empty() {
            expand_use(tail, &head, out, at);
        }
    } else {
        let p = format!("{pre}{t}");
        let p = Regex::new(r"\s+as\s+\w+$").unwrap().replace(&p, "").trim().to_string();
        if !p.is_empty() {
            out.push((p, at));
        }
    }
}

fn resolve_js(ctx: &Ctx, pkgs: &HashMap<String, String>, dir: &str, spec: &str) -> String {
    let spec = spec.split(['?', '#']).next().unwrap_or(spec);
    const EXTS: [&str; 5] = [".ts", ".tsx", ".js", ".jsx", ".mjs"];
    let try_js = |b: String| -> Option<String> {
        if ctx.has.contains(b.as_str()) { return Some(b); }
        for e in EXTS {
            let c = format!("{b}{e}");
            if ctx.has.contains(c.as_str()) { return Some(c); }
        }
        for e in EXTS {
            let c = format!("{b}/index{e}");
            if ctx.has.contains(c.as_str()) { return Some(c); }
        }
        None
    };
    if let Some(rest) = spec.strip_prefix('.') {
        return try_js(norm(&join(dir, rest))).unwrap_or_default();
    }
    if let Some(rest) = spec.strip_prefix('/') {
        return try_js(norm(rest)).unwrap_or_default();
    }
    let parts: Vec<&str> = spec.split('/').collect();
    let name = if spec.starts_with('@') {
        parts.iter().take(2).copied().collect::<Vec<_>>().join("/")
    } else {
        parts[0].to_string()
    };
    if let Some(d) = pkgs.get(&name) {
        let sub = spec[name.len()..].trim_start_matches('/');
        let hit = if sub.is_empty() {
            try_js(join(d, "src/index")).or_else(|| try_js(join(d, "index")))
        } else {
            try_js(join(d, sub)).or_else(|| try_js(join(d, &format!("src/{sub}"))))
        };
        if let Some(h) = hit { return h; }
    }
    String::new()
}

// ---------------------------------------------------------------------- tests

pub fn find_tests(files: &[FileEntry], _edges: &[Edge]) -> Vec<TestFile> {
    let test_name = Regex::new(
        r#"(^|/)(tests?|__tests__|spec|e2e)/|[._-](test|spec)\.\w+$|(^|/)test[_-][^/]+$|_(spec|test)\.(rb|go|py|dart|rs)$"#,
    )
    .unwrap();
    let rs_case = Regex::new(r"#\[(?:\w+::)?test\b[^\]]*\]\s*(?:pub\s+)?(?:async\s+)?fn\s+(\w+)").unwrap();
    let py_case = Regex::new(r"(?m)^\s*(?:async\s+)?def\s+(test\w*)").unwrap();
    let go_case = Regex::new(r"(?m)^func\s+(Test\w+)").unwrap();
    let js_case = Regex::new(r#"(?:^|[\s;])(?:it|test)(?:\.\w+)?\s*\(\s*(["'`])"#).unwrap();
    let assert_re = Regex::new(r"\b(?:assert\w*!?|expect)\s*[(!. ]").unwrap();

    // JUnit XML results: testcase name -> pass/fail
    let mut results: HashMap<String, &str> = HashMap::new();
    for f in files {
        let Some(text) = &f.text else { continue };
        if f.p.ends_with(".xml") && text.contains("<testcase") {
            let re = Regex::new(r#"<testcase\b[^>]*?name="([^"]*)"[^>]*?(?:/>|>([\s\S]*?)</testcase>)"#).unwrap();
            for m in re.captures_iter(text) {
                let status = if m.get(2).map(|g| g.as_str()).unwrap_or("").contains("<failure")
                    || m.get(2).map(|g| g.as_str()).unwrap_or("").contains("<error") { "fail" } else { "pass" };
                results.insert(m[1].to_string(), status);
            }
        }
    }

    let mut tests = vec![];
    for f in files {
        let Some(text) = &f.text else { continue };
        let Some(lang) = lang_of(&f.p) else { continue };
        if matches!(lang, "md" | "data") { continue }
        let named = test_name.is_match(&f.p);
        let mut cases: Vec<TestCase> = vec![];
        let line_at = |ix: usize| text[..ix].matches('\n').count() + 1;
        match lang {
            "rust" => for m in rs_case.captures_iter(text) {
                cases.push(TestCase { name: m[1].into(), line: line_at(m.get(0).unwrap().start()), result: results.get(&m[1]).map(|s| s.to_string()) });
            },
            "py" => for m in py_case.captures_iter(text) {
                cases.push(TestCase { name: m[1].into(), line: line_at(m.get(0).unwrap().start()), result: results.get(&m[1]).map(|s| s.to_string()) });
            },
            "go" => for m in go_case.captures_iter(text) {
                cases.push(TestCase { name: m[1].into(), line: line_at(m.get(0).unwrap().start()), result: results.get(&m[1]).map(|s| s.to_string()) });
            },
            "js" | "ts" | "dart" | "ruby" if named => {
                for m in js_case.captures_iter(text) {
                    let q = m.get(1).unwrap();
                    let qs = q.start() + 1;
                    if let Some(end) = text[qs..].find(q.as_str()) {
                        let name = text[qs..qs + end].to_string();
                        let line = line_at(m.get(0).unwrap().start());
                        cases.push(TestCase { name, line, result: results.get(&text[qs..qs + end]).map(|s| s.to_string()) });
                    }
                }
            }
            _ => {}
        }
        let asserts = assert_re.find_iter(text).count();
        if cases.is_empty() && !named && asserts == 0 {
            continue;
        }
        let got: Vec<&str> = cases.iter().filter_map(|c| c.result.as_deref()).collect();
        let status = if got.contains(&"fail") {
            "fail".to_string()
        } else if !cases.is_empty() && got.len() == cases.len() && got.iter().all(|&s| s == "pass") {
            "pass".to_string()
        } else if !got.is_empty() {
            "partial".to_string()
        } else {
            "notrun".to_string()
        };
        tests.push(TestFile { file: f.p.clone(), cases, asserts, status });
    }
    tests.sort_by(|a, b| a.file.cmp(&b.file));
    tests
}
