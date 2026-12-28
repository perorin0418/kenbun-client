use std::sync::Arc;

use super::result_service::{ResultService, link_after};
use super::server_call::CallFailure;
use super::shipping_service::{LinkState, ShippingService};
use crate::delivery::domain::device_key::DeviceKey;
use crate::delivery::domain::ports::{
    ConnectionStore, DeliveryNotice, DeliveryNotifier, KenbunServer, KeyVault, ServerGateway, ServerStatus,
    SourceControl, Stopwatch,
};
use crate::delivery::domain::server_connection::{ConnectionState, ServerConnection};

/// 停止してから、残りが無くなるのを待つ長さ
const FINAL_SEND_LIMIT_MS: i64 = 120_000;

#[derive(Clone)]
pub struct ConnectionPorts {
    pub store: Arc<dyn ConnectionStore>,
    pub vault: Arc<dyn KeyVault>,
    pub gateway: Arc<dyn ServerGateway>,
    pub sources: Arc<dyn SourceControl>,
    pub stopwatch: Arc<dyn Stopwatch>,
    pub notifier: Arc<dyn DeliveryNotifier>,
}

/// サーバーに確認できた、登録しようとしている鍵。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    host: String,
    key: DeviceKey,
    device_id: String,
    pub device_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registration {
    Registered { device_name: String },
    /// 別の PC の鍵。利用者が同意したら `begin_switch` を呼ぶ
    NeedsConsent { candidate: Candidate, unsent: usize },
    /// 保存しなかった。入力した内容は画面に残す
    Refused(String),
}

/// 別の PC の鍵への切り替えの進み具合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchProgress {
    /// 記録と収集を続けながら、先に送っている
    SendingFirst { unsent: usize },
    /// 記録と収集を停止して、最後の分を送っている
    SendingLast { unsent: usize },
    Done { device_name: String },
    NotSwitched(String),
}

#[derive(Debug)]
struct Switch {
    candidate: Candidate,
    /// 停止した後なら、あきらめる時点
    give_up_at: Option<i64>,
}

/// 接続先と鍵の登録、別の PC の鍵への切り替え。
pub struct ConnectionService {
    ports: ConnectionPorts,
    connection: ServerConnection,
    server: Option<Arc<dyn KenbunServer>>,
    switch: Option<Switch>,
    /// 前の PC の結果を削除できた
    results_cleared: bool,
}

impl ConnectionService {
    pub fn open(ports: ConnectionPorts) -> Self {
        let connection = ports.store.connection();
        let mut service = Self { ports, connection, server: None, switch: None, results_cleared: false };
        // 切り替えの途中で終了していたら、保存されている鍵に合わせる
        let saved_key = service.ports.vault.load_key().map(|k| k.fingerprint());
        if service.connection.settle_switch(saved_key.as_deref()) {
            service.save_connection();
        }
        service.connect();
        service
    }

    /// 起動したときに呼ぶ。登録が無ければ、送れないことを通知する。
    pub fn notify_if_unregistered(&self) {
        if self.server.is_none() {
            self.ports.notifier.notify(DeliveryNotice::RegistrationNeeded);
        }
    }

    fn connect(&mut self) {
        self.server = match self.connection.state() {
            ConnectionState::Unregistered => None,
            _ => self.ports.vault.load_key().map(|k| self.ports.gateway.connect(self.connection.host(), &k)),
        };
    }

    pub fn connection(&self) -> &ServerConnection {
        &self.connection
    }

    /// 送信と取得に使うサーバー。鍵が無効と分かったら、登録し直すまで何も送らない（INV-0314-KEEP-UNAUTHORIZED）
    pub fn server(&self) -> Option<Arc<dyn KenbunServer>> {
        self.server.clone().filter(|_| self.connection.state() == ConnectionState::Registered)
    }

    /// 切り替えの後に残っている削除を始める。起動したときと、切り替えたときに呼ぶ。
    pub fn clear_previous_device(&mut self, results: &mut ResultService) {
        if self.connection.must_clear() {
            let cleared = results.clear();
            self.results_cleared = cleared.is_ok();
            if let Err(e) = cleared {
                self.ports.notifier.log(&format!("前の PC の結果を削除できませんでした。次の起動でやり直します。{e}"));
            }
            self.ports.sources.clear_collection_history();
        }
    }

    /// 資料を集めた履歴の削除が終わった。
    pub fn history_cleared(&mut self) {
        if self.connection.must_clear() && self.results_cleared {
            self.connection.cleared();
            self.save_connection();
        }
    }

    /// 起動したときの、送信の始めの状態。
    pub fn initial_link(&self) -> LinkState {
        match (self.connection.state(), &self.server) {
            (ConnectionState::Unregistered, _) | (_, None) => LinkState::Unregistered,
            (ConnectionState::KeyRejected, _) => LinkState::KeyRejected,
            (ConnectionState::Registered, _) => LinkState::Online,
        }
    }

