use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::core::HSTRING;

use crate::app::parts::Toaster;
use crate::platform::log;
use crate::platform::windows::init_com;
use crate::upkeep::domain::installation::Installation;

/// Windows の通知。送り主の名前は、インストールのときに登録する。
pub struct WindowsToaster;

impl Toaster for WindowsToaster {
    fn show(&self, title: &str, body: &str) {
        init_com();
        let show = || {
            let document = XmlDocument::new()?;
            document.LoadXml(&HSTRING::from(format!(
                "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
                escape(title),
                escape(body)
            )))?;
            let toast = ToastNotification::CreateToastNotification(&document)?;
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(Installation::NAME))?.Show(&toast)
        };
        if let Err(e) = show() {
            log::write(&format!("通知を表示できませんでした。{e}"));
        }
    }
}

fn escape(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    // XML に書けない制御文字は除く
    text.chars().filter(|c| !c.is_control() || *c == '\n').collect()
}
