#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod explorer;
mod theme;

use eframe::egui::{
    self, Align2, CentralPanel, Color32, FontId, Frame, Id, Key, Margin, MenuBar, Modifiers, Panel,
    Pos2, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, pos2, vec2,
};
use explorer::{Listing, View};
use fyndr_core::paths::Drive;
use fyndr_core::{EntryRef, Hit, Live, Query, QueryOpts, SearchOpts, SortKey, paths};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use theme::{ACCENT, BORDER, ERROR, HOVER, MUTED, PANEL, SELECT, STRIPE, TEXT};

const MAX_ROWS: usize = 200_000;
const ROW_H: f32 = 22.0;
const SIDEBAR: Color32 = Color32::from_rgb(0x1a, 0x1a, 0x1b);
const SIDE_ACTIVE: Color32 = Color32::from_rgb(0x37, 0x37, 0x3b);
const HELP: &str = "\
foo               ad foo içerir (büyük/küçük harf fark etmez)
\"iki kelime\"      tırnaklı ifade
*.rs  te?t*       joker karakter, adın tamamıyla eşleşir
src\\main          ayraç içeren terim tam yolda aranır
!tmp              terimi dışla
ext:rs;toml       uzantılar
size:>10mb        size:1kb..5mb   (b kb mb gb tb)
dm:2024-05-01     dm:>2024-01-01  dm:7d (son 7 gün)  dm:<30d (daha eski)
file:  folder:    yalnızca dosya / klasör
path:projeler     tam yolda metin ara
regex:^v\\d+       ada regex uygula

Boşluklu terimlerin hepsi eşleşmelidir (AND).
Arama kutusu boşken dosya gezgini görünür.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Any,
    Files,
    Dirs,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lay {
    Search,
    Folder,
}

struct Req {
    seq: u64,
    query: String,
    opts: QueryOpts,
    sort: SortKey,
    desc: bool,
}

struct Resp {
    seq: u64,
    elapsed: Duration,
    out: Result<(usize, Vec<EntryRef>), String>,
}

struct Results {
    total: usize,
    refs: Vec<EntryRef>,
    elapsed: Duration,
}

type Signature = (String, bool, bool, Kind, SortKey, bool, Option<String>);

enum Act {
    Select(usize),
    Open(String),
    Navigate(PathBuf),
    Reveal(String),
    Copy(String),
    GoTo(String),
    Pin(PathBuf),
    Unpin(PathBuf),
}

struct App {
    live: Live,
    tx: Sender<Req>,
    rx: Receiver<Resp>,
    query: String,
    case: bool,
    regex: bool,
    kind: Kind,
    sort: SortKey,
    desc: bool,
    scope_folder: bool,
    results: Option<Results>,
    error: Option<String>,
    seq: u64,
    sent_sig: Option<Signature>,
    sent_gen: u64,
    last_dispatch: Instant,

    view: View,
    back: Vec<View>,
    fwd: Vec<View>,
    listing: Option<Listing>,
    rows: Vec<Hit>,
    rows_key: (SortKey, bool, bool),
    list_seq: u64,
    list_tx: Sender<(u64, Listing)>,
    list_rx: Receiver<(u64, Listing)>,
    loading: bool,
    pending_select: Option<String>,
    drives: Vec<Drive>,
    drives_tx: Sender<Vec<Drive>>,
    drives_rx: Receiver<Vec<Drive>>,
    drives_at: Instant,
    drives_pending: bool,
    pins: Vec<PathBuf>,
    known: Vec<(&'static str, PathBuf)>,
    show_hidden: bool,
    pc_open: bool,
    drives_open: bool,

    selected: Option<usize>,
    scroll_to: Option<usize>,
    scroll_state: (f32, f32),
    input_id: Id,
    addr_id: Id,
    address: String,
    focus_input: bool,
    focus_address: bool,
    show_help: bool,
    notice: Option<String>,
}

fn fmt_num(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

fn fmt_size(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut u) = (n as f64, 0);
    while v >= 1024.0 && u < U.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", U[u]) }
}

fn fmt_date(secs: i64) -> String {
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%d.%m.%Y %H:%M").to_string())
        .unwrap_or_default()
}

fn open_path(path: &str) {
    let _ = open::that(path);
}

fn reveal(path: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{path}\""))
            .spawn();
    }
    #[cfg(not(windows))]
    if let Some(parent) = std::path::Path::new(path).parent() {
        let _ = open::that(parent);
    }
}

