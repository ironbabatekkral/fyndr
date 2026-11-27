#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod theme;

use eframe::egui::{
    self, Align2, CentralPanel, Color32, FontId, Frame, Id, Key, Margin, MenuBar, Modifiers, Panel,
    Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, pos2, vec2,
};
use fyndr_core::{EntryRef, Live, Query, QueryOpts, SearchOpts, SortKey, paths};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use theme::{ACCENT, BORDER, ERROR, HOVER, MUTED, PANEL, SELECT, STRIPE, TEXT};

const MAX_ROWS: usize = 200_000;
const ROW_H: f32 = 22.0;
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

Boşluklu terimlerin hepsi eşleşmelidir (AND).";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Any,
    Files,
    Dirs,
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

type Signature = (String, bool, bool, Kind, SortKey, bool);

enum Act {
    Open(String),
    Reveal(String),
    Copy(String),
    Select(usize),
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
    results: Option<Results>,
    error: Option<String>,
    seq: u64,
    sent_sig: Option<Signature>,
    sent_gen: u64,
    last_dispatch: Instant,
    selected: Option<usize>,
    scroll_to: Option<usize>,
    scroll_state: (f32, f32),
    input_id: Id,
    focus_input: bool,
    show_help: bool,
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

struct Cols {
    name_l: f32,
    path_l: f32,
    path_r: f32,
    size_l: f32,
    size_r: f32,
    date_l: f32,
    right: f32,
}

fn cols(rect: Rect) -> Cols {
    let right = rect.right() - 12.0;
    let date_l = right - 120.0;
    let size_r = date_l - 14.0;
    let size_l = size_r - 80.0;
    let path_r = size_l - 12.0;
    let name_l = rect.left() + 34.0;
    let name_w = ((path_r - name_l) * 0.38).clamp(140.0, 480.0);
    Cols { name_l, path_l: name_l + name_w + 12.0, path_r, size_l, size_r, date_l, right }
}

impl App {
    fn new(live: Live, ctx: egui::Context) -> Self {
        let (tx, worker_rx) = channel();
        let (worker_tx, rx) = channel();
        spawn_worker(live.clone(), ctx, worker_rx, worker_tx);
        Self {
            live,
            tx,
            rx,
            query: String::new(),
            case: false,
            regex: false,
            kind: Kind::Any,
            sort: SortKey::Name,
            desc: false,
            results: None,
            error: None,
            seq: 0,
            sent_sig: None,
            sent_gen: 0,
            last_dispatch: Instant::now(),
            selected: None,
            scroll_to: None,
            scroll_state: (0.0, 0.0),
            input_id: Id::unique("fyndr-query"),
            focus_input: true,
            show_help: false,
        }
    }

    fn signature(&self) -> Signature {
        (self.query.trim().to_owned(), self.case, self.regex, self.kind, self.sort, self.desc)
    }

    /// Collect finished searches and dispatch a new one when inputs or the index changed.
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

        let sig = self.signature();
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

    fn path_at(&self, i: usize) -> Option<String> {
        let r = *self.results.as_ref()?.refs.get(i)?;
        self.live.read().hit(r).map(|h| h.path)
    }

