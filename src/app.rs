// egui UI: left file tree, center 2D node map (the "original" column layout),
// right inspector, test trace bar, search, themes. No browser, no server.

use crate::data::{audit, build_graph, collect, collect_zip, open_repo, Edge, FileEntry, Graph, Tree};
use eframe::egui;
use std::collections::{BTreeSet, HashSet};

const CW: f32 = 178.0;
const CH: f32 = 30.0;
const ROW: f32 = 34.0;
const MAXR: usize = 34;

struct Theme {
    bg: egui::Color32,
    panel: egui::Color32,
    line: egui::Color32,
    text: egui::Color32,
    text2: egui::Color32,
    accent: egui::Color32,
    cats: Vec<egui::Color32>,
    pass: egui::Color32,
    fail: egui::Color32,
}

impl Theme {
    fn midnight() -> Theme {
        Theme {
            bg: egui::Color32::from_rgb(0x0e, 0x10, 0x16),
            panel: egui::Color32::from_rgb(0x16, 0x1a, 0x23),
            line: egui::Color32::from_rgb(0x2a, 0x30, 0x40),
            text: egui::Color32::from_rgb(0xe8, 0xea, 0xf0),
            text2: egui::Color32::from_rgb(0x8b, 0x93, 0xa7),
            accent: egui::Color32::from_rgb(0x5b, 0x6e, 0xe1),
            cats: vec![
                egui::Color32::from_rgb(0xff, 0x7a, 0xc6),
                egui::Color32::from_rgb(0x4f, 0xd6, 0xc0),
                egui::Color32::from_rgb(0xf4, 0xc1, 0x52),
                egui::Color32::from_rgb(0x7a, 0xb8, 0xff),
                egui::Color32::from_rgb(0xb4, 0x8c, 0xff),
                egui::Color32::from_rgb(0x8f, 0xdc, 0x6a),
                egui::Color32::from_rgb(0xff, 0x9d, 0x6b),
                egui::Color32::from_rgb(0x6b, 0xe0, 0xff),
            ],
            pass: egui::Color32::from_rgb(0x4c, 0xd0, 0x7d),
            fail: egui::Color32::from_rgb(0xff, 0x64, 0x64),
        }
    }
    fn paper() -> Theme {
        Theme {
            bg: egui::Color32::from_rgb(0xf7, 0xf5, 0xf0),
            panel: egui::Color32::from_rgb(0xff, 0xfd, 0xf8),
            line: egui::Color32::from_rgb(0xd8, 0xd3, 0xc8),
            text: egui::Color32::from_rgb(0x23, 0x21, 0x1d),
            text2: egui::Color32::from_rgb(0x6f, 0x6a, 0x60),
            accent: egui::Color32::from_rgb(0x2f, 0x5f, 0xd0),
            cats: vec![
                egui::Color32::from_rgb(0xc2, 0x41, 0x7b),
                egui::Color32::from_rgb(0x0f, 0x8f, 0x7c),
                egui::Color32::from_rgb(0xb7, 0x79, 0x1f),
                egui::Color32::from_rgb(0x2f, 0x5f, 0xd0),
                egui::Color32::from_rgb(0x7a, 0x4f, 0xd0),
                egui::Color32::from_rgb(0x4d, 0x8a, 0x2a),
                egui::Color32::from_rgb(0xc4, 0x56, 0x2b),
                egui::Color32::from_rgb(0x1d, 0x7f, 0xa3),
            ],
            pass: egui::Color32::from_rgb(0x2f, 0x8f, 0x4a),
            fail: egui::Color32::from_rgb(0xc0, 0x39, 0x3b),
        }
    }
    fn list() -> [&'static str; 2] {
        ["Midnight", "Paper"]
    }
    fn by_name(name: &str) -> Theme {
        if name == "Paper" { Theme::paper() } else { Theme::midnight() }
    }
}

struct Box2 {
    node: usize,
    x: f32,
    y: f32,
    test_card: bool,
}

struct Selection {
    path: String,
    is_dir: bool,
    is_test: bool,
}

