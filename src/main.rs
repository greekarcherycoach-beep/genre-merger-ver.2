#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod tags;

use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};
use rayon::prelude::*;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use tags::{read_track, write_genres, Track};

const BLUE: Color32 = Color32::from_rgb(74, 144, 226);
const AMBER: Color32 = Color32::from_rgb(214, 150, 30);
const RED: Color32 = Color32::from_rgb(220, 80, 65);
const GREEN: Color32 = Color32::from_rgb(60, 170, 100);
const PURPLE: Color32 = Color32::from_rgb(150, 110, 220);
const TEAL: Color32 = Color32::from_rgb(50, 150, 140);

type Fates = HashMap<String, Option<String>>; // None = διαγραφή

/// Τελικό όνομα ενός genre μετά τους κανόνες (None = διαγράφεται).
fn resolve(f: &Fates, g: &str) -> Option<String> {
    let mut c = g.to_string();
    for _ in 0..20 {
        match f.get(&c) {
            Some(Some(n)) => c = n.clone(),
            Some(None) => return None,
            None => break,
        }
    }
    Some(c)
}

/// Νέα genres ενός αρχείου. Αν περιέχει "solo" τελικό genre, μένει μόνο αυτό.
fn new_genres(f: &Fates, solo: &HashSet<String>, genres: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for g in genres {
        if let Some(r) = resolve(f, g) {
            if !out.contains(&r) { out.push(r); }
        }
    }
    if let Some(t) = out.iter().find(|g| solo.contains(g.as_str())).cloned() { return vec![t]; }
    out
}

enum Msg {
    Scanned(Vec<Track>),
    Progress(usize, usize),
    Applied(usize, Vec<String>),
}

enum Dialog {
    Merge { names: Vec<String>, choice: usize, other: String, only: bool },
    Rename { from: String, new: String },
    Delete { names: Vec<String> },
    Suggest { groups: Vec<(Vec<String>, bool)> },
    Apply,
}

#[derive(PartialEq, Clone, Copy)]
enum Col { Path, Artist, Title, Before, After, Bpm, Key, Cover }

struct App {
    tracks: Vec<Track>,
    root: Option<PathBuf>,
    scanned: bool,
    step: u8,
    // genres (αρχικά ονόματα + πλήθος αρχείων)
    orig: Vec<(String, usize)>,
    ocnt: HashMap<String, usize>,
    fates: Fates,
    solo: HashSet<String>,
    incoming: HashMap<String, usize>,
    sel: HashSet<String>,
    gq: String,
    by_count: bool,
    dialog: Option<Dialog>,
    // φίλτρα αρχείων
    fq: String, fgenre: String, fartist: String, fkey: String, bpm_min: String, bpm_max: String,
    ftype: u8, fcover: u8, fhas: u8, only_changed: bool,
    view: Vec<usize>,
    sort: Vec<(Col, bool)>,
    nch: usize,
    dirty: bool,
    status: String,
    progress: Option<(usize, usize)>,
    rx: Option<Receiver<Msg>>,
}

impl App {
    fn new() -> Self {
        Self {
            tracks: vec![], root: None, scanned: false, step: 1, orig: vec![], ocnt: HashMap::new(),
            fates: HashMap::new(), solo: HashSet::new(), incoming: HashMap::new(), sel: HashSet::new(),
            gq: String::new(), by_count: true, dialog: None,
            fq: String::new(), fgenre: String::new(), fartist: String::new(), fkey: String::new(),
            bpm_min: String::new(), bpm_max: String::new(), ftype: 0, fcover: 0, fhas: 0, only_changed: false,
            view: vec![], sort: vec![(Col::Path, true)], nch: 0, dirty: false,
            status: "Διάλεξε τον φάκελο με τη μουσική σου.".into(), progress: None, rx: None,
        }
    }

    fn set_step(&mut self, n: u8) {
        if n > 1 && !self.scanned { return; }
        self.step = n;
        if n == 3 { self.only_changed = self.nch > 0; self.dirty = true; }
    }

    fn rebuild_orig(&mut self) {
        let mut c: HashMap<String, usize> = HashMap::new();
        for t in &self.tracks {
            let mut seen: HashSet<&String> = HashSet::new();
            for g in &t.genres { if seen.insert(g) { *c.entry(g.clone()).or_default() += 1; } }
        }
        self.orig = c.iter().map(|(k, v)| (k.clone(), *v)).collect();
        self.ocnt = c;
    }

