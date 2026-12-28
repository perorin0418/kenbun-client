use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegDeleteTreeW, RegSetKeyValueW,
};
use windows::core::HSTRING;

use super::registration::UserRegistry;

/// 利用者ごとのレジストリ（HKEY_CURRENT_USER）。
pub struct CurrentUser;

impl UserRegistry for CurrentUser {
    fn set(&self, key: &str, name: &str, value: &str) -> Result<(), String> {
        let text: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let size = size_of_val(text.as_slice()) as u32;
        let (key, name) = (HSTRING::from(key), HSTRING::from(name));
        let data = Some(text.as_ptr().cast());
        checked(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, REG_SZ.0, data, size) })
    }

    fn delete_value(&self, key: &str, name: &str) -> Result<(), String> {
        deleted(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)) })
    }

    fn delete_key(&self, key: &str) -> Result<(), String> {
        deleted(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) })
    }
}

fn checked(result: WIN32_ERROR) -> Result<(), String> {
    if result == ERROR_SUCCESS { Ok(()) } else { Err(windows::core::Error::from(result).to_string()) }
}

/// もう無いものは、削除できたとみなす
fn deleted(result: WIN32_ERROR) -> Result<(), String> {
    if result == ERROR_FILE_NOT_FOUND { Ok(()) } else { checked(result) }
}
