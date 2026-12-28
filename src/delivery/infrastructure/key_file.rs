use std::fs;
use std::path::{Path, PathBuf};

use crate::delivery::domain::device_key::DeviceKey;
use crate::delivery::domain::ports::KeyVault;
use crate::platform::log;

/// 利用者ごとの暗号化。Windows ではデータ保護（DPAPI）を使う。
pub trait Protection: Send + Sync {
    fn protect(&self, plain: &[u8]) -> Result<Vec<u8>, String>;
    fn unprotect(&self, protected: &[u8]) -> Result<Vec<u8>, String>;
}

/// 暗号化した鍵のファイル。
pub struct KeyFile<P> {
    path: PathBuf,
    protection: P,
}

impl<P: Protection> KeyFile<P> {
    pub fn new(path: &Path, protection: P) -> Self {
        Self { path: path.to_path_buf(), protection }
    }
}

impl<P: Protection> KeyVault for KeyFile<P> {
    fn load_key(&self) -> Option<DeviceKey> {
        let protected = fs::read(&self.path).ok()?;
        let plain = self
            .protection
            .unprotect(&protected)
            .inspect_err(|e| log::write(&format!("保存した鍵を読めませんでした。{e}")))
            .ok()?;
        DeviceKey::parse(std::str::from_utf8(&plain).ok()?).ok()
    }

    fn save_key(&self, key: &DeviceKey) -> Result<(), String> {
        let protected = self.protection.protect(key.expose().as_bytes())?;
        let temporary = self.path.with_extension("new");
        fs::write(&temporary, protected).and_then(|()| fs::rename(&temporary, &self.path)).map_err(|e| e.to_string())
    }

    fn delete_key(&self) -> Result<(), String> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }
}
