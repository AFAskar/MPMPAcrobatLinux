//! Window actions for KDE sessions where KWin hides the decoration.
use super::Palette;
use eframe::egui::{self, vec2, Align, Color32, Layout, Sense, Stroke, ViewportCommand};

fn kde_session() -> bool {
    cfg!(target_os = "linux")
        && std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|s| s.split(':').any(|part| part.eq_ignore_ascii_case("kde")))
}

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

pub fn show(ctx: &egui::Context, p: &Palette, title: &str, dirty: bool) {
    bar(ctx, p, title, dirty, kde_session());
}

fn bar(ctx: &egui::Context, p: &Palette, title: &str, dirty: bool, controls: bool) {
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    let toggle = ViewportCommand::Maximized(!maximized);
    egui::TopBottomPanel::top("document-header")
        .frame(
            egui::Frame::new()
                .fill(p.panel_bg)
                .inner_margin(egui::Margin::symmetric(10, 4)),
        )
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            ui.horizontal(|ui| {
                mark(ui, 24., p.accent);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if controls {
                        for (label, hint, command) in [
                            ("×", "Close", ViewportCommand::Close),
                            (
                                if maximized { "❐" } else { "□" },
                                if maximized { "Restore" } else { "Maximize" },
                                toggle.clone(),
                            ),
                            ("−", "Minimize", ViewportCommand::Minimized(true)),
                        ] {
                            if ui
                                .add_sized(
                                    [34., 28.],
                                    egui::Button::new(egui::RichText::new(label).size(18.))
                                        .frame_when_inactive(false),
                                )
                                .on_hover_text(hint)
                                .clicked()
                            {
                                ctx.send_viewport_cmd(command);
                            }
                        }
                        ui.add_space(8.);
                    }
                    if dirty {
                        super::theme::status_pill(ui, "Unsaved", p.warn, p.warn_bg);
                    }
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), 30.),
                        Sense::click_and_drag(),
                    );
                    let text = ui.painter().layout_no_wrap(
                        title.into(),
                        egui::FontId::proportional(14.),
                        p.text_primary,
                    );
                    let pos = rect.left_center() + vec2(6., -text.size().y / 2.);
                    ui.painter()
                        .with_clip_rect(rect)
                        .galley(pos, text, p.text_primary);
                    if response.double_clicked() {
                        ctx.send_viewport_cmd(toggle);
                    } else if response.drag_started_by(egui::PointerButton::Primary) {
                        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }
                    response.on_hover_text(title);
                });
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{theme, ThemeMode};

    #[test]
    fn long_titles_leave_kde_controls_clickable_at_dialog_minimum_width() {
        for (offset, command) in [
            (27., ViewportCommand::Close),
            (67., ViewportCommand::Maximized(true)),
            (107., ViewportCommand::Minimized(true)),
        ] {
            let ctx = egui::Context::default();
            let p = theme::apply(&ctx, ThemeMode::Dark);
            let pos = egui::pos2(420. - offset, 19.);
            let frame = |events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(420., 220.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| bar(ctx, &p, &"Very long campaign name ".repeat(8), true, true),
                )
            };
            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let _ = frame(vec![]);
            let _ = frame(vec![egui::Event::PointerMoved(pos), click(true)]);
            let output = frame(vec![click(false)]);
            assert!(
                output.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .contains(&command),
                "{command:?}"
            );
        }
    }
}
