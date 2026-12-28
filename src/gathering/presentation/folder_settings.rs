use egui::{Align, Layout, Ui};

use crate::gathering::application::collection_service::folder_problem_text;
use crate::gathering::domain::collection_settings::CollectionSettings;
use crate::gathering::domain::watched_folder::{AccessProblem, WatchedFolder};
use crate::platform::look::{Icon, Tone, banner, card, chip, colors, icon_button, strong, text_field, weak};

/// 設定の画面で選ばれた、集めるフォルダーと種類の操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderAction {
    /// フォルダーを選ぶ画面を開いて追加する
    Add,
    Remove(String),
    ConfirmGone(String),
    Relocate(String),
    AddExtension(String),
    RemoveExtension(String),
}

#[derive(Default)]
pub struct FolderSettings {
    new_extension: String,
}

impl FolderSettings {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        settings: &CollectionSettings,
        folders: &[WatchedFolder],
        waiting_for_space: usize,
    ) -> Option<FolderAction> {
        let mut action = None;
        card(ui, |ui| {
            ui.label(strong("集める資料", 16.0));
            weak(ui, "フォルダーの中（サブフォルダーも含む）の資料を集めて、作業の解析と検索に使います。");
            if waiting_for_space > 0 {
                let text = format!("空き容量を待っている資料が {waiting_for_space} 件あります");
                banner(ui, Tone::Warn, &text, None);
            }
            for folder in folders {
                ui.separator();
                action = show_folder(ui, folder).or(action.take());
            }
            ui.separator();
            if ui.button("フォルダーを追加…").clicked() {
                action = Some(FolderAction::Add);
            }
        });
        card(ui, |ui| {
            ui.label(strong("集める種類", 16.0));
            ui.horizontal_wrapped(|ui| {
                for extension in settings.extensions() {
                    let frame = egui::Frame::new().fill(colors(ui).hover).corner_radius(8);
                    frame.inner_margin(egui::Margin { left: 10, ..Default::default() }).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.label(format!(".{extension}"));
                        if icon_button(ui, Icon::Close, &format!(".{extension} を集めない")).clicked() {
                            action = Some(FolderAction::RemoveExtension(extension.to_string()));
                        }
                    });
                }
            });
            ui.horizontal(|ui| {
                text_field(ui, &mut self.new_extension, "拡張子（例：pdf）", 160.0);
                let filled = !self.new_extension.trim().is_empty();
                if ui.add_enabled(filled, egui::Button::new("種類を追加")).clicked() {
                    action = Some(FolderAction::AddExtension(std::mem::take(&mut self.new_extension)));
                }
            });
        });
        action
    }
}

fn show_folder(ui: &mut Ui, folder: &WatchedFolder) -> Option<FolderAction> {
    let mut action = None;
    let path = folder.path().to_string();
    let not_found = folder.problem() == Some(AccessProblem::NotFound);
    ui.push_id(folder.path(), |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !not_found && ui.button("設定から除く").clicked() {
                    action = Some(FolderAction::Remove(path.clone()));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(folder.path()).truncate());
                });
            });
        });
        if let Some(text) = folder_problem_text(folder) {
            chip(ui, text, Tone::Warn);
        }
        if not_found {
            ui.horizontal(|ui| {
                if ui.button("場所を選び直す…").clicked() {
                    action = Some(FolderAction::Relocate(path.clone()));
                }
                if ui.button("削除・移動した").clicked() {
                    action = Some(FolderAction::ConfirmGone(path.clone()));
                }
                if ui.button("設定から除く").clicked() {
                    action = Some(FolderAction::Remove(path.clone()));
                }
            });
            weak(ui, "場所を選び直す：移動した先のフォルダーから集めます。前の場所の資料は「元の場所に無い」と表示します。");
            weak(ui, "削除・移動した：前の場所の資料を「元の場所に無い」と表示し、設定から除きます。");
            weak(ui, "設定から除く：集めるのをやめるだけで、前に集めた資料の表示は変わりません。");
        }
    });
    action
}