    fn move_selection(&mut self, ctx: &egui::Context) {
        let len = self.results.as_ref().map_or(0, |r| r.refs.len());
        if len == 0 {
            return;
        }
        let page = ((self.scroll_state.1 / ROW_H) as usize).max(1);
        let (down, up, pgdn, pgup, home, end) = ctx.input_mut(|i| {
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
        } else if up {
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

    fn open_selected(&mut self) {
        if let Some(path) = self.selected.and_then(|i| self.path_at(i)) {
            open_path(&path);
        }
    }

    // ------------------------------------------------------------------ UI

    fn menu(&mut self, ui: &mut egui::Ui) {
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
            ui.menu_button("Arama", |ui| {
                ui.checkbox(&mut self.case, "Büyük/küçük harf duyarlı");
                ui.checkbox(&mut self.regex, "Regex");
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

    fn search_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            let width = ui.available_width() - 130.0;
            Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(4)
                .inner_margin(Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.set_width(width - 18.0);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
                        theme::search_icon(ui.painter(), r.center() - vec2(2.0, 1.0), MUTED);
                        let resp = ui.add(
                            TextEdit::singleline(&mut self.query)
                                .id(self.input_id)
                                .hint_text(RichText::new("Ara…  (ör. ext:pdf size:>10mb dm:7d)").color(MUTED))
                                .font(FontId::proportional(15.0))
                                .frame(Frame::NONE)
                                .desired_width(f32::INFINITY),
                        );
                        if self.focus_input {
                            resp.request_focus();
                            self.focus_input = false;
                        }
                        if resp.lost_focus() && ctx.input(|i| i.key_pressed(Key::Enter)) {
                            if self.selected.is_some() {
                                self.open_selected();
                            } else if self.results.as_ref().is_some_and(|r| !r.refs.is_empty()) {
                                self.selected = Some(0);
                                self.scroll_to = Some(0);
                            }
                            self.focus_input = true;
                        }
                    });
                });
            egui::ComboBox::from_id_salt("kind")
                .width(110.0)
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
        if let Some(e) = &self.error {
            ui.label(RichText::new(e).size(12.5).color(ERROR));
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, PANEL);
        let c = cols(rect);
        let arrow = if self.desc { "  ↓" } else { "  ↑" };
        let fields = [
            ("Ad", SortKey::Name, c.name_l, c.path_l - 8.0, Align2::LEFT_CENTER),
            ("Yol", SortKey::Path, c.path_l, c.path_r, Align2::LEFT_CENTER),
            ("Boyut", SortKey::Size, c.size_l, c.size_r, Align2::RIGHT_CENTER),
            ("Değiştirilme", SortKey::Modified, c.date_l, c.right, Align2::LEFT_CENTER),
        ];
        for (label, key, l, r, align) in fields {
            let cell = Rect::from_min_max(pos2(l - 4.0, rect.top()), pos2(r + 4.0, rect.bottom()));
            let resp = ui.interact(cell, ui.scope_id().with(label), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(cell, 0.0, HOVER);
            }
            let active = self.sort == key;
            let text = if active { format!("{label}{arrow}") } else { label.to_owned() };
            let x = if align == Align2::RIGHT_CENTER { r } else { l };
            ui.painter_at(cell).text(
                pos2(x, rect.center().y),
                align,
                text,
                FontId::proportional(13.0),
                if active { TEXT } else { MUTED },
            );
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                if active {
                    self.desc = !self.desc;
                } else {
                    self.sort = key;
                    self.desc = matches!(key, SortKey::Size | SortKey::Modified);
                }
            }
        }
        ui.painter().line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0, BORDER),
        );
    }