    fn pick_folder(&mut self, ctx: &egui::Context) {
        let Some(dir) = rfd::FileDialog::new().pick_folder() else { return };
        self.root = Some(dir.clone());
        self.tracks.clear(); self.fates.clear(); self.solo.clear(); self.sel.clear();
        self.scanned = false; self.step = 1;
        self.status = "Σάρωση…".into();
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let paths: Vec<PathBuf> = walkdir::WalkDir::new(&dir).into_iter().filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
                .filter(|e| e.path().extension().map_or(false, |x| x.eq_ignore_ascii_case("mp3") || x.eq_ignore_ascii_case("flac")))
                .map(|e| e.into_path()).collect();
            let tracks: Vec<Track> = paths.par_iter().map(|p| read_track(p, &dir)).collect();
            let _ = tx.send(Msg::Scanned(tracks));
            ctx.request_repaint();
        });
    }

    fn apply(&mut self, ctx: &egui::Context) {
        let todo: Vec<Track> = self.tracks.iter().filter(|t| t.changed).cloned().collect();
        if todo.is_empty() { return; }
        let root = self.root.clone();
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.progress = Some((0, todo.len()));
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let total = todo.len();
            let done = std::sync::atomic::AtomicUsize::new(0);
            let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
            let results: Vec<(String, Vec<String>, Vec<String>, Result<(), String>)> = pool.install(|| {
                todo.par_iter().map(|t| {
                    let r = write_genres(t, &t.new_genres);
                    let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    if n % 20 == 0 { let _ = tx.send(Msg::Progress(n, total)); ctx.request_repaint(); }
                    (t.rel.clone(), t.genres.clone(), t.new_genres.clone(), r)
                }).collect()
            });
            let (mut errs, mut log) = (vec![], vec![]);
            for (rel, old, new, r) in &results {
                match r {
                    Ok(()) => log.push(format!(r#"{{"path":{:?},"old":{:?},"new":{:?}}}"#, rel, old, new)),
                    Err(e) => errs.push(format!("{rel}: {e}")),
                }
            }
            if let Some(root) = root {
                let _ = std::fs::write(root.join("genre-merge-log.json"),
                    format!("{{\"done\":[{}],\"errors\":{:?}}}", log.join(",\n"), errs));
            }
            let _ = tx.send(Msg::Applied(log.len(), errs));
            ctx.request_repaint();
        });
    }

    /// Εφαρμογή ενέργειας στο σχέδιο. to=None → διαγραφή. only=true → μένει μόνο το τελικό genre.
    fn act(&mut self, names: &[String], to: Option<String>, only: bool) {
        if only { if let Some(t) = &to { self.solo.insert(t.clone()); } }
        for s in names { if Some(s) != to.as_ref() { self.fates.insert(s.clone(), to.clone()); } }
        if let Some(t) = &to { self.fates.remove(t); }
        self.sel.clear();
        self.dirty = true;
    }

    fn affected(&self, names: &[String]) -> usize {
        self.tracks.iter().filter(|t| t.genres.iter().any(|g| names.contains(g))).count()
    }
    fn others(&self, names: &[String]) -> usize {
        self.tracks.iter().filter(|t| t.genres.iter().any(|g| names.contains(g)) && t.genres.iter().any(|g| !names.contains(g))).count()
    }
    fn empty_after(&self, names: &[String]) -> usize {
        let mut f = self.fates.clone();
        for n in names { f.insert(n.clone(), None); }
        self.tracks.iter().filter(|t| t.err.is_none() && !t.genres.is_empty() && new_genres(&f, &self.solo, &t.genres).is_empty()).count()
    }

    fn recompute(&mut self) {
        let mut inc: HashMap<String, usize> = HashMap::new();
        for k in self.fates.keys() { if let Some(r) = resolve(&self.fates, k) { *inc.entry(r).or_default() += 1; } }
        self.solo.retain(|t| inc.contains_key(t));
        self.incoming = inc;
        let mut nch = 0;
        for t in self.tracks.iter_mut() {
            let ng = new_genres(&self.fates, &self.solo, &t.genres);
            t.changed = t.err.is_none() && !t.genres.is_empty() && ng != t.genres;
            if t.changed { nch += 1; }
            t.new_genres = ng;
            t.hay = format!("{}\n{}\n{}\n{}\n{}", t.rel, t.artist, t.title, t.genres.join("; "), t.new_genres.join("; ")).to_lowercase();
        }
        self.nch = nch;

        let (q, fg, fa, fk) = (self.fq.trim().to_lowercase(), self.fgenre.trim().to_lowercase(), self.fartist.trim().to_lowercase(), self.fkey.trim().to_lowercase());
        let b1: Option<f32> = self.bpm_min.trim().parse().ok();
        let b2: Option<f32> = self.bpm_max.trim().parse().ok();
        let exact = fg.strip_prefix('=').map(|s| s.to_string());
        let tr = &self.tracks;
        let mut v: Vec<usize> = (0..tr.len()).filter(|&i| {
            let t = &tr[i];
            if !q.is_empty() && !t.hay.contains(&q) { return false; }
            if !fg.is_empty() {
                let all = t.genres.iter().chain(t.new_genres.iter());
                let ok = match &exact {
                    Some(e) => all.map(|g| g.to_lowercase()).any(|g| g == *e),
                    None => all.map(|g| g.to_lowercase()).any(|g| g.contains(&fg)),
                };
                if !ok { return false; }
            }
            if !fa.is_empty() && !t.artist.to_lowercase().contains(&fa) { return false; }
            if !fk.is_empty() && !t.key.to_lowercase().contains(&fk) { return false; }
            if let Some(b) = b1 { if !(t.bpm_n >= b) { return false; } }
            if let Some(b) = b2 { if !(t.bpm_n > 0.0 && t.bpm_n <= b) { return false; } }
            if self.ftype == 1 && !t.flac || self.ftype == 2 && t.flac { return false; }
            if self.fcover == 1 && !t.cover || self.fcover == 2 && t.cover { return false; }
            if self.fhas == 1 && t.new_genres.is_empty() || self.fhas == 2 && !t.new_genres.is_empty() { return false; }
            if self.only_changed && !t.changed { return false; }
            true
        }).collect();
        let sort = self.sort.clone();
        v.sort_by(|&a, &b| {
            for (c, asc) in &sort {
                let o = cmp_col(&tr[a], &tr[b], *c);
                if o != Ordering::Equal { return if *asc { o } else { o.reverse() }; }
            }
            Ordering::Equal
        });
        self.view = v;
    }
}

