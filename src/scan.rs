// Scanner: map anything, not just directories.
// - "https://host" or "domain.com"  -> crawl pages, map page nodes + link edges
// - folder / git URL / zip          -> the code map (data.rs)

use crate::data::{Edge, FileEntry};
use std::collections::{HashMap, HashSet};

pub struct ScanResult {
    pub name: String,
    pub files: Vec<FileEntry>,
    pub note: String,
}

const MAX_PAGES: usize = 400;
const MAX_PAGE_BYTES: u64 = 400_000;

/// Crawl a site: same-origin BFS from the entry URL. Each page becomes a
/// FileEntry whose "text" is the HTML; links between pages become edges.
pub fn crawl_site(entry: &str) -> Result<ScanResult, String> {
    let url = normalize(entry)?;
    let origin = origin_of(&url)?;
    let client = ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(10)))
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .user_agent("codemap/0.2 (site mapper)")
        .build()
        .new_agent();

    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: Vec<String> = vec![url.clone()];
    let mut pages: Vec<FileEntry> = vec![];
    let mut edges: Vec<(String, String)> = vec![];
    let mut errors = 0usize;

    while let Some(u) = queue.pop() {
        if pages.len() >= MAX_PAGES {
            break;
        }
        if !seen.insert(u.clone()) {
            continue;
        }
        let resp = match client.get(&u).call() {
            Ok(r) => r,
            Err(_) => {
                errors += 1;
                continue;
            }
        };
        let ct = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if !ct.starts_with("text/html") && !ct.starts_with("application/xhtml") {
            // non-HTML asset: record as a leaf node
            pages.push(FileEntry {
                p: path_of(&u),
                size: resp
                    .headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0),
                text: None,
            });
            continue;
        }
        let mut body = String::new();
        let mut reader = resp.into_body().into_reader();
        let mut buf = [0u8; 8192];
        let mut total = 0u64;
        loop {
            match std::io::Read::read(&mut reader, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    total += n as u64;
                    if total > MAX_PAGE_BYTES {
                        break;
                    }
                    body.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
                Err(_) => break,
            }
        }
        let path = path_of(&u);
        let title = extract_title(&body).unwrap_or_else(|| path.clone());
        // <a href> extraction, same-origin only
        for href in extract_hrefs(&body) {
            if let Some(abs) = resolve(&u, &href) {
                let abs = abs.trim_end_matches('/').to_string();
                if abs.is_empty() || abs == u {
                    continue;
                }
                if origin_of(&abs).ok().as_deref() == Some(origin.as_str()) && !abs.contains('#') {
                    edges.push((path.clone(), path_of(&abs)));
                    if !seen.contains(&abs) {
                        queue.push(abs);
                    }
                }
            }
        }
        // the displayed text carries the title so the UI can name the node
        pages.push(FileEntry {
            p: format!("{path}  [{title}]"),
            size: body.len() as u64,
            text: Some(body),
        });
    }

    if pages.is_empty() {
        return Err(format!("nothing crawled from {origin} ({errors} errors)"));
    }
    // dedupe edges, resolve to known pages
    let known: HashSet<&str> = pages.iter().map(|p| p.p.as_str()).collect();
    let mut edge_map: HashSet<(String, String)> = HashSet::new();
    let mut out_edges: Vec<Edge> = vec![];
    for (a, b) in edges {
        if !known.contains(a.as_str()) || !known.contains(b.as_str()) || a == b {
            continue;
        }
        if edge_map.insert((a.clone(), b.clone())) {
            out_edges.push(Edge {
                from: a,
                to: b,
                kind: "import".into(), // reuse the strongest link type for display
                line: 1,
                code: String::new(),
            });
        }
    }
    let name = host_of(&url);
    let note = format!("{origin} · {} pages · {} links · {errors} errors", pages.len(), out_edges.len());
    Ok(ScanResult { name, files: pages, note })
}

fn normalize(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.starts_with("http://") || s.starts_with("https://") {
        Ok(s.trim_end_matches('/').to_string())
    } else if s.starts_with("git@") || s.ends_with(".git") {
        Err("git URLs go through the repo path, not the site crawler".into())
    } else {
        Ok(format!("https://{}", s.trim_end_matches('/')))
    }
}

fn origin_of(url: &str) -> Result<String, String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| "not an http URL".to_string())?;
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() {
        return Err("no host in URL".into());
    }
    let scheme = if url.starts_with("https://") { "https" } else { "http" };
    Ok(format!("{scheme}://{host}"))
}

fn host_of(url: &str) -> String {
    url.split("//")
        .nth(1)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or("site")
        .to_string()
}

fn path_of(url: &str) -> String {
    // path without host; root becomes "index"
    let rest = url.splitn(2, "//").nth(1).unwrap_or(url);
    let with_path = rest.split_once('/').map(|(_, p)| p).unwrap_or("");
    let p = with_path.split(['?', '#']).next().unwrap_or("");
    if p.is_empty() {
        "index".to_string()
    } else {
        p.trim_end_matches('/').to_string()
    }
}

fn extract_title(html: &str) -> Option<String> {
    let start = html.find("<title")?;
    let gt = html[start..].find('>')? + start + 1;
    let end = html[gt..].find("</title>")? + gt;
    Some(html[gt..end].trim().chars().take(80).collect())
}

fn extract_hrefs(html: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = html;
    while let Some(i) = rest.find("<a ") {
        rest = &rest[i..];
        let tag_end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..tag_end];
        if let Some(h) = tag
            .split("href=\"")
            .nth(1)
            .or_else(|| tag.split("href='").nth(1))
        {
            let v: String = h.split(['"', '\'']).next().unwrap_or("").into();
            if !v.is_empty() && !v.starts_with("mailto:") && !v.starts_with("javascript:") {
                out.push(v);
            }
        }
        rest = &rest[tag_end..];
    }
    out
}

fn resolve(base: &str, href: &str) -> Option<String> {
    if href.starts_with("http://") || href.starts_with("https://") {
        return Some(href.trim_end_matches('/').to_string());
    }
    let origin = origin_of(base).ok()?;
    if let Some(p) = href.strip_prefix('/') {
        return Some(format!("{origin}/{}", p.trim_end_matches('/')));
    }
    if href.starts_with('.') {
        // relative: pop segments off base path
        let base_path = base.rsplit_once('/').map(|(d, _)| d).unwrap_or(base);
        let mut segs: Vec<&str> = base_path
            .splitn(2, "//")
            .nth(1)
            .and_then(|r| r.split_once('/'))
            .map(|(_, p)| p.split('/').filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        for part in href.split('/') {
            match part {
                "." => {}
                ".." => {
                    segs.pop();
                }
                s if !s.is_empty() => segs.push(s),
                _ => {}
            }
        }
        return Some(format!("{origin}/{}", segs.join("/")));
    }
    if href.contains("://") {
        return None; // other scheme
    }
    Some(format!("{origin}/{}", href.trim_end_matches('/')))
}
