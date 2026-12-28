//! 同時に動くアプリを 1 つにする。保存データを開けるのも、1 つのプロセスだけ。

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, LPARAM, WPARAM};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW, WM_APP,
};
use windows::core::{PCWSTR, w};

/// 依頼を受け取る、見えないウィンドウのクラス名
pub const WINDOW_CLASS: PCWSTR = w!("KenbunSession");

/// 動いているアプリへの依頼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Open,
    Quit,
}

impl Request {
    pub fn message(self) -> u32 {
        WM_APP + if self == Self::Open { 1 } else { 2 }
    }
}

/// 動いている間だけ持つ印。名前の付いた印があることで、ほかに動いていると分かる。
/// 持ち主のスレッドが終わると手放される「所有」は使わない。
pub struct Instance(HANDLE);

// SAFETY: 印のハンドルは、どのスレッドからも閉じられる
unsafe impl Send for Instance {}

impl Instance {
    /// ほかに動いていれば、終わるまで `wait_ms` だけ待つ。
    pub fn claim(wait_ms: u64) -> Option<Self> {
        let limit = Instant::now() + Duration::from_millis(wait_ms);
        loop {
            let mutex = unsafe { CreateMutexW(None, false, w!("Local\\Kenbun")) }.ok()?;
            let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            let instance = Self(mutex);
            if !exists {
                return Some(instance);
            }
            drop(instance);
            if Instant::now() >= limit {
                return None;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// 動いているアプリに終了を頼み、終わるのを待つ。
    pub fn take_over(wait_ms: u64) -> Option<Self> {
        Self::claim(0).or_else(|| {
            ask_running(Request::Quit);
            Self::claim(wait_ms)
        })
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub fn ask_running(request: Request) {
    unsafe {
        let Ok(window) = FindWindowW(WINDOW_CLASS, PCWSTR::null()) else { return };
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        // 手前に出ることを、相手に許可する
        let _ = AllowSetForegroundWindow(process);
        let _ = PostMessageW(Some(window), request.message(), WPARAM(0), LPARAM(0));
    }
}