    fn table(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.header(ui);
        let live = self.live.clone();
        let mut act: Option<Act> = None;
        let Some(results) = self.results.as_ref() else {
            return;
        };
        if results.refs.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("Eşleşme yok").size(14.0).color(MUTED)));
            return;
        }
        let db = live.read();
        let count = results.refs.len();
        let mut area = ScrollArea::vertical().auto_shrink([false, false]);
        if let Some(sel) = self.scroll_to.take() {
            let (off, view) = self.scroll_state;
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
                let Some(hit) = db.hit(results.refs[i]) else {
                    ui.allocate_space(vec2(ui.available_width(), ROW_H));
                    continue;
                };
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                let selected = self.selected == Some(i);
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
                let c = cols(rect);
                let mid = rect.center().y;
                if hit.is_dir {
                    theme::folder_icon(ui.painter(), pos2(rect.left() + 20.0, mid), theme::FOLDER);
                } else {
                    theme::file_icon(ui.painter(), pos2(rect.left() + 20.0, mid), theme::FILE);
                }
                let clip = |l: f32, r: f32| {
                    ui.painter_at(Rect::from_min_max(pos2(l, rect.top()), pos2(r, rect.bottom())))
                };
                clip(c.name_l, c.path_l - 8.0).text(
                    pos2(c.name_l, mid),
                    Align2::LEFT_CENTER,
                    &hit.name,
                    FontId::proportional(13.5),
                    TEXT,
                );
                let parent = std::path::Path::new(&hit.path)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let muted = if selected { Color32::from_gray(0xc8) } else { MUTED };
                clip(c.path_l, c.path_r).text(
                    pos2(c.path_l, mid),
                    Align2::LEFT_CENTER,
                    parent,
                    FontId::proportional(13.0),
                    muted,
                );
                if !hit.is_dir {
                    clip(c.size_l, c.size_r).text(
                        pos2(c.size_r, mid),
                        Align2::RIGHT_CENTER,
                        fmt_size(hit.size),
                        FontId::proportional(13.0),
                        muted,
                    );
                }
                clip(c.date_l, c.right).text(
                    pos2(c.date_l, mid),
                    Align2::LEFT_CENTER,
                    fmt_date(hit.modified),
                    FontId::proportional(13.0),
                    muted,
                );

                if resp.clicked() || resp.secondary_clicked() {
                    act = Some(Act::Select(i));
                }
                if resp.double_clicked() {
                    act = Some(Act::Open(hit.path.clone()));
                }
                resp.context_menu(|ui| {
                    if ui.button("Aç").clicked() {
                        act = Some(Act::Open(hit.path.clone()));
                        ui.close();
                    }
                    if ui.button("Klasörde göster").clicked() {
                        act = Some(Act::Reveal(hit.path.clone()));
                        ui.close();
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
        self.scroll_state = (out.state.clamped_offset().y, out.inner_rect.height());
        drop(db);

        match act {
            Some(Act::Select(i)) => self.selected = Some(i),
            Some(Act::Open(p)) => open_path(&p),
            Some(Act::Reveal(p)) => reveal(&p),
            Some(Act::Copy(t)) => ctx.copy_text(t),
            None => {}
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let muted = |t: String| RichText::new(t).size(12.5).color(MUTED);
            let left = match &self.results {
                Some(r) => {
                    let mut s = format!("{} nesne", fmt_num(r.total));
                    if r.total > r.refs.len() {
                        s.push_str(&format!(" (ilk {} gösteriliyor)", fmt_num(r.refs.len())));
                    }
                    s
                }
                None => "Aranıyor…".to_owned(),
            };
            ui.label(muted(left));
            if let Some(i) = self.selected {
                if let Some(r) = self.results.as_ref().and_then(|r| r.refs.get(i)) {
                    if let Some(h) = self.live.read().hit(*r) {
                        ui.label(muted("·".into()));
                        ui.label(RichText::new(h.path).size(12.5).color(TEXT));
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.live.is_scanning() {
                    ui.label(RichText::new(format!("Dizinleniyor… {}", fmt_num(self.live.scanned() as usize))).size(12.5).color(ACCENT));
                } else {
                    ui.label(muted(format!("{} öğe dizinde", fmt_num(self.live.read().entry_count()))));
                }
                if let Some(r) = &self.results {
                    ui.label(muted(format!("{:.1} ms ·", r.elapsed.as_secs_f64() * 1000.0)));
                }
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        self.move_selection(&ctx);
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F)) {
            self.focus_input = true;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.show_help {
                self.show_help = false;
            } else {
                self.query.clear();
                self.focus_input = true;
            }
        }
        if ctx.input(|i| i.key_pressed(Key::Enter)) && !ctx.memory(|m| m.has_focus(self.input_id)) {
            self.open_selected();
        }

        Panel::top("menu")
            .frame(Frame::new().fill(PANEL).inner_margin(Margin::symmetric(6, 2)))
            .show(ui, |ui| self.menu(ui));
        Panel::top("search")
            .frame(Frame::new().fill(theme::BG).inner_margin(Margin::symmetric(8, 8)))
            .show(ui, |ui| self.search_bar(ui, &ctx));
        Panel::bottom("status")
            .frame(Frame::new().fill(PANEL).inner_margin(Margin::symmetric(10, 4)))
            .show(ui, |ui| self.status_bar(ui));
        CentralPanel::default()
            .frame(Frame::new().fill(theme::BG))
            .show(ui, |ui| self.table(ui, &ctx));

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
    if live.read().shards.is_empty() {
        let l = live.clone();
        std::thread::spawn(move || {
            let _ = l.index(None, None);
            l.watch();
        });
    } else {
        live.watch();
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Fyndr")
            .with_inner_size([1100.0, 700.0])
            .with_min_inner_size([640.0, 360.0]),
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
