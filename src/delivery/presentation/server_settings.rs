use std::sync::mpsc::Receiver;

use egui::{RichText, Ui};

use super::notices::kind_name;
use crate::delivery::application::connection_service::{Candidate, Registration, SwitchProgress};
use crate::delivery::application::shipping_service::{LinkState, ShippingStatus};
use crate::delivery::domain::server_connection::{ConnectionState, ServerConnection};
use crate::platform::look::{
    Tone, banner, card, colors, danger_button, primary_button, strong, text_field, weak,
};
use crate::platform::japan_time::{clock_on, date_text, japan_date};

/// 設定の画面で選ばれた、サーバーと送信の操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerAction {
    Register { host: String, key: String },
    BeginSwitch(Candidate),
    CancelSwitch,
    DismissSwitchResult,
    Resend(String),
    Discard(String),
}

/// サーバーの登録の画面。鍵は、保存した後は表示しない（INV-0312-KEY-SECRET）。
#[derive(Default)]
pub struct ServerSettings {
    host: String,
    key: String,
    editing: bool,
    waiting: Option<Receiver<Registration>>,
    result: Option<Registration>,
    /// 削除してよいかを確認している記録
    discarding: Option<String>,
}

impl ServerSettings {
    pub fn wait_for(&mut self, answer: Receiver<Registration>) {
        self.waiting = Some(answer);
        self.result = None;
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        connection: &ServerConnection,
        status: &ShippingStatus,
        switch: Option<&SwitchProgress>,
    ) -> Option<ServerAction> {
        self.receive_answer();
        let mut action = None;
        card(ui, |ui| {
            ui.label(strong("サーバー", 16.0));
            if let Some(progress) = switch {
                action = show_switch(ui, progress);
                return;
            }
            let registered = connection.state() == ConnectionState::Registered;
            if registered && !self.editing {
                ui.label(format!("「{}」として登録済みです", connection.device_name()));
                weak(ui, format!("接続先：{}　{}", connection.host(), link_text(status.link)));
                if ui.button("鍵を登録し直す").clicked() {
                    self.editing = true;
                    self.host = connection.host().to_string();
                }
            } else {
                action = self.show_form(ui, connection);
            }
        });
        if !status.rejected.is_empty() {
            card(ui, |ui| action = self.show_rejected(ui, status).or(action.take()));
        }
        action
    }

    fn receive_answer(&mut self) {
        let Some(answer) = self.waiting.as_ref().and_then(|w| w.try_recv().ok()) else { return };
        self.waiting = None;
        if matches!(answer, Registration::Registered { .. }) {
            *self = Self::default();
        }
        self.result = Some(answer);
    }

    fn show_form(&mut self, ui: &mut Ui, connection: &ServerConnection) -> Option<ServerAction> {
        let mut action = None;
        if connection.state() == ConnectionState::KeyRejected {
            banner(ui, Tone::Danger, "登録した鍵が無効になりました。新しい鍵を登録してください。", None);
        }
        if let Some(Registration::NeedsConsent { candidate, unsent }) = &self.result {
            ui.label(format!(
                "この鍵は、別の PC「{}」のものです。切り替えると、これからの記録は「{}」の記録になります。",
                candidate.device_name, candidate.device_name
            ));
            weak(ui, format!(
                "送れていない {unsent} 件を先に送ります。最後の分を送る間（最長 2 分）、記録を停止します。今の PC の一覧は、このアプリでは見られなくなります。"
            ));
            let candidate = candidate.clone();
            ui.horizontal(|ui| {
                if primary_button(ui, true, "切り替える").clicked() {
                    action = Some(ServerAction::BeginSwitch(candidate));
                }
                if ui.button("やめる").clicked() {
                    self.result = None;
                }
            });
            if action.is_some() {
                *self = Self::default();
            }
            return action;
        }
        ui.label("サーバーの管理画面で、この PC の鍵を発行してから入力してください。");
        let waiting = self.waiting.is_some();
        ui.add_enabled_ui(!waiting, |ui| {
            weak(ui, "ホスト名");
            text_field(ui, &mut self.host, "例：kenbun.example.com", 420.0);
            weak(ui, "PC の鍵");
            let key = egui::TextEdit::singleline(&mut self.key)
                .password(true)
                .hint_text("発行した鍵を貼り付ける")
                .desired_width(420.0)
                .margin(egui::Margin::symmetric(10, 7));
            let name = "発行した鍵を貼り付ける";
            ui.add(key).widget_info(|| egui::WidgetInfo::labeled(egui::Role::PasswordInput, true, name));
        });
        if let Some(Registration::Refused(reason)) = &self.result {
            let color = colors(ui).danger;
            ui.label(RichText::new(reason).color(color));
        }
        ui.horizontal(|ui| {
            let filled = !self.host.trim().is_empty() && !self.key.trim().is_empty();
            let label = if waiting { "確認しています…" } else { "登録する" };
            if primary_button(ui, filled && !waiting, label).clicked() {
                action = Some(ServerAction::Register { host: self.host.clone(), key: self.key.clone() });
            }
            if self.editing && ui.button("やめる").clicked() {
                *self = Self::default();
            }
        });
        action
    }

