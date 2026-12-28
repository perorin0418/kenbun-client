use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use super::runtime::App;
use crate::platform::log;

/// 裏で動くスレッドから、画面への連絡。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    /// インストーラーを起動したので、終了する
    UpdateStarted,
}

/// 記録・送信・資料の収集・更新を、それぞれのスレッドで動かし続ける。
pub fn start(app: &Arc<App>, events: Sender<AppEvent>) {
    repeat(app, "recording", 100, |app| app.run_recording());
    repeat(app, "delivery", 200, |app| app.run_delivery());
    repeat(app, "gathering", 1_000, |app| app.run_collection());
    repeat(app, "upkeep", 1_000, move |app| {
        if app.run_upkeep() {
            let _ = events.send(AppEvent::UpdateStarted);
            app.close();
        }
    });
}

fn repeat(app: &Arc<App>, name: &str, interval_ms: u64, work: impl Fn(&Arc<App>) + Send + 'static) {
    let app = app.clone();
    let spawned = thread::Builder::new().name(name.into()).spawn(move || {
        while !app.is_closing() {
            // 1 回の失敗で、記録や送信が止まったままにならないようにする
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&app)));
            if result.is_err() {
                log::write("処理が異常終了したので、続きからやり直します");
            }
            thread::sleep(Duration::from_millis(interval_ms));
        }
    });
    if let Err(e) = spawned {
        log::write(&format!("スレッドを始められませんでした。{e}"));
    }
}