pub struct CodemapApp {
    target: String,
    theme_name: String,
    theme: Theme,
    graph: Option<Graph>,
    tree: Option<Tree>,
    open: HashSet<String>,
    tree_open: HashSet<String>,
    sel: Option<Selection>,
    hops: Vec<Vec<String>>, // BFS layers of file paths from a traced test
    hop: i32,
    playing: bool,
    play_t: f32,
    search: String,
    tab: Tab,
    status: String,
    audit: Vec<(String, String, usize)>,
    view_off: egui::Vec2,
    view_zoom: f32,
    cam_vel: egui::Vec2,
    zoom_vel: f32,
    auto_fit: bool,
    /// background scan job: receiver + what it was called
    pending: Option<(std::sync::mpsc::Receiver<Result<crate::scan::ScanResult, String>>, String)>,
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Files,
    Tests,
    Audit,
}

impl CodemapApp {
    pub fn new(target: String) -> Self {
        let mut app = CodemapApp {
            target,
            theme_name: "Midnight".into(),
            theme: Theme::midnight(),
            graph: None,
            tree: None,
            open: HashSet::new(),
            tree_open: HashSet::new(),
            sel: None,
            hops: vec![],
            hop: -1,
            playing: false,
            play_t: 0.0,
            search: String::new(),
            tab: Tab::Files,
            status: "Open a folder, a git URL, or a zip to begin".into(),
            audit: vec![],
            view_off: egui::Vec2::ZERO,
            view_zoom: 1.0,
            cam_vel: egui::Vec2::ZERO,
            zoom_vel: 0.0,
            auto_fit: true,
            pending: None,
        };
        if !app.target.is_empty() {
            app.load_target(&app.target.clone());
        }
        app
    }