    fn show_rejected(&mut self, ui: &mut Ui, status: &ShippingStatus) -> Option<ServerAction> {
        let mut action = None;
        ui.label(strong(format!("送信できない記録 {} 件", status.rejected.len()), 16.0));
        weak(ui, "サーバーが受け付けませんでした。もう一度送るか、削除するかを選んでください。それまで残ります。");
        for rejected in &status.rejected {
            let s = &rejected.shipment;
            let date = japan_date(s.started_at());
            ui.separator();
            ui.push_id(s.segment_id(), |ui| {
                ui.label(format!(
                    "{} {} 〜 {}　{}",
                    date_text(date),
                    clock_on(date, s.started_at()),
                    clock_on(date, s.ended_at()),
                    kind_name(s.kind())
                ));
                weak(ui, &rejected.reason);
                let id = s.segment_id().to_string();
                ui.horizontal(|ui| {
                    if self.discarding.as_deref() == Some(s.segment_id()) {
                        ui.label("削除すると元に戻せません。");
                        if danger_button(ui, "削除する").clicked() {
                            action = Some(ServerAction::Discard(id));
                            self.discarding = None;
                        }
                        if ui.button("やめる").clicked() {
                            self.discarding = None;
                        }
                    } else {
                        if ui.button("もう一度送る").clicked() {
                            action = Some(ServerAction::Resend(id.clone()));
                        }
                        if ui.button("削除…").clicked() {
                            self.discarding = Some(id);
                        }
                    }
                });
            });
        }
        action
    }
}

fn show_switch(ui: &mut Ui, progress: &SwitchProgress) -> Option<ServerAction> {
    let (text, button, action) = match progress {
        SwitchProgress::SendingFirst { unsent } => (
            format!("切り替える前に、残りの {unsent} 件を送っています。"),
            "切り替えをやめる",
            ServerAction::CancelSwitch,
        ),
        SwitchProgress::SendingLast { unsent: 0 } => (
            "記録と資料の収集を停止しています（最長 2 分）。".into(),
            "切り替えをやめる",
            ServerAction::CancelSwitch,
        ),
        SwitchProgress::SendingLast { unsent } => (
            format!("記録を停止して、最後の {unsent} 件を送っています（最長 2 分）。"),
            "切り替えをやめる",
            ServerAction::CancelSwitch,
        ),
        SwitchProgress::Done { device_name } => {
            (format!("「{device_name}」に切り替えました。"), "閉じる", ServerAction::DismissSwitchResult)
        }
        SwitchProgress::NotSwitched(reason) => (reason.clone(), "閉じる", ServerAction::DismissSwitchResult),
    };
    ui.label(text);
    ui.button(button).clicked().then_some(action)
}

pub fn link_text(link: LinkState) -> &'static str {
    match link {
        LinkState::Unregistered => "まだ登録していません",
        LinkState::Online => "接続できています",
        LinkState::Offline => "接続できません。自動でやり直しています",
        LinkState::KeyRejected => "鍵が無効です",
        LinkState::BadCertificate => "サーバーの証明書を検証できません",
    }
}