fn ci(a: &str, b: &str) -> Ordering {
    a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase))
}
fn cmp_col(a: &Track, b: &Track, c: Col) -> Ordering {
    let s = |x: &str, y: &str| match (x.is_empty(), y.is_empty()) {
        (true, true) => Ordering::Equal, (true, false) => Ordering::Greater, (false, true) => Ordering::Less,
        _ => ci(x, y),
    };
    match c {
        Col::Path => ci(&a.rel, &b.rel),
        Col::Artist => s(&a.artist, &b.artist),
        Col::Title => s(&a.title, &b.title),
        Col::Before => s(&a.genres.join("; "), &b.genres.join("; ")),
        Col::After => s(&a.new_genres.join("; "), &b.new_genres.join("; ")),
        Col::Bpm => a.bpm_n.partial_cmp(&b.bpm_n).unwrap_or(Ordering::Equal),
        Col::Key => s(&a.key, &b.key),
        Col::Cover => a.cover.cmp(&b.cover),
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let mut msgs = vec![];
        if let Some(rx) = &self.rx { while let Ok(m) = rx.try_recv() { msgs.push(m); } }
        for m in msgs {
            match m {
                Msg::Scanned(t) => {
                    self.tracks = t; self.rx = None; self.rebuild_orig(); self.scanned = !self.tracks.is_empty();
                    self.status = if self.scanned { format!("Έτοιμο: {} αρχεία, {} genres.", self.tracks.len(), self.orig.len()) }
                                  else { "Δεν βρέθηκαν αρχεία MP3 ή FLAC.".into() };
                    if self.scanned { self.step = 2; }
                    self.dirty = true;
                }
                Msg::Progress(d, n) => self.progress = Some((d, n)),
                Msg::Applied(ok, errs) => {
                    self.progress = None; self.rx = None;
                    for t in self.tracks.iter_mut() { if t.changed { t.genres = t.new_genres.clone(); } }
                    self.fates.clear(); self.solo.clear(); self.sel.clear(); self.rebuild_orig(); self.dirty = true;
                    self.status = format!("Ολοκληρώθηκε: {ok} ΟΚ, {} σφάλματα. Log: genre-merge-log.json στον φάκελο.", errs.len());
                }
            }
        }
        let busy = self.rx.is_some();
        if self.dirty { self.dirty = false; self.recompute(); }

        // ---- μπάρα βημάτων ----
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("🏷 Genre Merger").heading().color(TEAL));
                ui.add_space(12.0);
                for (n, icon, label) in [(1u8, "📂", "Φάκελος"), (2, "🏷", "Genres"), (3, "✔", "Έλεγχος & Εφαρμογή")] {
                    let on = self.step == n;
                    let done = self.scanned && n < self.step;
                    let mut txt = RichText::new(format!("{n} · {icon} {label}"));
                    if on { txt = txt.strong().color(TEAL); } else if done { txt = txt.color(GREEN); }
                    let b = egui::Button::new(txt).fill(if on { TEAL.gamma_multiply(0.18) } else { Color32::TRANSPARENT });
                    if ui.add_enabled(!busy && (n == 1 || self.scanned), b).clicked() { self.set_step(n); }
                    if n < 3 { ui.label("—"); }
                }
                if self.nch > 0 { ui.label(RichText::new(format!(" {} αλλαγές ", self.nch)).background_color(AMBER).color(Color32::BLACK).strong()); }
            });
            ui.add_space(4.0);
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(&self.status);
                if let Some((d, n)) = self.progress { ui.add(egui::ProgressBar::new(d as f32 / n.max(1) as f32).desired_width(180.0).text(format!("{d}/{n}"))); }
            });
        });
        if self.step == 2 && self.scanned { self.selection_bar(ctx, busy); }

        let enabled = self.dialog.is_none() && !busy;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_enabled_ui(enabled, |ui| match self.step {
                1 => self.ui_folder(ui, ctx),
                2 => self.ui_genres(ui),
                _ => self.ui_review(ui, ctx),
            });
        });
        self.show_dialog(ctx);
        if self.dirty { self.dirty = false; self.recompute(); }
    }
}