    fn load_target(&mut self, target: &str) {
        self.status = format!("Reading {target}…");
        let looks_git = target.starts_with("git@") || target.ends_with(".git");
        let looks_url = target.starts_with("http://") || target.starts_with("https://");
        let looks_domain = !looks_url
            && !looks_git
            && !target.contains('\\')
            && !target.contains('/')
            && target.contains('.')
            && !std::path::Path::new(target).try_exists().unwrap_or(false);
        // network targets crawl/clone on a worker thread; the UI stays responsive
        let is_network = target.starts_with("http://")
            || target.starts_with("https://")
            || target.starts_with("git@")
            || (!target.contains('\\') && !target.contains('/') && target.contains('.') && !std::path::Path::new(target).exists());
        if is_network && !target.ends_with(".zip") {
            let t = target.to_string();
            self.status = format!("Scanning {target} in background…");
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let r = if t.starts_with("git@") || t.ends_with(".git") {
                    crate::data::open_repo(&t).map(|(name, files)| crate::scan::ScanResult { name, files, note: "repo".into() })
                } else {
                    crate::scan::crawl_site(&t)
                };
                let _ = tx.send(r);
            });
            self.pending = Some((rx, target.to_string()));
            return;
        }
        let result: Result<(String, Vec<FileEntry>), String> = if std::path::Path::new(target).is_dir() {
            let name = std::path::Path::new(target)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| target.to_string());
            Ok((name, collect(std::path::Path::new(target))))
        } else if target.ends_with(".zip") && std::path::Path::new(target).is_file() {
            collect_zip(std::path::Path::new(target))
        } else if looks_git || (looks_url && target.ends_with(".git")) {
            open_repo(target)
        } else if looks_url || looks_domain {
            // scan any site/domain: crawl pages, map them as nodes
            {
                match crate::scan::crawl_site(target) {
                    Ok(r) => {
                        self.status = r.note.clone();
                        Ok((r.name, r.files))
                    }
                    Err(e) => Err(e),
                }
            }
        } else {
            Err("not a folder, zip, git URL, or site domain".into())
        };
        match result {
            Ok((name, files)) if !files.is_empty() => self.adopt_graph(name, files),
            Ok((_, files)) => {
                self.status = if files.is_empty() { "No files found there".into() } else { self.status.clone() };
            }
            Err(e) => self.status = format!("Could not open: {e}"),
        }
    }

    fn adopt_graph(&mut self, name: String, files: Vec<FileEntry>) {
        self.audit = audit(&files);
        let g = build_graph(&name, files);
        let t = Tree::build(&g.files);
        self.open = HashSet::from(["".to_string()]);
        for &k in &t.nodes[0].kids {
            if t.nodes[k].dir {
                self.open.insert(t.nodes[k].p.clone());
            }
        }
        self.tree_open = self.open.clone();
        self.status = format!("{} · {} files · {} links · {} tests", g.name, g.files.len(), g.edges.len(), g.tests.len());
        self.graph = Some(g);
        self.tree = Some(t);
        self.sel = None;
        self.hops.clear();
        self.auto_fit = true;
    }

    fn node_color(&self, tree: &Tree, ix: usize) -> egui::Color32 {
        let n = &tree.nodes[ix];
        if n.depth <= 1 {
            self.theme.cats[ix % self.theme.cats.len()]
        } else {
            // walk to top-level ancestor
            let mut cur = ix;
            while tree.nodes[cur].depth > 1 {
                cur = tree.nodes[cur].parent.unwrap_or(0);
            }
            self.theme.cats[cur % self.theme.cats.len()]
        }
    }

    fn select(&mut self, path: &str) {
        let Some(g) = &self.graph else { return };
        let is_test = g.test_by.contains_key(path);
        self.sel = Some(Selection { path: path.into(), is_dir: false, is_test });
        if is_test {
            self.trace_test(path);
        }
        // reveal ancestors
        let parts: Vec<&str> = path.split('/').collect();
        let mut acc = String::new();
        for part in parts.iter().take(parts.len().saturating_sub(1)) {
            acc = if acc.is_empty() { (*part).to_string() } else { format!("{acc}/{part}") };
            self.open.insert(acc.clone());
            self.tree_open.insert(acc.clone());
        }
        self.open.insert("".into());
    }

    fn trace_test(&mut self, file: &str) {
        let Some(g) = &self.graph else { return };
        let mut seen: HashSet<&str> = HashSet::from([file]);
        let mut layers = vec![vec![file.to_string()]];
        let mut front: Vec<String> = vec![file.to_string()];
        let mut front_owned: Vec<String> = front.clone();
        for _ in 0..2 {
            let mut next: Vec<String> = vec![];
            let mut layer: Vec<String> = vec![];
            for f in &front {
                for &ei in g.out.get(f.as_str()).into_iter().flatten() {
                    let e = &g.edges[ei];
                    if e.kind == "doc" || e.kind == "index" { continue }
                    if !seen.contains(e.to.as_str()) {
                        seen.insert(&e.to);
                        next.push(e.to.clone());
                        layer.push(e.to.clone());
                    }
                }
            }
            if layer.is_empty() { break }
            layers.push(layer);
            front_owned = next.clone();
        }
        self.hops = layers;
        self.hop = -1;
    }

    fn lit_set(&self) -> HashSet<String> {
        let Some(g) = &self.graph else { return HashSet::new() };
        let Some(sel) = &self.sel else { return HashSet::new() };
        let mut out = HashSet::from([sel.path.clone()]);
        let upto = if self.hop < 0 { self.hops.len() } else { (self.hop + 1) as usize };
        for layer in self.hops.iter().take(upto.min(self.hops.len())) {
            for f in layer {
                out.insert(f.clone());
            }
        }
        // dirs light too
        let paths: Vec<String> = out.iter().cloned().collect();
        for p in paths {
            let mut acc = String::new();
            for part in p.split('/') {
                acc = if acc.is_empty() { part.to_string() } else { format!("{acc}/{part}") };
                out.insert(acc.clone());
            }
        }
        // edges touching selection
        for e in &g.edges {
            if out.contains(&e.from) && out.contains(&e.to) {
                continue;
            }
        }
        out
    }
}

