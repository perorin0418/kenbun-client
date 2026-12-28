use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    #[default]
    Unregistered,
    Registered,
    KeyRejected,
}

/// 別の PC の鍵への切り替えで、鍵を保存する前に残しておく内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Switching {
    host: String,
    device_id: String,
    device_name: String,
    key_fingerprint: String,
}

/// 登録しているサーバーと、この PC の ID。鍵は持たない（INV-0312-KEY-SECRET）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ServerConnection {
    state: ConnectionState,
    host: String,
    device_name: String,
    /// アンインストールで送れていないものを残したときは、未登録でも残す（INV-0320-SAME-DEVICE）
    device_id: Option<String>,
    #[serde(default)]
    switching: Option<Switching>,
    /// 切り替えは済んだが、前の PC の結果と、資料を集めた履歴の削除が残っている
    #[serde(default)]
    must_clear: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidHost;

impl ServerConnection {
    pub fn state(&self) -> ConnectionState {
        self.state
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// 同じ PC の鍵か。PC の名前ではなく、サーバーが返す ID で見分ける。
    pub fn is_same_device(&self, device_id: &str) -> bool {
        self.device_id.as_deref().is_none_or(|id| id == device_id)
    }

    /// 登録する。鍵を替えるときも同じ
    pub fn register(&mut self, host: &str, device_id: &str, device_name: &str) {
        *self = Self {
            state: ConnectionState::Registered,
            host: host.to_string(),
            device_name: device_name.to_string(),
            device_id: Some(device_id.to_string()),
            switching: None,
            must_clear: false,
        };
    }

    /// 切り替えの途中で終了しても、鍵と接続先が食い違わないように、鍵を保存する前に呼ぶ。
    pub fn begin_switch(&mut self, host: &str, device_id: &str, device_name: &str, key_fingerprint: String) {
        self.switching = Some(Switching {
            host: host.to_string(),
            device_id: device_id.to_string(),
            device_name: device_name.to_string(),
            key_fingerprint,
        });
    }

    /// 保存されている鍵が新しいほうなら切り替えを終え、前の鍵のままなら取り消す。途中でなければ偽を返す。
    pub fn settle_switch(&mut self, key_fingerprint: Option<&str>) -> bool {
        let Some(new) = self.switching.take() else { return false };
        if key_fingerprint == Some(&new.key_fingerprint) {
            self.register(&new.host, &new.device_id, &new.device_name);
            self.must_clear = true;
        }
        true
    }

    pub fn must_clear(&self) -> bool {
        self.must_clear
    }

    pub fn cleared(&mut self) {
        self.must_clear = false;
    }

    pub fn reject_key(&mut self) {
        if self.state == ConnectionState::Registered {
            self.state = ConnectionState::KeyRejected;
        }
    }

    pub fn unregister(&mut self, keep_device_id: bool) {
        // 名前は、どの PC の記録が残っているかを示すために残す
        *self = if keep_device_id {
            Self {
                device_name: self.device_name.clone(),
                device_id: self.device_id.clone(),
                ..Self::default()
            }
        } else {
            Self::default()
        };
    }

    /// ホスト名。ポート番号を付けてもよい。https:// を付けて貼り付けたときは取り除く。
    pub fn parse_host(input: &str) -> Result<String, InvalidHost> {
        let host = input.trim();
        let host = host.strip_prefix("https://").unwrap_or(host).trim_end_matches('/');
        let (name, port) = host.split_once(':').map_or((host, None), |(n, p)| (n, Some(p)));
        let valid_name = !name.is_empty()
            && name.len() <= 253
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
        let valid_port = port.is_none_or(|p| p.parse::<u16>().is_ok_and(|n| n > 0));
        if valid_name && valid_port { Ok(host.to_string()) } else { Err(InvalidHost) }
    }
}