fn spawn_worker(live: Live, ctx: egui::Context, rx: Receiver<Req>, tx: Sender<Resp>) {
    std::thread::spawn(move || {
        while let Ok(mut req) = rx.recv() {
            while let Ok(newer) = rx.try_recv() {
                req = newer;
            }
            let start = Instant::now();
            let out = Query::parse(&req.query, req.opts).map_err(|e| e.to_string()).map(|q| {
                let db = live.read();
                let r = db.search(
                    &q,
                    &SearchOpts { limit: MAX_ROWS, offset: 0, sort: req.sort, descending: req.desc },
                );
                (r.total, r.refs)
            });
            if tx.send(Resp { seq: req.seq, elapsed: start.elapsed(), out }).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    });
}

// ------------------------------------------------------------------ table drawing

struct Col {
    l: f32,
    r: f32,
    right: bool,
}

/// Column rectangles: `[name, c1, c2, c3]`.
/// Search: name, path, size, modified. Folder: name, modified, type, size.
fn columns(rect: Rect, lay: Lay) -> [Col; 4] {
    let right = rect.right() - 12.0;
    let name_l = rect.left() + 34.0;
    match lay {
        Lay::Search => {
            let date = Col { l: right - 120.0, r: right, right: false };
            let size = Col { l: date.l - 14.0 - 80.0, r: date.l - 14.0, right: true };
            let name_w = ((size.l - 12.0 - name_l) * 0.38).clamp(140.0, 480.0);
            let name = Col { l: name_l, r: name_l + name_w, right: false };
            let path = Col { l: name.r + 12.0, r: size.l - 12.0, right: false };
            [name, path, size, date]
        }
        Lay::Folder => {
            let size = Col { l: right - 80.0, r: right, right: true };
            let ty = Col { l: size.l - 14.0 - 130.0, r: size.l - 14.0, right: false };
            let date = Col { l: ty.l - 14.0 - 140.0, r: ty.l - 14.0, right: false };
            let name = Col { l: name_l, r: date.l - 12.0, right: false };
            [name, date, ty, size]
        }
    }
}

fn header_fields(lay: Lay) -> [(&'static str, Option<SortKey>); 4] {
    match lay {
        Lay::Search => [
            ("Ad", Some(SortKey::Name)),
            ("Yol", Some(SortKey::Path)),
            ("Boyut", Some(SortKey::Size)),
            ("Değiştirilme", Some(SortKey::Modified)),
        ],
        Lay::Folder => [
            ("Ad", Some(SortKey::Name)),
            ("Değiştirilme", Some(SortKey::Modified)),
            ("Tür", None),
            ("Boyut", Some(SortKey::Size)),
        ],
    }
}

fn cell_text(h: &Hit, lay: Lay, col: usize) -> String {
    let size = || if h.is_dir { String::new() } else { fmt_size(h.size) };
    match (lay, col) {
        (Lay::Search, 1) => std::path::Path::new(&h.path)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        (Lay::Search, 2) => size(),
        (Lay::Search, 3) => fmt_date(h.modified),
        (Lay::Folder, 1) => fmt_date(h.modified),
        (Lay::Folder, 2) => explorer::type_name(h),
        (Lay::Folder, 3) => size(),
        _ => String::new(),
    }
}

fn draw_header(ui: &mut egui::Ui, lay: Lay, sort: &mut SortKey, desc: &mut bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, PANEL);
    let cols = columns(rect, lay);
    let arrow = if *desc { "  ↓" } else { "  ↑" };
    for (i, (label, key)) in header_fields(lay).into_iter().enumerate() {
        let c = &cols[i];
        let cell = Rect::from_min_max(pos2(c.l - 4.0, rect.top()), pos2(c.r + 4.0, rect.bottom()));
        let resp = ui.interact(cell, ui.scope_id().with(("hdr", i)), Sense::click());
        let active = key.is_some_and(|k| k == *sort);
        if key.is_some() && resp.hovered() {
            ui.painter().rect_filled(cell, 0.0, HOVER);
        }
        let text = if active { format!("{label}{arrow}") } else { label.to_owned() };
        let (x, align) = if c.right { (c.r, Align2::RIGHT_CENTER) } else { (c.l, Align2::LEFT_CENTER) };
        ui.painter_at(cell).text(
            pos2(x, rect.center().y),
            align,
            text,
            FontId::proportional(13.0),
            if active { TEXT } else { MUTED },
        );
        if let Some(key) = key {
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                if active {
                    *desc = !*desc;
                } else {
                    *sort = key;
                    *desc = matches!(key, SortKey::Size | SortKey::Modified);
                }
            }
        }
    }
    ui.painter()
        .line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, BORDER));
}

struct ListState<'a> {
    selected: &'a mut Option<usize>,
    scroll_to: &'a mut Option<usize>,
    scroll_state: &'a mut (f32, f32),
}