impl eframe::App for CodemapApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // adopt finished background scans
        if let Some((rx, name)) = &mut self.pending {
            match rx.try_recv() {
                Ok(Ok(scan)) => {
                    self.status = scan.note.clone();
                    self.adopt_graph(scan.name, scan.files);
                    self.pending = None;
                }
                Ok(Err(e)) => {
                    self.status = format!("Scan failed: {e}");
                    self.pending = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(300));
                }
                Err(_) => {
                    self.status = format!("Scan of {name} dropped");
                    self.pending = None;
                }
            }
        }
        let bg = self.theme.bg;
        let text = self.theme.text;
        let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
        style.visuals.panel_fill = bg;
        style.visuals.window_fill = bg;
        style.visuals.extreme_bg_color = bg;
        style.visuals.faint_bg_color = self.theme.panel;
        style.visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, text);
        ctx.set_style_of(egui::Theme::Dark, style);

        egui::Panel::top("topbar").show(ui, |ui| self.top_bar(ui, &ctx));
        if self.sel.is_some() {
            egui::Panel::bottom("tracebar").show(ui, |ui| self.trace_bar(ui));
        }
        egui::Panel::left("sidebar").default_size(280.0).resizable(true).show(ui, |ui| self.side_panel(ui));
        if self.sel.is_some() {
            egui::Panel::right("inspector").default_size(320.0).resizable(true).show(ui, |ui| self.inspector(ui));
        }

        egui::CentralPanel::default_margins().frame(egui::Frame::default().fill(bg)).show(ui, |ui| self.map_view(ui, &ctx));

        if self.playing {
            self.play_t += ctx.input(|i| i.stable_dt);
            if self.play_t > 1.3 {
                self.play_t = 0.0;
                self.hop += 1;
                let max = self.hops.len().saturating_sub(1) as i32;
                if self.hop > max {
                    self.playing = false;
                    self.hop = max;
                }
                ctx.request_repaint();
            }
        }
    }
}

