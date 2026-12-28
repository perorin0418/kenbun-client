use egui::{Align, Frame, Layout, Margin, RichText, vec2};

use crate::platform::look::{colors, danger_button, primary_button, strong};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitAnswer {
    KeepRecording,
    Quit,
}

/// 終了すると記録されないことを示し、同意を求める。答えるまでは `None` を返す。
pub fn quit_dialog(ctx: &egui::Context, warning: Option<&str>) -> Option<QuitAnswer> {
    let mut answer = None;
    let frame = Frame::popup(&ctx.global_style()).inner_margin(Margin::same(20)).corner_radius(12);
    let modal = egui::Modal::new(egui::Id::unique("quit")).frame(frame).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.label(strong("Kenbun を終了しますか？", 16.0));
        ui.label(RichText::new("終了すると、次に起動するまで画面と音は記録されません。").color(colors(ui).weak));
        if let Some(warning) = warning {
            ui.label(RichText::new(warning).color(colors(ui).warn));
        }
        ui.add_space(12.0);
        ui.allocate_ui_with_layout(vec2(380.0, 32.0), Layout::right_to_left(Align::Center), |ui| {
            if primary_button(ui, true, "記録を続ける").clicked() {
                answer = Some(QuitAnswer::KeepRecording);
            }
            if danger_button(ui, "終了する").clicked() {
                answer = Some(QuitAnswer::Quit);
            }
        });
    });
    if answer.is_none() && modal.should_close() { Some(QuitAnswer::KeepRecording) } else { answer }
}