/// Virtualised row list shared by search results and folder listings.
fn list_ui(
    ui: &mut egui::Ui,
    count: usize,
    lay: Lay,
    get: &dyn Fn(usize) -> Option<Hit>,
    st: ListState,
    pins: &[PathBuf],
) -> Option<Act> {
    let mut act: Option<Act> = None;
    let mut area = ScrollArea::vertical().auto_shrink([false, false]);
    if let Some(sel) = st.scroll_to.take() {
        let (off, view) = *st.scroll_state;
        let top = sel as f32 * ROW_H;
        if top < off {
            area = area.vertical_scroll_offset(top);
        } else if top + ROW_H > off + view {
            area = area.vertical_scroll_offset(top + ROW_H - view);
        }
    }
    let out = area.show_rows(ui, ROW_H, count, |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for i in range {
            let Some(hit) = get(i) else {
                ui.allocate_space(vec2(ui.available_width(), ROW_H));
                continue;
            };
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
            let selected = *st.selected == Some(i);
            let fill = if selected {
                Some(SELECT)
            } else if resp.hovered() {
                Some(HOVER)
            } else if i % 2 == 1 {
                Some(STRIPE)
            } else {
                None
            };
            if let Some(f) = fill {
                ui.painter().rect_filled(rect, 0.0, f);
            }
            let cols = columns(rect, lay);
            let mid = rect.center().y;
            if hit.is_dir {
                theme::folder_icon(ui.painter(), pos2(rect.left() + 20.0, mid), theme::FOLDER);
            } else {
                theme::file_icon(ui.painter(), pos2(rect.left() + 20.0, mid), theme::FILE);
            }
            let muted = if selected { Color32::from_gray(0xc8) } else { MUTED };
            for (ci, c) in cols.iter().enumerate() {
                let (text, color) = if ci == 0 { (hit.name.clone(), TEXT) } else { (cell_text(&hit, lay, ci), muted) };
                if text.is_empty() {
                    continue;
                }
                let clip = ui.painter_at(Rect::from_min_max(
                    pos2(c.l, rect.top()),
                    pos2(c.r + if ci == 0 { -4.0 } else { 0.0 }, rect.bottom()),
                ));
                let (x, align) = if c.right { (c.r, Align2::RIGHT_CENTER) } else { (c.l, Align2::LEFT_CENTER) };
                clip.text(pos2(x, mid), align, text, FontId::proportional(if ci == 0 { 13.5 } else { 13.0 }), color);
            }

            if resp.clicked() || resp.secondary_clicked() {
                act = Some(Act::Select(i));
            }
            if resp.double_clicked() {
                act = Some(if hit.is_dir { Act::Navigate(PathBuf::from(&hit.path)) } else { Act::Open(hit.path.clone()) });
            }
            resp.context_menu(|ui| {
                if ui.button("Aç").clicked() {
                    act = Some(if hit.is_dir { Act::Navigate(PathBuf::from(&hit.path)) } else { Act::Open(hit.path.clone()) });
                    ui.close();
                }
                if lay == Lay::Search && ui.button("Konuma git").clicked() {
                    act = Some(Act::GoTo(hit.path.clone()));
                    ui.close();
                }
                if ui.button("Windows Gezgini'nde göster").clicked() {
                    act = Some(Act::Reveal(hit.path.clone()));
                    ui.close();
                }
                if hit.is_dir {
                    let p = PathBuf::from(&hit.path);
                    if pins.contains(&p) {
                        if ui.button("Hızlı erişimden kaldır").clicked() {
                            act = Some(Act::Unpin(p));
                            ui.close();
                        }
                    } else if ui.button("Hızlı erişime sabitle").clicked() {
                        act = Some(Act::Pin(p));
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("Yolu kopyala").clicked() {
                    act = Some(Act::Copy(hit.path.clone()));
                    ui.close();
                }
                if ui.button("Adı kopyala").clicked() {
                    act = Some(Act::Copy(hit.name.clone()));
                    ui.close();
                }
            });
        }
    });
    *st.scroll_state = (out.state.clamped_offset().y, out.inner_rect.height());
    act
}

fn framed(ui: &mut egui::Ui, width: f32, focused: bool, content: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .stroke(Stroke::new(1.0, if focused { ACCENT.gamma_multiply(0.7) } else { BORDER }))
        .corner_radius(4)
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(width - 18.0);
            ui.horizontal(content);
        });
}

