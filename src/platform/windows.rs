//! Windows の機能を使うときの、共通の準備。

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::Duration;

use chrono::Utc;
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::PWSTR;

/// 呼び出したスレッドで COM を使えるようにする。
///
/// 画面を作る前の画面のスレッドでは呼ばない。画面のライブラリは、この形で準備済みのスレッドでは
/// 異常終了する。
pub fn init_com() {
    // 作ったスレッドが終わった後も、録音などのオブジェクトを使い続けられるようにする
    static KEPT: OnceLock<()> = OnceLock::new();
    KEPT.get_or_init(|| {
        let _ = std::thread::spawn(|| unsafe { CoIncrementMTAUsage() }.is_ok()).join();
    });
    thread_local!(static READY: Cell<bool> = const { Cell::new(false) });
    READY.with(|ready| {
        if !ready.replace(true) {
            // 画面のスレッドのように、別の形で準備済みなら失敗するが、そのまま使える
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        }
    });
}

/// Media Foundation を使えるようにする。
pub fn init_media() -> Result<(), String> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    init_com();
    STARTED.get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(|e| e.to_string())).clone()
}

/// COM が確保した文字列を受け取って、解放する。
pub fn take_text(text: PWSTR) -> String {
    let value = unsafe { text.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(text.0.cast())) };
    value
}

/// 高精度のカウンターの値（ミリ秒）。スリープの間も進む。録音の時刻と同じ基準
pub fn counter_ms() -> i64 {
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut value = 0;
        let _ = unsafe { QueryPerformanceFrequency(&mut value) };
        value.max(1)
    });
    let mut counter = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut counter) };
    (i128::from(counter) * 1_000 / i128::from(frequency)) as i64
}

pub struct WindowsTime;

impl WindowsTime {
    pub fn wall_ms() -> i64 {
        Utc::now().timestamp_millis()
    }

    pub fn sleep(ms: i64) {
        std::thread::sleep(Duration::from_millis(ms.unsigned_abs()));
    }
}
