//! インストールとアンインストールの画面。

use egui::{Align, Layout, RichText, Ui, vec2};

use crate::platform::look::{colors, danger_button, primary_button, strong};
use crate::upkeep::application::uninstall::Choice;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupStage {
    ConfirmInstall,
    ConfirmUninstall,
    Working(String),
    /// 送れていないものが残っているときの確認
    AskRemaining(String),
    Finished(String),
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupAction {
    Install,
    Uninstall,
    Decide(Choice),
    Close,
}

pub fn setup_view(ui: &mut Ui, stage: &SetupStage) -> Option<SetupAction> {
    let mut action = None;
    let (title, text) = match stage {
        SetupStage::ConfirmInstall => (
            "Kenbun をインストールします",
            "画面と音を記録し、今日やったことと、やるべき作業をまとめるアプリです。インストールが終わると、すぐに記録を始めます。記録は、タスクトレイのアイコンからいつでも一時停止できます。\n\nサインインすると自動で起動します。管理者の権限は要りません。",
        ),
        SetupStage::ConfirmUninstall => (
            "Kenbun をアンインストールします",
            "記録を停止し、まだ送れていないものを最長 2 分まで送ってから、送信済みの録画・録音と PC の鍵を削除します。送れないものが残ったときは、残すか削除するかを選べます。",
        ),
        SetupStage::Working(text) => ("しばらくお待ちください", text.as_str()),
        SetupStage::AskRemaining(text) => ("残っているものを、残しますか？", text.as_str()),
        SetupStage::Finished(text) => ("終わりました", text.as_str()),
        SetupStage::Failed(text) => ("できませんでした", text.as_str()),
    };
    ui.label(strong(title, 18.0));
    ui.add_space(6.0);
    ui.label(RichText::new(text).color(colors(ui).weak));
    if matches!(stage, SetupStage::Working(_)) {
        ui.add_space(16.0);
        ui.add(egui::Spinner::new().size(28.0).color(colors(ui).accent));
    }
    ui.with_layout(Layout::bottom_up(Align::RIGHT), |ui| {
        let row = vec2(ui.available_width(), 32.0);
        ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
            let mut offer = |pressed: bool, next: SetupAction| {
                if pressed {
                    action = Some(next);
                }
            };
            match stage {
                SetupStage::ConfirmInstall => {
                    offer(primary_button(ui, true, "インストールする").clicked(), SetupAction::Install);
                    offer(ui.button("やめる").clicked(), SetupAction::Close);
                }
                SetupStage::ConfirmUninstall => {
                    offer(danger_button(ui, "アンインストールする").clicked(), SetupAction::Uninstall);
                    offer(ui.button("やめる").clicked(), SetupAction::Close);
                }
                SetupStage::AskRemaining(_) => {
                    offer(primary_button(ui, true, "残す").clicked(), SetupAction::Decide(Choice::Keep));
                    offer(danger_button(ui, "削除する").clicked(), SetupAction::Decide(Choice::Delete));
                    let cancel = ui.button("アンインストールをやめる").clicked();
                    offer(cancel, SetupAction::Decide(Choice::Cancel));
                }
                SetupStage::Finished(_) | SetupStage::Failed(_) => {
                    offer(primary_button(ui, true, "閉じる").clicked(), SetupAction::Close);
                }
                SetupStage::Working(_) => {}
            }
        });
    });
    action
}