fn side_row(
    ui: &mut egui::Ui,
    label: &str,
    active: bool,
    indent: f32,
    icon: impl FnOnce(&egui::Painter, Pos2),
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    if active {
        ui.painter().rect_filled(rect.shrink2(vec2(4.0, 0.0)), 6.0, SIDE_ACTIVE);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect.shrink2(vec2(4.0, 0.0)), 6.0, HOVER);
    }
    icon(ui.painter(), pos2(rect.left() + indent + 24.0, rect.center().y));
    ui.painter_at(rect).text(
        pos2(rect.left() + indent + 42.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.5),
        TEXT,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

impl App {
    fn new(live: Live, ctx: egui::Context) -> Self {
        let (tx, worker_rx) = channel();
        let (worker_tx, rx) = channel();
        spawn_worker(live.clone(), ctx.clone(), worker_rx, worker_tx);
        let (list_tx, list_rx) = channel();
        let (drives_tx, drives_rx) = channel();
        let mut app = Self {
            live,
            tx,
            rx,
            query: String::new(),
            case: false,
            regex: false,
            kind: Kind::Any,
            sort: SortKey::Name,
            desc: false,
            scope_folder: false,
            results: None,
            error: None,
            seq: 0,
            sent_sig: None,
            sent_gen: 0,
            last_dispatch: Instant::now(),
            view: View::ThisPc,
            back: Vec::new(),
            fwd: Vec::new(),
            listing: None,
            rows: Vec::new(),
            rows_key: (SortKey::Name, false, false),
            list_seq: 0,
            list_tx,
            list_rx,
            loading: false,
            pending_select: None,
            drives: Vec::new(),
            drives_tx,
            drives_rx,
            drives_at: Instant::now(),
            drives_pending: false,
            pins: explorer::load_pins(),
            known: explorer::known_folders(),
            show_hidden: false,
            pc_open: true,
            drives_open: true,
            selected: None,
            scroll_to: None,
            scroll_state: (0.0, 0.0),
            input_id: Id::unique("fyndr-query"),
            addr_id: Id::unique("fyndr-address"),
            address: String::new(),
            focus_input: true,
            focus_address: false,
            show_help: false,
            notice: None,
        };
        app.load_view(&ctx);
        app
    }

    // ------------------------------------------------------------- navigation

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    fn request_drives(&mut self, ctx: &egui::Context) {
        if self.drives_pending {
            return;
        }
        self.drives_pending = true;
        let (tx, ctx) = (self.drives_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(paths::drives());
            ctx.request_repaint();
        });
    }

    fn load_view(&mut self, ctx: &egui::Context) {
        self.selected = None;
        self.scroll_to = None;
        self.scroll_state = (0.0, 0.0);
        self.notice = None;
        match self.view.clone() {
            View::ThisPc => {
                self.request_drives(ctx);
            }
            View::Folder(path) => {
                self.list_seq += 1;
                self.loading = true;
                self.listing = None;
                self.rows.clear();
                let (seq, tx, ctx) = (self.list_seq, self.list_tx.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let _ = tx.send((seq, explorer::read_listing(&path)));
                    ctx.request_repaint();
                });
            }
        }
    }

    fn navigate(&mut self, view: View, ctx: &egui::Context) {
        if view != self.view {
            let old = std::mem::replace(&mut self.view, view);
            self.back.push(old);
            self.fwd.clear();
        }
        self.query.clear();
        self.load_view(ctx);
    }

    fn go_back(&mut self, ctx: &egui::Context) {
        if let Some(v) = self.back.pop() {
            let cur = std::mem::replace(&mut self.view, v);
            self.fwd.push(cur);
            self.query.clear();
            self.load_view(ctx);
        }
    }

    fn go_forward(&mut self, ctx: &egui::Context) {
        if let Some(v) = self.fwd.pop() {
            let cur = std::mem::replace(&mut self.view, v);
            self.back.push(cur);
            self.query.clear();
            self.load_view(ctx);
        }
    }

    fn go_up(&mut self, ctx: &egui::Context) {
        if let Some(parent) = explorer::parent_view(&self.view) {
            self.navigate(parent, ctx);
        }
    }

    fn go_address(&mut self, ctx: &egui::Context) {
        let t = self.address.trim().trim_matches('"').to_owned();
        if t.is_empty() || t.eq_ignore_ascii_case("bu bilgisayar") {
            self.navigate(View::ThisPc, ctx);
            return;
        }
        let p = PathBuf::from(&t);
        if p.is_dir() {
            let p = paths::normalize_root(&p).unwrap_or(p);
            self.navigate(View::Folder(p), ctx);
        } else if p.exists() {
            open_path(&t);
        } else {
            self.notice = Some(format!("Yol bulunamadı: {t}"));
        }
    }

    fn row_count(&self) -> usize {
        if self.searching() {
            self.results.as_ref().map_or(0, |r| r.refs.len())
        } else {
            match self.view {
                View::ThisPc => self.drives.len(),
                View::Folder(_) => self.rows.len(),
            }
        }
    }

    fn current_hit(&self, i: usize) -> Option<Hit> {
        if self.searching() {
            let r = *self.results.as_ref()?.refs.get(i)?;
            self.live.read().hit(r)
        } else {
            self.rows.get(i).cloned()
        }
    }

    fn activate(&mut self, i: usize, ctx: &egui::Context) {
        if !self.searching() && self.view == View::ThisPc {
            if let Some(d) = self.drives.get(i) {
                let root = d.root.clone();
                self.navigate(View::Folder(root), ctx);
            }
            return;
        }
        if let Some(h) = self.current_hit(i) {
            if h.is_dir {
                self.navigate(View::Folder(PathBuf::from(h.path)), ctx);
            } else {
                open_path(&h.path);
            }
        }
    }

    fn apply(&mut self, act: Act, ctx: &egui::Context) {
        match act {
            Act::Select(i) => self.selected = Some(i),
            Act::Open(p) => open_path(&p),
            Act::Navigate(p) => self.navigate(View::Folder(p), ctx),
            Act::Reveal(p) => reveal(&p),
            Act::Copy(t) => ctx.copy_text(t),
            Act::GoTo(p) => {
                let parent = std::path::Path::new(&p).parent().map(|x| x.to_path_buf());
                if let Some(parent) = parent {
                    self.navigate(View::Folder(parent), ctx);
                    self.pending_select = Some(p);
                }
            }
            Act::Pin(p) => {
                if !self.pins.contains(&p) {
                    self.pins.push(p);
                    explorer::save_pins(&self.pins);
                }
            }
            Act::Unpin(p) => {
                self.pins.retain(|x| x != &p);
                explorer::save_pins(&self.pins);
            }
        }
    }

    // ------------------------------------------------------------- background state

    fn scope_path(&self) -> Option<String> {
        match (&self.view, self.scope_folder) {
            (View::Folder(p), true) => {
                let mut s = p.to_string_lossy().into_owned();
                if !s.ends_with(['\\', '/']) {
                    s.push('\\');
                }
                Some(s)
            }
            _ => None,
        }
    }

    fn signature(&self) -> Signature {
        (
            self.query.trim().to_owned(),
            self.case,
            self.regex,
            self.kind,
            self.sort,
            self.desc,
            self.scope_path(),
        )
    }

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(resp) = self.rx.try_recv() {
            if resp.seq != self.seq {
                continue;
            }
            match resp.out {
                Ok((total, refs)) => {
                    if self.selected.is_some_and(|s| s >= refs.len()) {
                        self.selected = None;
                    }
                    self.results = Some(Results { total, refs, elapsed: resp.elapsed });
                    self.error = None;
                }
                Err(e) => self.error = Some(e),
            }
        }
        while let Ok((seq, listing)) = self.list_rx.try_recv() {
            if seq == self.list_seq {
                self.listing = Some(listing);
                self.loading = false;
                self.rows_key = (SortKey::Name, false, !self.show_hidden); // force rebuild below
            }
        }
        while let Ok(d) = self.drives_rx.try_recv() {
            self.drives = d;
            self.drives_at = Instant::now();
            self.drives_pending = false;
        }
        if self.view == View::ThisPc && !self.searching() {
            if self.drives_at.elapsed() >= Duration::from_secs(5) {
                self.request_drives(ctx);
            }
            ctx.request_repaint_after(Duration::from_secs(5));
        }

        let key = (self.sort, self.desc, self.show_hidden);
        if let Some(l) = &self.listing {
            if key != self.rows_key {
                self.rows = explorer::sorted_rows(l, self.sort, self.desc, self.show_hidden);
                self.rows_key = key;
                if let Some(p) = self.pending_select.take() {
                    self.selected = self.rows.iter().position(|h| h.path == p);
                    self.scroll_to = self.selected;
                }
            }
        }

        let sig = self.signature();
        if sig.0.is_empty() {
            self.results = None;
            self.error = None;
            self.sent_sig = None;
        } else {
            let generation = self.live.generation();
            let changed = self.sent_sig.as_ref() != Some(&sig);
            let stale = generation != self.sent_gen;
            if changed || (stale && self.last_dispatch.elapsed() >= Duration::from_millis(300)) {
                if changed {
                    self.selected = None;
                }
                let mut query = sig.0.clone();
                match self.kind {
                    Kind::Files => query.push_str(" file:"),
                    Kind::Dirs => query.push_str(" folder:"),
                    Kind::Any => {}
                }
                if let Some(scope) = &sig.6 {
                    query.push_str(&format!(" path:\"{scope}\""));
                }
                self.seq += 1;
                let _ = self.tx.send(Req {
                    seq: self.seq,
                    query,
                    opts: QueryOpts { case_sensitive: self.case, regex: self.regex },
                    sort: self.sort,
                    desc: self.desc,
                });
                self.sent_sig = Some(sig);
                self.sent_gen = generation;
                self.last_dispatch = Instant::now();
            } else if stale {
                ctx.request_repaint_after(Duration::from_millis(300));
            }
        }
        if self.live.is_scanning() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn rescan(&self) {
        if self.live.is_scanning() {
            return;
        }
        let live = self.live.clone();
        std::thread::spawn(move || {
            let _ = live.index(None, None);
        });
    }

    fn keys(&mut self, ctx: &egui::Context) {
        let typing = ctx.memory(|m| m.has_focus(self.input_id) || m.has_focus(self.addr_id));
        let addr_focus = ctx.memory(|m| m.has_focus(self.addr_id));

        let (back, fwd, up, f5, ctrl_l, ctrl_f) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::ALT, Key::ArrowLeft),
                i.consume_key(Modifiers::ALT, Key::ArrowRight),
                i.consume_key(Modifiers::ALT, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::F5),
                i.consume_key(Modifiers::CTRL, Key::L),
                i.consume_key(Modifiers::CTRL, Key::F),
            )
        });
        if back {
            self.go_back(ctx);
        }
        if fwd {
            self.go_forward(ctx);
        }
        if up {
            self.go_up(ctx);
        }
        if f5 {
            self.load_view(ctx);
        }
        if ctrl_l {
            self.focus_address = true;
        }
        if ctrl_f {
            self.focus_input = true;
        }
        if !typing && !self.searching() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace)) {
            self.go_up(ctx);
        }

        let len = self.row_count();
        if len > 0 && !addr_focus {
            let page = ((self.scroll_state.1 / ROW_H) as usize).max(1);
            let (down, upk, pgdn, pgup, home, end) = ctx.input_mut(|i| {
                let n = Modifiers::NONE;
                (
                    i.consume_key(n, Key::ArrowDown),
                    i.consume_key(n, Key::ArrowUp),
                    i.consume_key(n, Key::PageDown),
                    i.consume_key(n, Key::PageUp),
                    i.consume_key(Modifiers::CTRL, Key::Home),
                    i.consume_key(Modifiers::CTRL, Key::End),
                )
            });
            let cur = self.selected;
            let next = if down {
                Some(cur.map_or(0, |s| (s + 1).min(len - 1)))
            } else if upk {
                Some(cur.map_or(0, |s| s.saturating_sub(1)))
            } else if pgdn {
                Some(cur.map_or(0, |s| (s + page).min(len - 1)))
            } else if pgup {
                Some(cur.map_or(0, |s| s.saturating_sub(page)))
            } else if home {
                Some(0)
            } else if end {
                Some(len - 1)
            } else {
                None
            };
            if next.is_some() {
                self.selected = next;
                self.scroll_to = next;
            }
        }

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.show_help {
                self.show_help = false;
            } else if self.searching() {
                self.query.clear();
                self.focus_input = true;
            } else if addr_focus {
                self.address = self.view.label();
            }
        }
        if !typing && ctx.input(|i| i.key_pressed(Key::Enter)) {
            if let Some(i) = self.selected {
                self.activate(i, ctx);
            }
        }
    }

    // ------------------------------------------------------------------ UI

    fn menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        MenuBar::new().ui(ui, |ui| {
            ui.menu_button("Dosya", |ui| {
                if ui.button("Dizini yeniden tara").clicked() {
                    self.rescan();
                    ui.close();
                }
                if ui.button("Dizini şimdi kaydet").clicked() {
                    let _ = self.live.save();
                    ui.close();
                }
                ui.separator();
                if ui.button("Çıkış").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Görünüm", |ui| {
                ui.checkbox(&mut self.show_hidden, "Gizli ve sistem öğelerini göster");
                if ui.button("Yenile  (F5)").clicked() {
                    self.load_view(ctx);
                    ui.close();
                }
            });
            ui.menu_button("Arama", |ui| {
                ui.checkbox(&mut self.case, "Büyük/küçük harf duyarlı");
                ui.checkbox(&mut self.regex, "Regex");
                ui.checkbox(&mut self.scope_folder, "Yalnızca açık klasörde ara");
                ui.separator();
                ui.radio_value(&mut self.kind, Kind::Any, "Tümü");
                ui.radio_value(&mut self.kind, Kind::Files, "Yalnızca dosyalar");
                ui.radio_value(&mut self.kind, Kind::Dirs, "Yalnızca klasörler");
            });
            ui.menu_button("Yardım", |ui| {
                if ui.button("Sorgu sözdizimi").clicked() {
                    self.show_help = true;
                    ui.close();
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let nav = |ui: &mut egui::Ui, label: &str, enabled: bool| {
                ui.add_enabled(enabled, egui::Button::new(RichText::new(label).size(16.0)).min_size(vec2(30.0, 28.0)))
                    .clicked()
            };
            if nav(ui, "←", !self.back.is_empty()) {
                self.go_back(ctx);
            }
            if nav(ui, "→", !self.fwd.is_empty()) {
                self.go_forward(ctx);
            }
            if nav(ui, "↑", explorer::parent_view(&self.view).is_some()) {
                self.go_up(ctx);
            }

            let in_folder = matches!(self.view, View::Folder(_));
            let reserved = 3.0 * 36.0 + 112.0 + if in_folder { 96.0 } else { 0.0 } + 28.0;
            let total = (ui.available_width() + 3.0 * 36.0 - reserved).max(360.0);
            let addr_w = (total * 0.48).clamp(200.0, 760.0);
            let search_w = (total - addr_w).max(160.0);

            let addr_focused = ctx.memory(|m| m.has_focus(self.addr_id));
            if !addr_focused {
                self.address = self.view.label();
            }
            framed(ui, addr_w, addr_focused, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                match self.view {
                    View::ThisPc => theme::pc_icon(ui.painter(), r.center(), MUTED),
                    View::Folder(_) => theme::folder_icon(ui.painter(), r.center(), theme::FOLDER),
                }
                let resp = ui.add(
                    TextEdit::singleline(&mut self.address)
                        .id(self.addr_id)
                        .font(FontId::proportional(14.0))
                        .frame(Frame::NONE)
                        .desired_width(f32::INFINITY),
                );
                if self.focus_address {
                    resp.request_focus();
                    self.focus_address = false;
                }
                if resp.lost_focus() && ctx.input(|i| i.key_pressed(Key::Enter)) {
                    self.go_address(ctx);
                }
            });

            let search_focused = ctx.memory(|m| m.has_focus(self.input_id));
            framed(ui, search_w, search_focused, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
                theme::search_icon(ui.painter(), r.center() - vec2(2.0, 1.0), MUTED);
                let resp = ui.add(
                    TextEdit::singleline(&mut self.query)
                        .id(self.input_id)
                        .hint_text(RichText::new("Ara…  (ör. ext:pdf size:>10mb dm:7d)").color(MUTED))
                        .font(FontId::proportional(14.0))
                        .frame(Frame::NONE)
                        .desired_width(f32::INFINITY),
                );
                if self.focus_input {
                    resp.request_focus();
                    self.focus_input = false;
                }
                if resp.lost_focus() && ctx.input(|i| i.key_pressed(Key::Enter)) {
                    match self.selected {
                        Some(i) => self.activate(i, ctx),
                        None => {
                            if self.row_count() > 0 {
                                self.selected = Some(0);
                                self.scroll_to = Some(0);
                            }
                        }
                    }
                    self.focus_input = true;
                }
            });
            if in_folder {
                ui.toggle_value(&mut self.scope_folder, "Bu klasörde")
                    .on_hover_text("Aramayı yalnızca açık klasörle sınırla");
            }
            egui::ComboBox::from_id_salt("kind")
                .width(96.0)
                .selected_text(match self.kind {
                    Kind::Any => "Tümü",
                    Kind::Files => "Dosyalar",
                    Kind::Dirs => "Klasörler",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.kind, Kind::Any, "Tümü");
                    ui.selectable_value(&mut self.kind, Kind::Files, "Dosyalar");
                    ui.selectable_value(&mut self.kind, Kind::Dirs, "Klasörler");
                });
        });
        if let Some(e) = self.error.as_ref().or(self.notice.as_ref()) {
            ui.label(RichText::new(e).size(12.5).color(ERROR));
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut go: Option<View> = None;
        let mut unpin: Option<PathBuf> = None;
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add_space(6.0);
            let tints = [
                Color32::from_rgb(0x4a, 0xa3, 0xdf),
                Color32::from_rgb(0x3f, 0xb8, 0x7a),
                Color32::from_rgb(0x8f, 0xa6, 0xc4),
                Color32::from_rgb(0x4a, 0x8f, 0xe0),
                Color32::from_rgb(0xe0, 0x6a, 0x5a),
                Color32::from_rgb(0x9a, 0x6a, 0xd8),
            ];
            for (i, (label, path)) in self.known.iter().enumerate() {
                let active = self.view == View::Folder(path.clone());
                let tint = tints[i % tints.len()];
                if side_row(ui, label, active, 0.0, |p, c| theme::folder_icon(p, c, tint)).clicked() {
                    go = Some(View::Folder(path.clone()));
                }
            }
            for path in &self.pins {
                if self.known.iter().any(|(_, k)| k == path) {
                    continue;
                }
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                let active = self.view == View::Folder(path.clone());
                let resp = side_row(ui, &name, active, 0.0, |p, c| theme::folder_icon(p, c, theme::FOLDER));
                if resp.clicked() {
                    go = Some(View::Folder(path.clone()));
                }
                resp.context_menu(|ui| {
                    if ui.button("Hızlı erişimden kaldır").clicked() {
                        unpin = Some(path.clone());
                        ui.close();
                    }
                });
            }

            ui.add_space(8.0);
            let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().rect_filled(line.shrink2(vec2(8.0, 0.0)), 0.0, BORDER);
            ui.add_space(8.0);

            let active = self.view == View::ThisPc;
            let resp = side_row(ui, "Bu bilgisayar", active, 0.0, |p, c| theme::pc_icon(p, c, ACCENT));
            let chevron_rect = Rect::from_center_size(pos2(resp.rect.left() + 10.0, resp.rect.center().y), vec2(16.0, 20.0));
            theme::chevron(ui.painter(), chevron_rect.center(), self.pc_open, MUTED);
            if resp.clicked() {
                let on_chevron = resp.interact_pointer_pos().is_some_and(|p| chevron_rect.expand(4.0).contains(p));
                if on_chevron {
                    self.pc_open = !self.pc_open;
                } else {
                    go = Some(View::ThisPc);
                }
            }
            if self.pc_open {
                for d in &self.drives {
                    let active = self.view == View::Folder(d.root.clone());
                    let resp = side_row(ui, &d.display_name(), active, 16.0, |p, c| {
                        theme::drive_icon(p, Rect::from_center_size(c, vec2(18.0, 18.0)))
                    });
                    if resp.clicked() {
                        go = Some(View::Folder(d.root.clone()));
                    }
                }
            }
        });
        if let Some(p) = unpin {
            self.apply(Act::Unpin(p), ctx);
        }
        if let Some(v) = go {
            self.navigate(v, ctx);
        }
    }

    fn thispc(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut act: Option<Act> = None;
        ui.add_space(10.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
        theme::chevron(ui.painter(), pos2(rect.left() + 22.0, rect.center().y), self.drives_open, MUTED);
        let gal = ui.painter().text(
            pos2(rect.left() + 38.0, rect.center().y),
            Align2::LEFT_CENTER,
            "Cihazlar ve sürücüler",
            FontId::proportional(14.5),
            TEXT,
        );
        ui.painter().line_segment(
            [pos2(gal.right() + 12.0, rect.center().y), pos2(rect.right() - 16.0, rect.center().y)],
            Stroke::new(1.0, BORDER),
        );
        if resp.clicked() {
            self.drives_open = !self.drives_open;
        }
        if self.drives_open {
            if self.drives.is_empty() {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.label(RichText::new("Sürücüler okunuyor…").size(13.0).color(MUTED));
                });
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                        for (i, d) in self.drives.iter().enumerate() {
                            let (rect, resp) = ui.allocate_exact_size(vec2(300.0, 78.0), Sense::click());
                            let selected = self.selected == Some(i);
                            if selected {
                                ui.painter().rect(rect, 6.0, SELECT, Stroke::new(1.0, ACCENT), egui::StrokeKind::Inside);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(rect, 6.0, HOVER);
                            }
                            theme::drive_icon(ui.painter(), Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(58.0, 58.0)));
                            let tx = rect.left() + 76.0;
                            ui.painter().text(pos2(tx, rect.top() + 12.0), Align2::LEFT_CENTER, d.display_name(), FontId::proportional(14.0), TEXT);
                            if d.total > 0 {
                                let bar = Rect::from_min_size(pos2(tx, rect.top() + 28.0), vec2(rect.right() - tx - 14.0, 15.0));
                                ui.painter().rect_filled(bar, 1.0, theme::BAR_TRACK);
                                let used = 1.0 - d.free as f32 / d.total as f32;
                                let color = if d.free as f64 / d.total as f64 <= 0.05 { theme::BAR_FULL } else { theme::BAR_OK };
                                let fill = Rect::from_min_size(bar.min, vec2(bar.width() * used.clamp(0.0, 1.0), bar.height()));
                                ui.painter().rect_filled(fill, 1.0, color);
                                ui.painter().text(
                                    pos2(tx, rect.top() + 56.0),
                                    Align2::LEFT_CENTER,
                                    format!("{} boş, {} toplam", explorer::fmt_capacity(d.free), explorer::fmt_capacity(d.total)),
                                    FontId::proportional(12.5),
                                    MUTED,
                                );
                            }
                            if resp.clicked() || resp.secondary_clicked() {
                                act = Some(Act::Select(i));
                            }
                            if resp.double_clicked() {
                                act = Some(Act::Navigate(d.root.clone()));
                            }
                            resp.context_menu(|ui| {
                                if ui.button("Aç").clicked() {
                                    act = Some(Act::Navigate(d.root.clone()));
                                    ui.close();
                                }
                                if ui.button("Windows Gezgini'nde göster").clicked() {
                                    act = Some(Act::Open(d.root.to_string_lossy().into_owned()));
                                    ui.close();
                                }
                                if ui.button("Yolu kopyala").clicked() {
                                    act = Some(Act::Copy(d.root.to_string_lossy().into_owned()));
                                    ui.close();
                                }
                            });
                        }
                    });
                });
            });
        }
        if let Some(a) = act {
            self.apply(a, ctx);
        }
    }

    fn central(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.searching() {
            draw_header(ui, Lay::Search, &mut self.sort, &mut self.desc);
            let live = self.live.clone();
            let db = live.read();
            let Some(results) = self.results.as_ref() else { return };
            if results.refs.is_empty() {
                ui.add_space(30.0);
                ui.vertical_centered(|ui| ui.label(RichText::new("Eşleşme yok").size(14.0).color(MUTED)));
                return;
            }
            let get = |i: usize| results.refs.get(i).and_then(|r| db.hit(*r));
            let act = list_ui(
                ui,
                results.refs.len(),
                Lay::Search,
                &get,
                ListState { selected: &mut self.selected, scroll_to: &mut self.scroll_to, scroll_state: &mut self.scroll_state },
                &self.pins,
            );
            drop(db);
            if let Some(a) = act {
                self.apply(a, ctx);
            }
            return;
        }
        match self.view.clone() {
            View::ThisPc => self.thispc(ui, ctx),
            View::Folder(_) => {
                if self.loading {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new("Yükleniyor…").size(14.0).color(MUTED)));
                    return;
                }
                if let Some(e) = self.listing.as_ref().and_then(|l| l.error.clone()) {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(format!("Bu klasör açılamadı: {e}")).size(14.0).color(ERROR))
                    });
                    return;
                }
                draw_header(ui, Lay::Folder, &mut self.sort, &mut self.desc);
                if self.rows.is_empty() {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new("Bu klasör boş.").size(14.0).color(MUTED)));
                    return;
                }
                let rows = &self.rows;
                let get = |i: usize| rows.get(i).cloned();
                let act = list_ui(
                    ui,
                    rows.len(),
                    Lay::Folder,
                    &get,
                    ListState { selected: &mut self.selected, scroll_to: &mut self.scroll_to, scroll_state: &mut self.scroll_state },
                    &self.pins,
                );
                if let Some(a) = act {
                    self.apply(a, ctx);
                }
            }
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let muted = |t: String| RichText::new(t).size(12.5).color(MUTED);
            let left = if self.searching() {
                match &self.results {
                    Some(r) => {
                        let mut s = format!("{} nesne", fmt_num(r.total));
                        if r.total > r.refs.len() {
                            s.push_str(&format!(" (ilk {} gösteriliyor)", fmt_num(r.refs.len())));
                        }
                        s
                    }
                    None => "Aranıyor…".to_owned(),
                }
            } else {
                format!("{} öğe", fmt_num(self.row_count()))
            };
            ui.label(muted(left));
            if let Some(i) = self.selected {
                let detail = if !self.searching() && self.view == View::ThisPc {
                    self.drives.get(i).map(|d| d.root.to_string_lossy().into_owned())
                } else {
                    self.current_hit(i).map(|h| h.path)
                };
                if let Some(d) = detail {
                    ui.label(muted("·".into()));
                    ui.label(RichText::new(d).size(12.5).color(TEXT));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.live.is_scanning() {
                    ui.label(
                        RichText::new(format!("Dizinleniyor… {}", fmt_num(self.live.scanned() as usize)))
                            .size(12.5)
                            .color(ACCENT),
                    );
                } else {
                    ui.label(muted(format!("{} öğe dizinde", fmt_num(self.live.read().entry_count()))));
                }
                if self.searching() {
                    if let Some(r) = &self.results {
                        ui.label(muted(format!("{:.1} ms ·", r.elapsed.as_secs_f64() * 1000.0)));
                    }
                }
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        self.keys(&ctx);

        Panel::top("menu")
            .frame(Frame::new().fill(PANEL).inner_margin(Margin::symmetric(6, 2)))
            .show(ui, |ui| self.menu(ui, &ctx));
        Panel::top("toolbar")
            .frame(Frame::new().fill(theme::BG).inner_margin(Margin::symmetric(8, 8)))
            .show(ui, |ui| self.toolbar(ui, &ctx));
        Panel::bottom("status")
            .frame(Frame::new().fill(PANEL).inner_margin(Margin::symmetric(10, 4)))
            .show(ui, |ui| self.status_bar(ui));
        Panel::left("nav")
            .exact_size(220.0)
            .resizable(false)
            .show_separator_line(true)
            .frame(Frame::new().fill(SIDEBAR).inner_margin(Margin::symmetric(4, 4)))
            .show(ui, |ui| self.sidebar(ui, &ctx));
        CentralPanel::default()
            .frame(Frame::new().fill(theme::BG))
            .show(ui, |ui| self.central(ui, &ctx));

        if self.show_help {
            let mut open = true;
            egui::Window::new("Sorgu sözdizimi")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(&ctx, |ui| {
                    ui.label(RichText::new(HELP).monospace().size(12.5));
                });
            self.show_help = open;
        }
    }

    fn on_exit(&mut self) {
        let _ = self.live.save();
    }
}

fn main() -> eframe::Result<()> {
    let live = Live::open(paths::index_path());
    // The saved index serves searches immediately; a fresh scan on every launch replaces it root by root.
    let had_index = !live.read().shards.is_empty();
    if had_index {
        live.watch();
    }
    let scanner = live.clone();
    std::thread::spawn(move || {
        let _ = scanner.index(None, None);
        if !had_index {
            scanner.watch();
        }
    });
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Fyndr")
            .with_inner_size([1180.0, 740.0])
            .with_min_inner_size([760.0, 420.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png"))
                    .expect("embedded icon is a valid PNG"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "Fyndr",
        options,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            Ok(Box::new(App::new(live, cc.egui_ctx.clone())))
        }),
    )
}
