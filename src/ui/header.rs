//! Application mark (d20 emblem) and compact KDE-friendly window controls.
use super::theme::{self, Palette};
use eframe::egui::{self, vec2, Color32, Sense, Stroke};

pub fn mark(ui: &mut egui::Ui, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let vertex = |i: usize, radius: f32| {
        rect.center()
            + egui::Vec2::angled((i as f32 - 1.5) * std::f32::consts::PI / 3.) * size * radius
    };
    let stroke = Stroke::new((size / 24.).max(1.2), color);
    for i in 0..6 {
        let outer = vertex(i, 0.47);
        ui.painter()
            .line_segment([outer, vertex(i + 1, 0.47)], stroke);
        let inner = vertex(i & !1, 0.27);
        ui.painter().line_segment([outer, inner], stroke);
        if i % 2 == 1 {
            let next = vertex(i + 1, 0.27);
            ui.painter().line_segment([inner, next], stroke);
            ui.painter().line_segment([outer, next], stroke);
        }
    }
}

/// Renders compact Minimize / Maximize / Close buttons (right-to-left order)
/// so essential window actions stay accessible when KWin hides window borders.
pub fn window_controls_rtl(ui: &mut egui::Ui, p: &Palette, allow_close: bool, allow_min_max: bool) {
    if allow_close {
        let close = ui
            .add(egui::Button::new(egui::RichText::new("×").size(14.0)))
            .on_hover_text("Close window");
        theme::paint_focus_ring(ui, &close, p);
        if close.clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
    if allow_min_max {
        let is_max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        let max_btn = ui
            .add(egui::Button::new(
                egui::RichText::new(if is_max { "❐" } else { "□" }).size(12.0),
            ))
            .on_hover_text(if is_max {
                "Restore window"
            } else {
                "Maximize window"
            });
        theme::paint_focus_ring(ui, &max_btn, p);
        if max_btn.clicked() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
        }
        let min_btn = ui
            .add(egui::Button::new(egui::RichText::new("─").size(12.0)))
            .on_hover_text("Minimize window");
        theme::paint_focus_ring(ui, &min_btn, p);
        if min_btn.clicked() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    }
}

/// Makes an empty strip of a top bar act as a native window drag handle
/// (drag to move, double-click to toggle maximize) for borderless Wayland windows.
pub fn drag_spacer(ui: &mut egui::Ui, allow_maximize: bool) {
    let avail = ui.available_size_before_wrap();
    if avail.x < 16.0 {
        return;
    }
    let (_, resp) =
        ui.allocate_exact_size(vec2(avail.x, avail.y.max(20.0)), Sense::CLICK | Sense::DRAG);
    if resp.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    } else if allow_maximize && resp.double_clicked() {
        let is_max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
    }
}