    /// 送信の結果で、鍵が無効と分かった。
    pub fn key_rejected(&mut self) {
        self.connection.reject_key();
        self.save_connection();
    }

    /// 入力を調べて、サーバーに確認する。答えるまで待つので、画面とは別のスレッドで呼ぶ。
    pub fn check(gateway: &dyn ServerGateway, host: &str, key: &str) -> Result<Candidate, String> {
        let host = ServerConnection::parse_host(host)
            .map_err(|_| "ホスト名の形が違います。例：kenbun.example.com".to_string())?;
        let key = DeviceKey::parse(key)
            .map_err(|_| "鍵の形が違います。英数字と - _ の、32〜256 字です".to_string())?;
        match gateway.connect(&host, &key).get_status() {
            Ok(ServerStatus { device_id, device_name, .. }) => {
                Ok(Candidate { host, key, device_id, device_name })
            }
            Err(failure) => Err(match CallFailure::from(failure) {
                CallFailure::KeyRejected => "この鍵は無効です。サーバーで発行した鍵か確認してください".into(),
                CallFailure::BadCertificate => {
                    "サーバーの証明書を検証できないため、接続をやめました".into()
                }
                CallFailure::Retry { reached: false, .. } => {
                    "サーバーに接続できません。ホスト名とネットワークを確認してください".into()
                }
                CallFailure::Retry { .. } => "サーバーが混み合っています。少し待ってやり直してください".into(),
                CallFailure::Rejected { reason } => reason,
            }),
        }
    }

    /// 確認できた鍵を登録する。別の PC の鍵なら、同意を求める。
    pub fn register(
        &mut self,
        candidate: Candidate,
        shipping: &mut ShippingService,
        results: &mut ResultService,
    ) -> Registration {
        if self.connection.is_same_device(&candidate.device_id) {
            return match self.adopt(&candidate, shipping, results) {
                Ok(()) => Registration::Registered { device_name: candidate.device_name },
                Err(reason) => Registration::Refused(reason),
            };
        }
        let unsent = shipping.unsent() + results.unsent();
        // 書きかけの記録も、停止すると送るものになる。停止してから断らないように、ほかに残りが無くても 1 件と数える
        let left = (unsent + shipping.status().rejected.len()).max(usize::from(self.ports.sources.is_holding()));
        if self.server().is_none() && left > 0 {
            return Registration::Refused(self.cannot_send_text(left));
        }
        // 送れないと分かっているときに確認を求めると、切り替えられないのに内容だけが消えるので、最後に調べる
        let rejected = results.rejected_changes().count();
        if rejected > 0 {
            return Registration::Refused(unconfirmed_text(rejected));
        }
        Registration::NeedsConsent { candidate, unsent }
    }

    /// 利用者が同意した。記録と収集を続けながら、先に送る。
    pub fn begin_switch(&mut self, candidate: Candidate) {
        self.switch = Some(Switch { candidate, give_up_at: None });
    }

    pub fn is_switching(&self) -> bool {
        self.switch.is_some()
    }

    /// 利用者が切り替えをやめた。
    pub fn cancel_switch(&mut self) {
        self.end_switch();
    }

    /// 切り替えている間、短い間隔で呼ぶ。
    pub fn advance_switch(
        &mut self,
        shipping: &mut ShippingService,
        results: &mut ResultService,
    ) -> Option<SwitchProgress> {
        let give_up_at = self.switch.as_ref()?.give_up_at;
        let unsent = shipping.unsent() + results.unsent();
        let rejected = shipping.status().rejected.len();
        if rejected > 0 {
            return Some(self.not_switched(format!(
                "送信できない記録が {rejected} 件あります。先に、もう一度送るか削除してください"
            )));
        }
        // 今の鍵で送れないなら、待っても残りは減らない
        let is_holding = give_up_at.is_none() && self.ports.sources.is_holding();
        let left = unsent.max(usize::from(is_holding));
        if self.server().is_none() && left > 0 {
            let reason = self.cannot_send_text(left);
            return Some(self.not_switched(reason));
        }
        // 切り替えると、受け付けられなかった変更の内容も消える。確認するまで待つ
        let unconfirmed = results.rejected_changes().count();
        if unconfirmed > 0 {
            return Some(self.not_switched(unconfirmed_text(unconfirmed)));
        }
        let now = self.ports.stopwatch.elapsed_ms();
        match give_up_at {
            None if unsent > 0 => Some(SwitchProgress::SendingFirst { unsent }),
            None => {
                self.ports.sources.stop();
                if let Some(switch) = &mut self.switch {
                    switch.give_up_at = Some(now + FINAL_SEND_LIMIT_MS);
                }
                Some(SwitchProgress::SendingLast { unsent })
            }
            Some(_) if unsent == 0 && self.ports.sources.is_stopped() => {
                Some(self.complete_switch(shipping, results))
            }
            Some(limit) if now >= limit && unsent == 0 => Some(self.not_switched(
                "2 分以内に記録と資料の収集を停止できなかったため、切り替えませんでした。もう一度やり直してください".into(),
            )),
            Some(limit) if now >= limit => Some(self.not_switched(format!(
                "2 分以内に送り終えられなかったため、切り替えませんでした。残りは {unsent} 件です"
            ))),
            Some(_) => Some(SwitchProgress::SendingLast { unsent }),
        }
    }

