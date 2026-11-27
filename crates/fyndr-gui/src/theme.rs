//! Compact dark theme and painted icons.

use eframe::egui::{self, Color32, Painter, Pos2, Rect, Stroke, Vec2};

pub const BG: Color32 = Color32::from_rgb(0x1e, 0x1e, 0x1f);
pub const PANEL: Color32 = Color32::from_rgb(0x25, 0x25, 0x27);
pub const STRIPE: Color32 = Color32::from_rgb(0x22, 0x22, 0x24);
pub const BORDER: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x3e);
pub const TEXT: Color32 = Color32::from_rgb(0xdc, 0xdc, 0xdc);
pub const MUTED: Color32 = Color32::from_rgb(0x8f, 0x8f, 0x96);
pub const SELECT: Color32 = Color32::from_rgb(0x26, 0x4f, 0x78);
pub const HOVER: Color32 = Color32::from_rgb(0x2d, 0x2d, 0x30);
pub const ACCENT: Color32 = Color32::from_rgb(0x4c, 0x9a, 0xff);
pub const FOLDER: Color32 = Color32::from_rgb(0xe3, 0xb3, 0x41);
pub const FILE: Color32 = Color32::from_rgb(0x9a, 0xa4, 0xb2);
pub const ERROR: Color32 = Color32::from_rgb(0xf0, 0x7a, 0x70);

pub fn install(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(0x15, 0x15, 0x16);
    v.faint_bg_color = STRIPE;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.widgets.noninteractive.fg_stroke.color = TEXT;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.fg_stroke.color = TEXT;
    v.selection.bg_fill = SELECT;
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    ctx.set_visuals(v);
}

pub fn folder_icon(p: &Painter, c: Pos2, color: Color32) {
    let r = Rect::from_center_size(c, Vec2::new(14.0, 11.0));
    p.rect_filled(Rect::from_min_size(r.min, Vec2::new(6.0, 4.0)), 1.0, color);
    p.rect_filled(Rect::from_min_max(Pos2::new(r.left(), r.top() + 2.0), r.max), 1.5, color);
}

pub fn file_icon(p: &Painter, c: Pos2, color: Color32) {
    let r = Rect::from_center_size(c, Vec2::new(10.0, 13.0));
    p.rect_filled(r, 1.5, color.gamma_multiply(0.85));
    let line = Stroke::new(1.0, BG);
    for dy in [-2.0, 1.0, 4.0] {
        p.line_segment(
            [Pos2::new(r.left() + 2.5, c.y + dy), Pos2::new(r.right() - 2.5, c.y + dy)],
            line,
        );
    }
}

pub fn search_icon(p: &Painter, c: Pos2, color: Color32) {
    let s = Stroke::new(1.6, color);
    p.circle_stroke(Pos2::new(c.x - 1.5, c.y - 1.5), 5.0, s);
    p.line_segment([Pos2::new(c.x + 2.2, c.y + 2.2), Pos2::new(c.x + 6.5, c.y + 6.5)], s);
}

pub const BAR_TRACK: Color32 = Color32::from_rgb(0xdd, 0xdd, 0xdf);
pub const BAR_OK: Color32 = Color32::from_rgb(0x2a, 0x7f, 0xd8);
pub const BAR_FULL: Color32 = Color32::from_rgb(0xc9, 0x31, 0x24);

/// Hard-disk glyph in the given square: grey slab with a green activity LED.
pub fn drive_icon(p: &Painter, rect: Rect) {
    let w = rect.width();
    let slab = Rect::from_min_size(
        Pos2::new(rect.left() + w * 0.05, rect.center().y - w * 0.04),
        Vec2::new(w * 0.9, w * 0.34),
    );
    let top = Rect::from_min_size(
        Pos2::new(slab.left() + w * 0.08, slab.top() - w * 0.14),
        Vec2::new(slab.width() - w * 0.16, w * 0.2),
    );
    p.rect_filled(top, 3.0, Color32::from_rgb(0xb9, 0xbd, 0xc4));
    p.rect_filled(slab, 3.0, Color32::from_rgb(0x7d, 0x82, 0x8b));
    p.rect_filled(
        Rect::from_min_size(Pos2::new(slab.left(), slab.top()), Vec2::new(slab.width(), 2.0)),
        1.0,
        Color32::from_rgb(0xd9, 0xdc, 0xe1),
    );
    p.circle_filled(Pos2::new(slab.left() + w * 0.12, slab.center().y + 1.0), w * 0.035, Color32::from_rgb(0x3d, 0xd6, 0x68));
}

/// Small monitor glyph for "Bu bilgisayar".
pub fn pc_icon(p: &Painter, c: Pos2, color: Color32) {
    p.rect_filled(Rect::from_center_size(Pos2::new(c.x, c.y - 1.0), Vec2::new(15.0, 10.0)), 1.5, color);
    p.rect_filled(Rect::from_center_size(Pos2::new(c.x, c.y + 6.0), Vec2::new(7.0, 2.0)), 1.0, color);
}

/// Expand/collapse chevron (right when closed, down when open).
pub fn chevron(p: &Painter, c: Pos2, open: bool, color: Color32) {
    let s = Stroke::new(1.4, color);
    if open {
        p.line_segment([Pos2::new(c.x - 3.5, c.y - 1.5), Pos2::new(c.x, c.y + 2.0)], s);
        p.line_segment([Pos2::new(c.x, c.y + 2.0), Pos2::new(c.x + 3.5, c.y - 1.5)], s);
    } else {
        p.line_segment([Pos2::new(c.x - 1.5, c.y - 3.5), Pos2::new(c.x + 2.0, c.y)], s);
        p.line_segment([Pos2::new(c.x + 2.0, c.y), Pos2::new(c.x - 1.5, c.y + 3.5)], s);
    }
}
