use egui::Ui;

use crate::delivery::application::shipping_service::{DELAYED_AFTER_MINUTES, LinkState, ShippingStatus};
use crate::platform::look::{Tone, banner};

/// 送信の状態の帯。設定を開くボタンが押されたら真を返す。
/// 記録しているかどうかは、記録の帯だけが示す
pub fn shipping_banner(ui: &mut Ui, status: &ShippingStatus) -> bool {
    let waiting = status.waiting_recordings + status.waiting_documents;
    let mut open_settings = false;
    match status.link {
        LinkState::Unregistered => {
            let mut text = String::from(
                "Kenbun は、画面・PC の音・マイクの音を記録します（いつでも一時停止できます）。サーバーを登録すると、送信して解析します。",
            );
            if waiting > 0 {
                text.push_str(&format!("送信待ち {waiting} 件。"));
            }
            open_settings |= banner(ui, Tone::Accent, &text, Some("登録する"));
        }
        LinkState::KeyRejected => {
            let text = format!("鍵が無効になったため、送信を停止しています（送信待ち {waiting} 件）。");
            open_settings |= banner(ui, Tone::Danger, &text, Some("鍵を登録し直す"));
        }
        LinkState::BadCertificate => {
            banner(ui, Tone::Danger, "サーバーの証明書を検証できないため、送信していません。", None);
        }
        LinkState::Offline => {
            let text = format!("サーバーに接続できません（送信待ち {waiting} 件）。接続できたら、自動で送ります。");
            banner(ui, Tone::Warn, &text, None);
        }
        LinkState::Online if status.delayed > 0 => {
            let text = format!("送信が遅れています。{DELAYED_AFTER_MINUTES} 分を過ぎた記録が {} 件あります。", status.delayed);
            banner(ui, Tone::Warn, &text, None);
        }
        LinkState::Online => {}
    }
    if !status.rejected.is_empty() {
        let text = format!("送信できない記録が {} 件あります。", status.rejected.len());
        open_settings |= banner(ui, Tone::Danger, &text, Some("確認する"));
    }
    open_settings
}
