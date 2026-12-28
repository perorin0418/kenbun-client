use std::fmt;

use sha2::{Digest, Sha256};

/// PC ごとにサーバーが発行する鍵。表示やログに出ないように、中身は `expose` でだけ取り出す
/// （INV-0312-KEY-SECRET）。
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceKey(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidKeyForm;

impl DeviceKey {
    /// 貼り付けで混ざりやすい、前後の空白と改行は取り除く。
    pub fn parse(input: &str) -> Result<Self, InvalidKeyForm> {
        let key = input.trim();
        let valid_chars = key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if valid_chars && (32..=256).contains(&key.len()) {
            Ok(Self(key.to_string()))
        } else {
            Err(InvalidKeyForm)
        }
    }

    /// 同じ鍵かを、鍵そのものを保存せずに見分けるための値
    pub fn fingerprint(&self) -> String {
        Sha256::digest(self.0.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceKey(***)")
    }
}
