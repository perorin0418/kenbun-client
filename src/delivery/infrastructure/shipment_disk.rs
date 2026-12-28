use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sha2::{Digest, Sha256};

use crate::delivery::domain::ports::ShipmentFiles;
use crate::platform::disk;

/// 録画・録音・資料のコピーのファイル。
pub struct ShipmentDisk {
    data_dir: PathBuf,
    /// 先に計算しておいた値。大きな資料を計算する間、ほかの処理を待たせないため
    measured: Mutex<HashMap<PathBuf, (u64, String)>>,
}

impl ShipmentDisk {
    pub fn new(data_dir: &Path) -> Self {
        Self { data_dir: data_dir.to_path_buf(), measured: Mutex::default() }
    }

    pub fn measure_ahead(&self, path: &Path) -> Result<(), String> {
        let value = hash(path)?;
        if let Ok(mut measured) = self.measured.lock() {
            measured.insert(path.to_path_buf(), value);
        }
        Ok(())
    }
}

impl ShipmentFiles for ShipmentDisk {
    fn measure(&self, path: &Path) -> Result<(u64, String), String> {
        let ahead = self.measured.lock().ok().and_then(|mut m| m.remove(path));
        ahead.map_or_else(|| hash(path), Ok)
    }

    fn delete(&self, path: &Path) -> Result<(), String> {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    fn free_bytes(&self) -> u64 {
        // 調べられないときに記録を止めないよう、足りているとみなす
        disk::free_bytes(&self.data_dir).unwrap_or(u64::MAX)
    }
}

fn hash(path: &Path) -> Result<(u64, String), String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    let mut size = 0;
    loop {
        let read = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    Ok((size, hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()))
}