    fn complete_switch(&mut self, shipping: &mut ShippingService, results: &mut ResultService) -> SwitchProgress {
        let Some(switch) = self.switch.take() else {
            return SwitchProgress::NotSwitched("切り替えは、もう終わっています".into());
        };
        let adopted = self.adopt(&switch.candidate, shipping, results);
        self.clear_previous_device(results);
        self.ports.sources.resume();
        match adopted {
            Ok(()) => SwitchProgress::Done { device_name: switch.candidate.device_name },
            Err(reason) => SwitchProgress::NotSwitched(reason),
        }
    }

    /// 今の鍵では残りを送れないときの、断る理由
    fn cannot_send_text(&self, left: usize) -> String {
        match self.connection.state() {
            ConnectionState::Unregistered => kept_text(self.connection.device_name(), left),
            ConnectionState::KeyRejected => old_key_text("無効で", left),
            ConnectionState::Registered => old_key_text("読み取れず", left),
        }
    }

    fn not_switched(&mut self, reason: String) -> SwitchProgress {
        self.end_switch();
        SwitchProgress::NotSwitched(reason)
    }

    fn end_switch(&mut self) {
        if self.switch.take().is_some_and(|s| s.give_up_at.is_some()) {
            self.ports.sources.resume();
        }
    }

    fn adopt(
        &mut self,
        candidate: &Candidate,
        shipping: &mut ShippingService,
        results: &mut ResultService,
    ) -> Result<(), String> {
        let failed = |e: String| format!("鍵を保存できませんでした。{e}");
        let before = (self.connection.clone(), self.ports.vault.load_key());
        self.save_registration(candidate).map_err(|e| {
            // 鍵と接続先の片方だけが新しくならないように、どちらも元に戻す
            self.connection = before.0;
            let restored = match &before.1 {
                Some(key) => self.ports.vault.save_key(key),
                None => self.ports.vault.delete_key(),
            };
            if let Err(e) = restored {
                self.ports.notifier.log(&format!("鍵を元に戻せませんでした。{e}"));
            }
            self.save_connection();
            failed(e)
        })?;
        self.connect();
        shipping.registered();
        results.send_now();
        Ok(())
    }

    fn save_registration(&mut self, candidate: &Candidate) -> Result<(), String> {
        let Candidate { host, key, device_id, device_name } = candidate;
        let switches = !self.connection.is_same_device(device_id);
        if switches {
            self.connection.begin_switch(host, device_id, device_name, key.fingerprint());
            self.ports.store.save_connection(&self.connection)?;
        }
        self.ports.vault.save_key(key)?;
        if switches {
            self.connection.settle_switch(Some(&key.fingerprint()));
        } else {
            self.connection.register(host, device_id, device_name);
        }
        self.ports.store.save_connection(&self.connection)
    }

    /// 鍵と接続先を削除する。送れていないものを残すときは、この PC の ID だけを残す
    pub fn unregister(&mut self, keep_device_id: bool) -> Result<(), String> {
        self.ports.vault.delete_key()?;
        self.connection.unregister(keep_device_id);
        self.server = None;
        self.ports.store.save_connection(&self.connection)
    }

    fn save_connection(&self) {
        if let Err(e) = self.ports.store.save_connection(&self.connection) {
            self.ports.notifier.log(&format!("接続先を保存できませんでした。{e}"));
        }
    }
}

/// 残してアンインストールした後に、別の PC の鍵を登録しようとした
fn kept_text(device_name: &str, left: usize) -> String {
    format!(
        "{device_name} の記録が {left} 件残っているため、登録できません。\
         {device_name} の鍵を登録するか、アンインストールして残りの削除を選んでください"
    )
}

fn unconfirmed_text(count: usize) -> String {
    format!(
        "反映されなかったやるべき作業の変更が {count} 件あり、まだ確認していません。\
         先に、やるべき作業の一覧で内容を見て「確認した」を押してください"
    )
}

fn old_key_text(problem: &str, left: usize) -> String {
    format!(
        "今の PC の鍵が{problem}、送れていないものが {left} 件残っているため、切り替えられません。\
         今の PC の鍵を再発行して登録するか、アンインストールして残りの削除を選んでください"
    )
}

/// 1 時間ごとの接続の確認。サーバーの日時を進め、接続の状態を返す。
pub fn check_status(server: &dyn KenbunServer) -> (LinkState, Option<ServerStatus>) {
    match server.get_status() {
        Ok(status) => (LinkState::Online, Some(status)),
        Err(failure) => (link_after(&failure.into()), None),
    }
}
