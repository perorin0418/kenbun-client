//! 画面のロック・スリープ・サインアウトの通知と、ほかのプロセスからの依頼を受け取る。

use std::sync::{Arc, OnceLock};
use std::thread;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNLOCK, WTSFreeMemory, WTSINFOEXW,
    WTSQuerySessionInformationW, WTSRegisterSessionNotification, WTSSessionInfoEx,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
    RegisterClassW, SetTimer, WINDOW_EX_STYLE, WM_ENDSESSION, WM_POWERBROADCAST, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW,
    WS_OVERLAPPED, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows::core::{PWSTR, w};

use super::instance::{Request, WINDOW_CLASS};
use crate::app::runtime::App;
use crate::platform::log;

/// ロックの通知の登録をやり直すタイマー
const RETRY_TIMER: usize = 1;
const RETRY_INTERVAL_MS: u32 = 5_000;

type OnRequest = Box<dyn Fn(Request) + Send + Sync>;

/// ウィンドウの関数から使う。1 つのプロセスに 1 つだけ
static TARGET: OnceLock<(Arc<App>, OnRequest)> = OnceLock::new();

/// 画面がロックされているか。調べられなければ None
pub fn lock_state() -> Option<bool> {
    let (mut data, mut length) = (PWSTR::null(), 0);
    let session = WTS_CURRENT_SESSION;
    unsafe {
        if WTSQuerySessionInformationW(None, session, WTSSessionInfoEx, &mut data, &mut length).is_err() {
            return None;
        }
        let is_whole = length as usize >= size_of::<WTSINFOEXW>();
        // SAFETY: 長さを確かめた。Level が 1 のときは、WTSINFOEX_LEVEL1_W が入っている
        let info = is_whole.then(|| data.0.cast::<WTSINFOEXW>().read_unaligned()).filter(|info| info.Level == 1);
        let locked = info.and_then(|info| match info.Data.WTSInfoExLevel1.SessionFlags as u32 {
            WTS_SESSIONSTATE_LOCK => Some(true),
            WTS_SESSIONSTATE_UNLOCK => Some(false),
            _ => None,
        });
        WTSFreeMemory(data.0.cast());
        locked
    }
}

/// 専用のスレッドで、通知を受け取り続ける。
pub fn watch(app: Arc<App>, on_request: OnRequest) {
    if TARGET.set((app, on_request)).is_err() {
        return;
    }
    let spawned = thread::Builder::new().name("session".into()).spawn(|| {
        if let Err(e) = receive() {
            log::write(&format!("画面のロックを検知できません。{e}"));
        }
    });
    if let Err(e) = spawned {
        log::write(&format!("スレッドを始められませんでした。{e}"));
    }
}

fn receive() -> windows::core::Result<()> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: module.into(),
            lpszClassName: WINDOW_CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        // サインアウトの通知は、メッセージ専用のウィンドウには届かないので、ふつうのウィンドウを隠しておく
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            WINDOW_CLASS,
            w!("Kenbun"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let mut is_registered = false;
        if !follow_locks(window, &mut is_registered) {
            // サインインの直後は失敗することがある。その間も、スリープやサインアウトの通知は受け取る
            SetTimer(Some(window), RETRY_TIMER, RETRY_INTERVAL_MS, None);
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if message.message == WM_TIMER && message.wParam.0 == RETRY_TIMER {
                if follow_locks(window, &mut is_registered) {
                    let _ = KillTimer(Some(window), RETRY_TIMER);
                }
                continue;
            }
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

/// 画面のロックの通知を登録し、登録するまでの間に変わっていたら反映する。登録できないか、今の状態が分からなければ偽を返す
fn follow_locks(window: HWND, is_registered: &mut bool) -> bool {
    if !*is_registered {
        match unsafe { WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) } {
            Ok(()) => *is_registered = true,
            Err(e) => log::write(&format!("画面のロックの通知を登録できませんでした。後でやり直します。{e}")),
        }
    }
    // 登録できていなくても、その時点の状態は反映する
    let state = lock_state();
    if let (Some((app, _)), Some(is_locked)) = (TARGET.get(), state) {
        app.screen_locked(is_locked);
    }
    *is_registered && state.is_some()
}

unsafe extern "system" fn on_message(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let handled = std::panic::catch_unwind(|| handle(message, wparam.0 as u32)).unwrap_or(false);
    if handled { LRESULT(1) } else { unsafe { DefWindowProcW(window, message, wparam, lparam) } }
}

fn handle(message: u32, detail: u32) -> bool {
    let Some((app, on_request)) = TARGET.get() else { return false };
    match (message, detail) {
        (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => app.screen_locked(true),
        (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => app.screen_locked(false),
        (WM_POWERBROADCAST, PBT_APMSUSPEND) => app.with_recording(|r| r.suspending()),
        (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC) => app.with_recording(|r| r.resumed_from_sleep()),
        // 0 は、サインアウトが取りやめになったことを表す
        (WM_ENDSESSION, 1..) => app.close(),
        _ if message == Request::Open.message() => on_request(Request::Open),
        _ if message == Request::Quit.message() => on_request(Request::Quit),
        _ => return false,
    }
    true
}
