use std::thread;

use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, ILFree, SHOpenFolderAndSelectItems,
    SHParseDisplayName, SIGDN_FILESYSPATH,
};
use windows::core::{HSTRING, Result as WinResult, w};

use crate::app::parts::Desktop;
use crate::platform::log;
use crate::platform::windows::take_text;
use crate::retrospect::domain::ports::{AudioPlayer, PictureDecoder};
use crate::retrospect::infrastructure::windows_playback::{WindowsAudioPlayer, WindowsPictureDecoder};

pub struct WindowsDesktop;

impl Desktop for WindowsDesktop {
    fn pick_folder(&self) -> Option<String> {
        // 選ばずに閉じたときも、エラーとして返る
        in_apartment(|| unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            dialog.SetTitle(w!("資料を集めるフォルダーを選んでください"))?;
            dialog.Show(None)?;
            dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH).map(take_text)
        })
        .ok()
    }

    fn reveal(&self, path: &str) {
        let path = HSTRING::from(path);
        thread::spawn(move || {
            let opened = in_apartment(|| unsafe {
                let mut item = std::ptr::null_mut();
                SHParseDisplayName(&path, None, &mut item, 0, None)?;
                let opened = SHOpenFolderAndSelectItems(item, None, 0);
                ILFree(Some(item));
                opened
            });
            if let Err(e) = opened {
                log::write(&format!("フォルダーを開けませんでした。{e}"));
            }
        });
    }

    fn audio_player(&self) -> Box<dyn AudioPlayer> {
        Box::new(WindowsAudioPlayer::default())
    }

    fn picture_decoder(&self) -> Box<dyn PictureDecoder> {
        Box::new(WindowsPictureDecoder::default())
    }
}

/// エクスプローラーの機能を使うための準備をして、呼び出す。専用のスレッドで使う。
fn in_apartment<T>(work: impl FnOnce() -> WinResult<T>) -> WinResult<T> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
    let result = work();
    unsafe { CoUninitialize() };
    result
}