impl App {
    fn ui_folder(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.vertical_centered(|ui| {
            ui.add_space(40.0);
            ui.label(RichText::new("📂").size(54.0));
            ui.heading("Διάλεξε τον φάκελο με τη μουσική σου");
            ui.label("Θα σαρωθούν και οι υποφάκελοι (MP3 και FLAC).\nΤίποτα δεν αλλάζει στα αρχεία μέχρι το βήμα 3.");
            ui.add_space(10.0);
            if ui.add(egui::Button::new(RichText::new("📂  Επιλογή φακέλου").strong().size(16.0)).fill(TEAL.gamma_multiply(0.5))).clicked() { self.pick_folder(ctx); }
            if self.scanned {
                ui.add_space(14.0);
                let mp3 = self.tracks.iter().filter(|t| !t.flac).count();
                ui.label(format!("{} αρχεία ({} mp3, {} flac) · {} genres", self.tracks.len(), mp3, self.tracks.len() - mp3, self.orig.len()));
                if ui.button("Επόμενο: Genres  →").clicked() { self.set_step(2); }
            }
        });
    }

    fn selection_bar(&mut self, ctx: &egui::Context, busy: bool) {
        egui::TopBottomPanel::bottom("selbar").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let n = self.sel.len();
                ui.label(RichText::new(if n == 0 { "Τίποτα επιλεγμένο".to_string() } else { format!("{n} επιλεγμένα") }).strong());
                ui.add_space(10.0);
                let mut names: Vec<String> = self.sel.iter().cloned().collect();
                names.sort_by(|a, b| self.ocnt.get(b).cmp(&self.ocnt.get(a)).then_with(|| a.cmp(b)));
                let en = !busy && self.dialog.is_none();
                ui.vertical(|ui| {
                    if ui.add_enabled(en && n >= 2, egui::Button::new(RichText::new("🔀 Ένωση").color(BLUE).strong())).clicked() {
                        self.dialog = Some(Dialog::Merge { names: names.clone(), choice: 0, other: String::new(), only: true });
                    }
                    ui.small("Πολλά genres → ένα");
                });
                ui.vertical(|ui| {
                    if ui.add_enabled(en && n == 1, egui::Button::new(RichText::new("✏ Μετονομασία").color(AMBER).strong())).clicked() {
                        self.dialog = Some(Dialog::Rename { from: names[0].clone(), new: names[0].clone() });
                    }
                    ui.small("Ένα genre → νέο όνομα");
                });
                ui.vertical(|ui| {
                    if ui.add_enabled(en && n >= 1, egui::Button::new(RichText::new("🗑 Διαγραφή").color(RED).strong())).clicked() {
                        self.dialog = Some(Dialog::Delete { names: names.clone() });
                    }
                    ui.small("Αφαίρεση από τα tags");
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("Επόμενο: Έλεγχος  →").strong()).fill(TEAL.gamma_multiply(0.5))).clicked() { self.set_step(3); }
                });
            });
            ui.add_space(6.0);
        });
    }

    fn ui_genres(&mut self, ui: &mut egui::Ui) {
        ui.heading("Βήμα 2 · Τι θα γίνει με κάθε genre;");
        ui.label("Τίκαρε ένα ή περισσότερα genres και διάλεξε ενέργεια κάτω. Δεν γράφεται τίποτα ακόμα· κάθε αλλαγή φαίνεται δίπλα στο genre και αναιρείται με ↺.");
        ui.horizontal(|ui| {
            ui.label("🔍");
            ui.add(egui::TextEdit::singleline(&mut self.gq).hint_text("Αναζήτηση genre"));
            if ui.button(if self.by_count { "⬇ Πλήθος" } else { "⬆ Α–Ω" }).clicked() { self.by_count = !self.by_count; }
            if ui.button(RichText::new("✨ Βρες παρόμοια").color(PURPLE)).clicked() {
                let mut grp: HashMap<String, Vec<(String, usize)>> = HashMap::new();
                for (g, n) in &self.orig {
                    let k: String = g.to_lowercase().replace('&', "and").chars().filter(|c| c.is_alphanumeric()).collect();
                    if !k.is_empty() { grp.entry(k).or_default().push((g.clone(), *n)); }
                }
                let mut groups: Vec<(Vec<String>, bool)> = vec![];
                for (_, mut v) in grp {
                    if v.len() < 2 { continue; }
                    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                    let names: Vec<String> = v.into_iter().map(|x| x.0).collect();
                    let fin: HashSet<Option<String>> = names.iter().map(|n| resolve(&self.fates, n)).collect();
                    if fin.len() > 1 { groups.push((names, true)); }
                }
                groups.sort();
                self.dialog = Some(Dialog::Suggest { groups });
            }
            if ui.button("Καθαρισμός επιλογής").clicked() { self.sel.clear(); }
        });
        ui.separator();
        let q = self.gq.to_lowercase();
        let mut list: Vec<(String, usize)> = self.orig.iter().filter(|(g, _)| g.to_lowercase().contains(&q)).cloned().collect();
        if self.by_count { list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| ci(&a.0, &b.0))); } else { list.sort_by(|a, b| ci(&a.0, &b.0)); }
        let mut undo: Option<String> = None;
        let mut jump: Option<String> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 24.0, list.len(), |ui, range| {
            for i in range {
                let (g, n) = &list[i];
                let fate = self.fates.contains_key(g);
                let res = resolve(&self.fates, g);
                ui.horizontal(|ui| {
                    let mut on = self.sel.contains(g);
                    let name = if fate && res.is_none() { RichText::new(g).strikethrough().weak() } else { RichText::new(g) };
                    if ui.checkbox(&mut on, name).changed() { if on { self.sel.insert(g.clone()); } else { self.sel.remove(g); } }
                    if fate {
                        match &res {
                            None => { ui.label(RichText::new(" Θα διαγραφεί ").color(RED).strong()); }
                            Some(r) => { ui.label(RichText::new(format!(" → {r} ")).color(GREEN).strong()); }
                        }
                        if ui.small_button("↺").on_hover_text("Αναίρεση").clicked() { undo = Some(g.clone()); }
                    } else if let Some(k) = self.incoming.get(g) {
                        ui.label(RichText::new(format!(" Τελικό όνομα · +{k} ")).color(BLUE).strong());
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("⏷ αρχεία").clicked() { jump = Some(g.clone()); }
                        ui.weak(n.to_string());
                    });
                });
            }
        });
        if let Some(g) = undo { self.fates.remove(&g); self.dirty = true; }
        if let Some(g) = jump { self.fgenre = format!("={g}"); self.only_changed = false; self.step = 3; self.dirty = true; }
    }

    fn ui_review(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.heading("Βήμα 3 · Έλεγχος και εφαρμογή");
        ui.label("Αλλάζει μόνο το πεδίο genre· BPM, key, cover και τα υπόλοιπα tags μένουν όπως είναι.");
        // περίληψη
        let mut groups: Vec<(Option<String>, Vec<String>)> = vec![];
        let mut by: HashMap<Option<String>, Vec<String>> = HashMap::new();
        for k in self.fates.keys() { by.entry(resolve(&self.fates, k)).or_default().push(k.clone()); }
        for (k, mut v) in by { v.sort(); groups.push((k, v)); }
        groups.sort();
        let mut undo: Option<Option<String>> = None;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            if groups.is_empty() { ui.weak("Δεν έχεις ορίσει αλλαγές. Γύρνα στο βήμα 2."); }
            for (to, from) in &groups {
                ui.horizontal_wrapped(|ui| {
                    match to {
                        Some(t) => {
                            let merge = from.len() > 1 || self.ocnt.contains_key(t);
                            ui.label(RichText::new(if merge { "🔀 Ένωση" } else { "✏ Μετονομασία" }).color(if merge { BLUE } else { AMBER }).strong());
                            ui.label(format!("{}  →  {}", from.join(", "), t));
                            if self.solo.contains(t) { ui.weak("· τα αρχεία κρατούν μόνο αυτό"); }
                        }
                        None => {
                            ui.label(RichText::new("🗑 Διαγραφή").color(RED).strong());
                            ui.label(from.join(", "));
                        }
                    }
                    if ui.small_button("↺ Αναίρεση").clicked() { undo = Some(to.clone()); }
                });
            }
            if self.nch > 0 { ui.label(RichText::new(format!("{} αρχεία θα τροποποιηθούν.", self.nch)).strong()); }
        });
        if let Some(to) = undo {
            let keys: Vec<String> = self.fates.keys().filter(|k| resolve(&self.fates, k) == to).cloned().collect();
            for k in keys { self.fates.remove(&k); }
            self.dirty = true;
        }
        ui.add_space(4.0);
        if ui.add_enabled(self.nch > 0, egui::Button::new(RichText::new("✔ Εφαρμογή στα αρχεία").strong()).fill(GREEN.gamma_multiply(0.6))).clicked() {
            self.dialog = Some(Dialog::Apply);
        }
        let _ = ctx;
        ui.separator();
        self.ui_files(ui);
    }

    fn ui_files(&mut self, ui: &mut egui::Ui) {
        let mut ch = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("🔍");
            ch |= ui.add(egui::TextEdit::singleline(&mut self.fq).hint_text("Αναζήτηση παντού")).changed();
            ch |= ui.add(egui::TextEdit::singleline(&mut self.fgenre).hint_text("Genre (= ακριβές)").desired_width(120.0)).changed();
            ch |= ui.add(egui::TextEdit::singleline(&mut self.fartist).hint_text("Καλλιτέχνης").desired_width(110.0)).changed();
            ch |= ui.add(egui::TextEdit::singleline(&mut self.fkey).hint_text("Key").desired_width(50.0)).changed();
            ch |= ui.add(egui::TextEdit::singleline(&mut self.bpm_min).hint_text("BPM από").desired_width(60.0)).changed();
            ch |= ui.add(egui::TextEdit::singleline(&mut self.bpm_max).hint_text("έως").desired_width(50.0)).changed();
        });
        ui.horizontal_wrapped(|ui| {
            ch |= combo(ui, "t", &mut self.ftype, &["Όλοι οι τύποι", "mp3", "flac"]);
            ch |= combo(ui, "c", &mut self.fcover, &["Cover: όλα", "Με cover", "Χωρίς cover"]);
            ch |= combo(ui, "h", &mut self.fhas, &["Genre: όλα", "Με genre", "Χωρίς genre"]);
            ch |= ui.checkbox(&mut self.only_changed, "Μόνο όσα αλλάζουν").changed();
            if ui.button("↺ Καθαρισμός").clicked() {
                self.fq.clear(); self.fgenre.clear(); self.fartist.clear(); self.fkey.clear();
                self.bpm_min.clear(); self.bpm_max.clear(); self.ftype = 0; self.fcover = 0; self.fhas = 0; self.only_changed = false; ch = true;
            }
            ui.weak(format!("{} από {}", self.view.len(), self.tracks.len()));
        });
        let shift = ui.input(|i| i.modifiers.shift);
        let mut clicked: Option<Col> = None;
        let cols = [(Col::Path, "Αρχείο"), (Col::Artist, "Καλλιτέχνης"), (Col::Title, "Τίτλος"), (Col::Before, "Genre πριν"),
                    (Col::After, "Genre μετά"), (Col::Bpm, "BPM"), (Col::Key, "Key"), (Col::Cover, "Cover")];
        let sort = self.sort.clone();
        TableBuilder::new(ui).striped(true).resizable(true)
            .column(Column::initial(300.0).clip(true)).column(Column::initial(150.0).clip(true))
            .column(Column::initial(170.0).clip(true)).column(Column::initial(190.0).clip(true))
            .column(Column::initial(190.0).clip(true))
            .column(Column::exact(50.0)).column(Column::exact(50.0)).column(Column::exact(50.0))
            .header(22.0, |mut h| {
                for (c, name) in cols {
                    h.col(|ui| {
                        let arrow = match sort.iter().position(|s| s.0 == c) {
                            Some(i) => format!(" {}{}", if sort[i].1 { "⬆" } else { "⬇" }, if sort.len() > 1 { (i + 1).to_string() } else { String::new() }),
                            None => String::new(),
                        };
                        if ui.button(RichText::new(format!("{name}{arrow}")).color(TEAL)).clicked() { clicked = Some(c); }
                    });
                }
            })
            .body(|body| {
                body.rows(20.0, self.view.len(), |mut row| {
                    let t = &self.tracks[self.view[row.index()]];
                    row.col(|ui| { ui.label(&t.rel); });
                    row.col(|ui| { ui.label(&t.artist); });
                    row.col(|ui| { ui.label(&t.title); });
                    row.col(|ui| {
                        match &t.err { Some(e) => { ui.colored_label(RED, format!("⚠ {e}")); } None => { ui.label(t.genres.join("; ")); } }
                    });
                    row.col(|ui| {
                        if t.err.is_none() {
                            let s = t.new_genres.join("; ");
                            if t.changed { ui.label(RichText::new(s).color(GREEN).strong()); } else { ui.label(s); }
                        }
                    });
                    row.col(|ui| { if t.bpm_n > 0.0 { ui.label(&t.bpm); } });
                    row.col(|ui| { ui.label(&t.key); });
                    row.col(|ui| { if t.cover { ui.label("🖼"); } });
                });
            });
        if let Some(c) = clicked {
            let pos = self.sort.iter().position(|s| s.0 == c);
            if shift { match pos { Some(i) => self.sort[i].1 = !self.sort[i].1, None => self.sort.push((c, true)) } }
            else { let asc = !(pos == Some(0) && self.sort[0].1); self.sort = vec![(c, asc)]; }
            ch = true;
        }
        if ch { self.dirty = true; }
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else { return };
        let (title, color, ok_text) = match &d {
            Dialog::Merge { .. } => ("🔀 Ένωση σε ένα genre", BLUE, "Ένωση"),
            Dialog::Rename { .. } => ("✏ Μετονομασία genre", AMBER, "Μετονομασία"),
            Dialog::Delete { .. } => ("🗑 Διαγραφή genre", RED, "Διαγραφή genre"),
            Dialog::Suggest { .. } => ("✨ Βρέθηκαν παρόμοια genres", PURPLE, "Ένωση επιλεγμένων"),
            Dialog::Apply => ("✔ Εφαρμογή στα αρχεία", GREEN, "Εφαρμογή"),
        };
        let mut out = 0u8; // 0 = μένει ανοιχτό, 1 = κλείνει, 2 = ΟΚ
        let cnt = |n: &String| self.ocnt.get(n).copied().unwrap_or(0);
        egui::Window::new(RichText::new(title).strong().color(color))
            .collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_max_width(480.0);
                let mut valid = true;
                match &mut d {
                    Dialog::Merge { names, choice, other, only } => {
                        ui.label(format!("Αυτά τα {} genres θα γίνουν ένα. Σε όλα τα αρχεία που τα έχουν θα γραφτεί το τελικό όνομα:", names.len()));
                        ui.horizontal_wrapped(|ui| for n in names.iter() { ui.label(RichText::new(format!(" {} · {} ", n, cnt(n))).background_color(BLUE.gamma_multiply(0.25))); });
                        ui.add_space(6.0);
                        ui.label(RichText::new("Ποιο θα είναι το τελικό όνομα;").strong());
                        for (i, n) in names.iter().enumerate() { ui.radio_value(choice, i, n.as_str()); }
                        ui.horizontal(|ui| { ui.radio_value(choice, names.len(), "Άλλο:"); ui.text_edit_singleline(other); });
                        if *choice == names.len() && other.trim().is_empty() { valid = false; }
                        ui.add_space(6.0);
                        ui.label(RichText::new("Τι γίνεται με τα άλλα genres αυτών των αρχείων;").strong());
                        ui.radio_value(only, true, format!("Κράτα μόνο το τελικό genre (τα υπόλοιπα αφαιρούνται· {} αρχεία έχουν και άλλα)", self.others(names)));
                        ui.radio_value(only, false, "Κράτα και τα άλλα genres (αλλάζουν μόνο τα επιλεγμένα)");
                        ui.weak(format!("{} αρχεία θα αλλάξουν. BPM, key, cover και τα άλλα tags μένουν ως έχουν.", self.affected(names)));
                    }
                    Dialog::Rename { from, new } => {
                        ui.label(format!("Το «{}» ({} αρχεία) θα αντικατασταθεί με το νέο όνομα σε όλα τα αρχεία.", from, cnt(&*from)));
                        ui.text_edit_singleline(new);
                        let v = new.trim();
                        if v.is_empty() || v == from.as_str() { valid = false; }
                        if v != from.as_str() && self.ocnt.contains_key(v) {
                            ui.colored_label(AMBER, format!("Το «{v}» υπάρχει ήδη ({} αρχεία) — τα δύο genres θα ενωθούν.", self.ocnt[v]));
                        }
                        ui.weak(format!("{} αρχεία θα αλλάξουν. Τα άλλα tags μένουν ως έχουν.", cnt(&*from)));
                    }
                    Dialog::Delete { names } => {
                        ui.label("Τα παρακάτω θα αφαιρεθούν από το tag genre των αρχείων. Τα ίδια τα αρχεία δεν σβήνονται και τα άλλα tags δεν αλλάζουν.");
                        ui.horizontal_wrapped(|ui| for n in names.iter() { ui.label(RichText::new(format!(" {} · {} ", n, cnt(n))).background_color(RED.gamma_multiply(0.25))); });
                        ui.weak(format!("{} αρχεία επηρεάζονται.", self.affected(names)));
                        let e = self.empty_after(names);
                        if e > 0 { ui.colored_label(RED, format!("{e} αρχεία θα μείνουν χωρίς κανένα genre.")); }
                    }
                    Dialog::Suggest { groups } => {
                        if groups.is_empty() { ui.label("Δεν βρέθηκαν παρόμοια ονόματα (π.χ. «Hip Hop» / «hip-hop»)."); }
                        else { ui.label("Τίκαρε όσα θες να ενωθούν. Το πιο συχνό όνομα μένει."); }
                        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                            for (names, on) in groups.iter_mut() {
                                ui.checkbox(on, format!("{}  →  {}", names.join(", "), names[0]));
                            }
                        });
                        if groups.is_empty() { valid = false; }
                    }
                    Dialog::Apply => {
                        ui.label(format!("Θα γραφτούν tags σε {} αρχεία. Αλλάζει μόνο το πεδίο genre.", self.nch));
                        ui.weak("Μετά το τέλος γράφεται το genre-merge-log.json (στον φάκελο της μουσικής) με τα παλιά genres κάθε αρχείου.");
                    }
                }
                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Ακύρωση").clicked() { out = 1; }
                    let b = egui::Button::new(RichText::new(ok_text).strong()).fill(color.gamma_multiply(0.55));
                    if ui.add_enabled(valid, b).clicked() { out = 2; }
                });
            });
        match out {
            0 => self.dialog = Some(d),
            2 => match d {
                Dialog::Merge { names, choice, other, only } => {
                    let to = if choice < names.len() { names[choice].clone() } else { other.trim().to_string() };
                    self.act(&names, Some(to), only);
                }
                Dialog::Rename { from, new } => self.act(&[from], Some(new.trim().to_string()), false),
                Dialog::Delete { names } => self.act(&names, None, false),
                Dialog::Suggest { groups } => {
                    for (names, on) in groups {
                        if !on { continue; }
                        for s in &names[1..] { self.fates.insert(s.clone(), Some(names[0].clone())); }
                        self.fates.remove(&names[0]);
                    }
                    self.dirty = true;
                }
                Dialog::Apply => self.apply(ctx),
            },
            _ => {}
        }
    }
}

fn combo(ui: &mut egui::Ui, id: &str, v: &mut u8, items: &[&str]) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id).selected_text(items[*v as usize]).show_ui(ui, |ui| {
        for (i, it) in items.iter().enumerate() { changed |= ui.selectable_value(v, i as u8, *it).changed(); }
    });
    changed
}

fn main() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1150.0, 720.0]).with_title("Genre Merger"),
        ..Default::default()
    };
    eframe::run_native("Genre Merger", opts, Box::new(|_cc| Ok(Box::new(App::new()))))
}