impl CodemapApp {
    fn top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(4.0);
            if ui.button("⛶ Open folder").clicked() {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.load_target(&dir.to_string_lossy());
                }
            }
            if ui.button("⬒ Open zip").clicked() {
                if let Some(f) = rfd::FileDialog::new().add_filter("zip", &["zip"]).pick_file() {
                    self.load_target(&f.to_string_lossy());
                }
            }
            if ui.button("🌐 Scan site").clicked() {
                let url = self.search.trim().to_string();
                if !url.is_empty() {
                    self.load_target(&url);
                } else {
                    self.status = "Type a domain or URL in the search box, then Scan site".into();
                }
            }
            let (ok_url, url) = {
                let g = self.graph.as_ref();
                (g.is_some(), g.map(|g| g.name.clone()).unwrap_or_default())
            };
            let _ = ok_url;
            ui.separator();
            let resp = ui.add_sized([240.0, 20.0], egui::TextEdit::singleline(&mut self.search).hint_text("Search files ⏎"));
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.search.is_empty() {
                if let Some(g) = &self.graph {
                    let q = self.search.to_lowercase();
                    if let Some(hit) = g.files.iter().map(|f| f.p.clone()).find(|p| p.to_lowercase().contains(&q)) {
                        self.select(&hit);
                    } else {
                        self.status = "No file matches".into();
                    }
                }
                resp.request_focus();
            }
            ui.separator();
            egui::ComboBox::from_id_salt("theme").selected_text(&self.theme_name).width(100.0).show_ui(ui, |ui| {
                for name in Theme::list() {
                    let label: &str = name;
                    if ui.selectable_label(*name == self.theme_name, egui::RichText::new(label)).clicked() {
                        self.theme_name = name.to_string();
                        self.theme = Theme::by_name(name);
                        ctx.set_visuals_of(egui::Theme::Dark, {
                            let mut v = egui::Visuals::dark();
                            v.panel_fill = self.theme.bg;
                            v
                        });
                    }
                }
            });
            if ui.button("Fit").clicked() {
                self.auto_fit = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(&self.status);
            });
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (tab, name) in [(Tab::Files, "Files"), (Tab::Tests, "Tests"), (Tab::Audit, "Audit")] {
                if ui.selectable_label(self.tab == tab, name).clicked() {
                    self.tab = tab;
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            // snapshot what we need before mutating self
            let empty_tree: Option<Tree> = None;
            let tree_ref = self.tree.as_ref();
            let Some(tree) = tree_ref else {
                ui.weak("No map loaded");
                let _ = empty_tree;
                return;
            };
            let test_dirs: HashSet<String> = self
                .graph
                .as_ref()
                .map(|g| {
                    g.tests
                        .iter()
                        .filter_map(|t| t.file.rsplit_once('/').map(|(d, _)| d.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let tests_empty = self.graph.as_ref().map(|g| g.tests.is_empty()).unwrap_or(true);
            let audit_rows: Vec<(String, String, usize)> = self.audit.iter().take(400).cloned().collect();
            let only = self.tab == Tab::Tests;
            let mut clicks: Vec<(String, bool)> = vec![];
            self.walk_tree(ui, tree, 0, 0, only, &test_dirs, &mut clicks);
            for (path, is_dir) in clicks {
                if is_dir {
                    if self.tree_open.contains(&path) {
                        self.tree_open.remove(&path);
                        self.open.remove(&path);
                    } else {
                        self.tree_open.insert(path.clone());
                        self.open.insert(path);
                    }
                } else {
                    self.select(&path);
                }
            }
            if only && tests_empty {
                ui.weak("No tests found");
            }
            if self.tab == Tab::Audit {
                ui.add_space(6.0);
                let mut counts: BTreeSet<String> = BTreeSet::new();
                for (rule, _, _) in &audit_rows {
                    counts.insert(rule.clone());
                }
                for rule in &counts {
                    let n = audit_rows.iter().filter(|(r, _, _)| r == rule).count();
                    ui.monospace(format!("{rule}: {n}"));
                }
                ui.add_space(6.0);
                let mut jump: Option<String> = None;
                for (rule, file, line) in &audit_rows {
                    let label = if file.is_empty() { rule.clone() } else { format!("{rule} · {file}:{line}") };
                    if ui.monospace(label).clicked() && !file.is_empty() {
                        jump = Some(file.clone());
                    }
                }
                if let Some(f) = jump {
                    self.select(&f);
                }
            }
        });
    }

    fn walk_tree(
        &self,
        ui: &mut egui::Ui,
        tree: &Tree,
        ix: usize,
        depth: usize,
        only_tests: bool,
        test_dirs: &HashSet<String>,
        clicks: &mut Vec<(String, bool)>,
    ) {
        for &k in &tree.nodes[ix].kids {
            let n = &tree.nodes[k];
            if only_tests {
                if n.dir {
                    if !test_dirs.contains(&n.p) { continue }
                } else if !self.graph.as_ref().map(|g| g.test_by.contains_key(&n.p)).unwrap_or(false) {
                    continue;
                }
            }
            let is_open = n.dir && (only_tests || self.tree_open.contains(&n.p));
            let selected = self.sel.as_ref().map(|s| s.path == n.p).unwrap_or(false);
            ui.horizontal(|row| {
                row.add_space((depth * 14) as f32);
                if n.dir {
                    let chev = if is_open { "▾" } else { "▸" };
                    if row.small_button(chev).clicked() {
                        clicks.push((n.p.clone(), true));
                    }
                }
                let sw = if n.dir && n.depth == 1 {
                    self.node_color(tree, k)
                } else if !n.dir && only_tests {
                    let status = self.graph.as_ref().and_then(|g| g.test_by.get(&n.p).map(|&ti| g.tests[ti].status.as_str())).unwrap_or("notrun");
                    match status {
                        "pass" => self.theme.pass,
                        "fail" => self.theme.fail,
                        "partial" => egui::Color32::from_rgb(0xe0, 0xa4, 0x3b),
                        _ => self.theme.text2,
                    }
                } else {
                    self.theme.text2
                };
                let (rect, resp) = row.allocate_exact_size(egui::vec2(10.0, 14.0), egui::Sense::click());
                row.painter().rect_filled(rect, 2.0, sw);
                let label = if n.dir { format!("{}/", n.name) } else { n.name.clone() };
                let resp = row.add(egui::Label::new(egui::RichText::new(label).color(if selected { self.theme.accent } else { self.theme.text })).sense(egui::Sense::click()));
                if n.dir {
                    let count = tree.nodes[k].n_files;
                    row.weak(format!("{count}"));
                } else if only_tests {
                    let cases = self.graph.as_ref().and_then(|g| g.test_by.get(&n.p).map(|&ti| g.tests[ti].cases.len())).unwrap_or(0);
                    if cases > 0 {
                        row.weak(format!("{cases}"));
                    }
                }
                if resp.clicked() {
                    clicks.push((n.p.clone(), n.dir));
                }
            });
            if is_open {
                self.walk_tree(ui, tree, k, depth + 1, only_tests, test_dirs, clicks);
            }
        }
    }

    fn trace_bar(&mut self, ui: &mut egui::Ui) {
        let Some(sel) = &self.sel else { return };
        if !sel.is_test { return }
        ui.horizontal(|ui| {
            if ui.button(if self.playing { "⏸ Pause" } else { "▶ Play" }).clicked() {
                self.playing = !self.playing;
                if self.playing && self.hop < 0 {
                    self.hop = 0;
                }
            }
            let labels: Vec<String> = self
                .hops
                .iter()
                .enumerate()
                .map(|(i, h)| {
                    let k = if i == 0 { "Test".to_string() } else if i == 1 { "Touches directly".to_string() } else { format!("{} links away", i) };
                    format!("{k} · {} files", h.len())
                })
                .collect();
            for (i, label) in labels.iter().enumerate() {
                if ui.selectable_label(self.hop as usize == i && self.hop >= 0, label).clicked() {
                    self.hop = i as i32;
                    self.playing = false;
                }
            }
            if let Some(g) = &self.graph {
                if let Some(s) = &self.sel {
                    if let Some(&ti) = g.test_by.get(&s.path) {
                        let status = &g.tests[ti].status;
                        let label = match status.as_str() {
                            "pass" => "Passed",
                            "fail" => "Failed",
                            "partial" => "Partly run",
                            _ => "Not run",
                        };
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let c = match status.as_str() {
                                "pass" => self.theme.pass,
                                "fail" => self.theme.fail,
                                _ => self.theme.text2,
                            };
                            ui.colored_label(c, label);
                        });
                    }
                }
            }
        });
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        let Some(tree) = &self.tree else { return };
        let Some(sel) = &self.sel else { return };
        let Some(ix) = tree.by_path.get(&sel.path).copied() else { return };
        let n = &tree.nodes[ix];
        ui.heading(n.name.clone());
        ui.weak(format!("{}{} · {} files · {} lines", sel.path, if n.dir { "/" } else { "" }, n.n_files, n.lines));
        ui.separator();
        let Some(g) = &self.graph else { return };
        let Some(selp) = self.sel.as_ref().map(|s| s.path.clone()) else { return };
        if sel.is_test {
            if let Some(&ti) = g.test_by.get(&selp) {
                let t = &g.tests[ti];
                ui.heading("Cases");
                for c in t.cases.iter().take(60) {
                    let r = c.result.as_deref().unwrap_or("·");
                    let c2 = match r {
                        "pass" => self.theme.pass,
                        "fail" => self.theme.fail,
                        _ => self.theme.text2,
                    };
                    ui.colored_label(c2, format!("{} · {} · line {}", r.to_uppercase(), c.name, c.line));
                }
                ui.weak(format!("{} assertions", t.asserts));
                ui.separator();
            }
        }
        ui.heading("Links out");
        let mut jumps: Vec<String> = vec![];
        for &ei in g.out.get(&selp).into_iter().flatten().take(80) {
            let e = &g.edges[ei];
            let resp = ui.button(format!("{} → {}", e.kind, e.to));
            if resp.clicked() {
                jumps.push(e.to.clone());
            }
            ui.monospace(format!("  line {}: {}", e.line, e.code));
        }
        ui.heading("Links in");
        for &ei in g.inn.get(&selp).into_iter().flatten().take(80) {
            let e = &g.edges[ei];
            let resp = ui.button(format!("{} ← {}", e.kind, e.from));
            if resp.clicked() {
                jumps.push(e.from.clone());
            }
        }
        for j in jumps {
            self.select(&j);
        }
        if ui.button("Close").clicked() {
            self.sel = None;
            self.hops.clear();
            self.playing = false;
        }
    }

    fn map_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(tree) = &self.tree else {
            ui.centered_and_justified(|ui| {
                ui.weak("Open a folder, a git URL (pass as CLI arg), or a zip file");
            });
            return;
        };
        // Layout: the "original" view — top-level dirs in columns, depth-limited rows.
        let mut boxes: Vec<Box2> = vec![];
        let depth_limit = 3usize;
        let mut col = 0usize;
        let mut row = 0usize;
        let mut heads: Vec<(String, f32, f32)> = vec![];
        for &k in &tree.nodes[0].kids {
            let is_open = self.open.contains(&tree.nodes[k].p);
            if !is_open {
                boxes.push(Box2 { node: k, x: col as f32, y: row as f32, test_card: false });
                row += 1;
                continue;
            }
            heads.push((tree.nodes[k].name.clone(), col as f32, 0.0));
            self.layout_subtree(tree, k, &mut col, &mut row, 1, depth_limit, &mut boxes);
            col += 1;
            row = 0;
        }
        let lit = self.lit_set();
        let box_by_path: std::collections::HashMap<&str, &Box2> =
            boxes.iter().map(|b| (tree.nodes[b.node].p.as_str(), b)).collect();
        let empty_edges: Vec<&Edge> = vec![];
        let visible_edges: Vec<&Edge> = match &self.graph {
            Some(g) => g
                .edges
                .iter()
                .filter(|e| {
                    self.open.contains(parent_of_path(&e.from).unwrap_or(""))
                        && self.open.contains(parent_of_path(&e.to).unwrap_or(""))
                })
                .collect(),
            None => Vec::new(),
        };

        // ---- fluid camera: input adds velocity, velocity decays each frame ----
        let dt = ctx.input(|i| i.stable_dt).max(1.0 / 240.0);
        let (scroll, drag, zoom_in) = ctx.input(|i| {
            (
                i.smooth_scroll_delta,
                if i.pointer.secondary_down() || i.pointer.middle_down() { i.pointer.delta() } else { egui::Vec2::ZERO },
                i.smooth_scroll_delta.y,
            )
        });
        // wheel: zoom toward cursor (ctrl-free; shift+wheel pans horizontally)
        if zoom_in.abs() > 18.0 {
            self.zoom_vel += zoom_in * 0.0035;
        }
        // impulse from direct manipulation
        self.cam_vel += drag * 12.0;
        self.cam_vel += scroll * 12.0;
        // zoom velocity decays and applies
        self.zoom_vel *= (0.0001f32).powf(dt); // fast settle
        self.view_zoom = (self.view_zoom * (1.0 + self.zoom_vel * dt)).clamp(0.25, 4.0);
        // pan velocity decays with exponential damping => glide
        let damp = (0.0025f32).powf(dt); // ~strong but smooth falloff
        self.cam_vel *= damp;
        // hard stop when tiny, to avoid eternal drift
        if self.cam_vel.length() < 0.5 {
            self.cam_vel = egui::Vec2::ZERO;
        }
        self.view_off += self.cam_vel * dt;

        if self.auto_fit {
            let content_w = (col.max(1) as f32) * (CW + 72.0);
            let content_h = (row.max(1) as f32 + 2.0) * ROW;
            let avail = ui.available_size();
            self.view_off = egui::vec2(
                (avail.x - content_w.min(4000.0)).max(20.0) * 0.5,
                30.0,
            );
            self.view_zoom = 1.0;
            self.cam_vel = egui::Vec2::ZERO;
            self.auto_fit = false;
        }
        ctx.request_repaint(); // keep gliding even without input

        let painter = ui.painter();
        let off = self.view_off;
        let z = self.view_zoom;
        let to_screen = |colf: f32, rowf: f32| {
            let base = egui::pos2(off.x + colf * (CW + 72.0) + CW / 2.0, off.y + rowf * ROW + CH / 2.0);
            let center = egui::pos2(off.x + 60.0, off.y + 40.0);
            center + (base - center) * z
        };

        // edges (between visible boxes)
        let base_alpha = if lit.is_empty() { 0.45 } else { 0.10 };
        for e in &visible_edges {
            let (Some(a), Some(b)) = (box_by_path.get(e.from.as_str()), box_by_path.get(e.to.as_str())) else { continue };
            let pa = to_screen(a.x, a.y);
            let pb = to_screen(b.x, b.y);
            let hot = !lit.is_empty() && lit.contains(&e.from) && lit.contains(&e.to);
            let color = if hot { self.theme.accent } else { self.theme.text2.gamma_multiply(base_alpha) };
            let mid = egui::pos2((pa.x + pb.x) / 2.0 + ((pb.x - pa.x).abs() * 0.2).max(20.0) * if pb.x >= pa.x { 1.0 } else { -1.0 }, (pa.y + pb.y) / 2.0);
            painter.add(egui::Shape::line(
                vec![pa, egui::pos2(pa.x + (mid.x - pa.x) * 0.7, pa.y), egui::pos2(pb.x - (pb.x - mid.x) * 0.7, pb.y), pb],
                egui::Stroke::new(1.0, color),
            ));
        }
        // folder header labels + boxes
        for (name, c, r) in &heads {
            let p = to_screen(*c, *r);
            painter.text(
                egui::pos2(p.x - CW / 2.0, p.y - CH / 2.0 - 10.0),
                egui::Align2::LEFT_CENTER,
                format!("{name}/"),
                egui::FontId::proportional(13.0),
                self.theme.accent,
            );
        }
        let mut clicks: Vec<String> = vec![];
        for b in &boxes {
            let n = &tree.nodes[b.node];
            let p = to_screen(b.x, b.y);
            let size = egui::vec2(CW * z, (CH - 6.0) * z);
            let rect = egui::Rect::from_center_size(p, size);
            let color = if b.test_card { self.theme.accent } else { self.node_color(tree, b.node) };
            let on = lit.is_empty() || lit.contains(&n.p);
            let fill = if n.dir { color.lerp_to_gamma(self.theme.panel, 0.4) } else { self.theme.panel };
            let stroke_c = if on { color } else { self.theme.line };
            painter.rect_filled(rect, 4.0, fill);
            painter.rect_stroke(rect, 4.0, egui::Stroke::new(if on { 1.4 } else { 0.7 }, stroke_c), egui::StrokeKind::Middle);
            let is_test = self.graph.as_ref().map(|g| g.test_by.contains_key(&n.p)).unwrap_or(false);
            let label = if is_test && !n.dir { format!("{} · test", n.name) } else if n.dir { format!("{}/", n.name) } else { n.name.clone() };
            painter.text(
                egui::pos2(rect.left() + 8.0 * z, p.y),
                egui::Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional((12.5 * z).clamp(7.0, 30.0)),
                if on { self.theme.text } else { self.theme.text2.gamma_multiply(0.5) },
            );
            let resp = ui.interact(rect, egui::Id::new(&n.p), egui::Sense::click());
            if resp.clicked() {
                clicks.push(n.p.clone());
            }
        }
        for c in clicks {
            let is_dir = self.tree.as_ref().map(|t| t.by_path.get(&c).map(|&ix| t.nodes[ix].dir).unwrap_or(false)).unwrap_or(false);
            if is_dir {
                if self.open.contains(&c) {
                    self.open.remove(&c);
                    self.tree_open.remove(&c);
                } else {
                    self.open.insert(c.clone());
                    self.tree_open.insert(c);
                }
            } else {
                self.select(&c);
            }
        }
    }

    fn layout_subtree(
        &self,
        tree: &Tree,
        ix: usize,
        col: &mut usize,
        row: &mut usize,
        depth: usize,
        limit: usize,
        out: &mut Vec<Box2>,
    ) {
        out.push(Box2 { node: ix, x: *col as f32, y: *row as f32, test_card: false });
        *row += 1;
        if depth >= limit || !self.open.contains(&tree.nodes[ix].p) {
            return;
        }
        for &k in &tree.nodes[ix].kids {
            if *row >= MAXR {
                *col += 1;
                *row = 0;
            }
            self.layout_subtree(tree, k, col, row, depth + 1, limit, out);
        }
    }
}

fn parent_of_path(p: &str) -> Option<&str> {
    p.rsplit_once('/').map(|(d, _)| d)
}
