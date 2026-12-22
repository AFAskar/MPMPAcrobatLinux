//! Application mark (d20 emblem) used on the launcher screen.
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
