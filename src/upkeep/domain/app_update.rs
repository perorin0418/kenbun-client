use std::path::PathBuf;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::app_version::AppVersion;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    Available,
    Downloaded,
    Verified,
    Installing,
    Installed,
    Failed,
    Superseded,
}

/// 1 つのバージョンへの更新。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUpdate {
    version: AppVersion,
    state: UpdateState,
    found_at: DateTime<Utc>,
    installer: Option<PathBuf>,
    failures: u32,
    failed_at: Option<DateTime<Utc>>,
    /// 記録と資料の収集の停止が終わらず、見送った日時
    postponed_at: Option<DateTime<Utc>>,
}

impl AppUpdate {
    const MAX_FAILURES: u32 = 3;

    /// 今より新しいバージョンだけを、更新の対象にする（INV-0502-NEWER）。
    pub fn found(version: AppVersion, current: AppVersion, now: DateTime<Utc>) -> Option<Self> {
        (version > current).then_some(Self {
            version,
            state: UpdateState::Available,
            found_at: now,
            installer: None,
            failures: 0,
            failed_at: None,
            postponed_at: None,
        })
    }

    pub fn version(&self) -> AppVersion {
        self.version
    }

    pub fn state(&self) -> UpdateState {
        self.state
    }

    pub fn installer(&self) -> Option<&PathBuf> {
        self.installer.as_ref()
    }

    pub fn download(&mut self, installer: PathBuf) {
        if self.state == UpdateState::Available {
            self.installer = Some(installer);
            self.state = UpdateState::Downloaded;
        }
    }

    pub fn verify(&mut self) {
        if self.state == UpdateState::Downloaded {
            self.state = UpdateState::Verified;
        }
    }

    /// ハッシュ値が一致しなかった。取得した後と、入れる直前に照合する。ファイルは呼び出し側が削除する
    pub fn refuse(&mut self, now: DateTime<Utc>) {
        if matches!(self.state, UpdateState::Downloaded | UpdateState::Verified) {
            self.fail(now);
        }
    }

    pub fn install(&mut self) {
        if self.state == UpdateState::Verified {
            self.state = UpdateState::Installing;
        }
    }

    pub fn complete(&mut self) {
        if self.state == UpdateState::Installing {
            self.state = UpdateState::Installed;
        }
    }

    pub fn roll_back(&mut self, now: DateTime<Utc>) {
        if self.state == UpdateState::Installing {
            self.fail(now);
        }
    }

    fn fail(&mut self, now: DateTime<Utc>) {
        self.state = UpdateState::Failed;
        self.installer = None;
        self.failures += 1;
        self.failed_at = Some(now);
    }

    /// 失敗から 24 時間たち、失敗が 3 回未満なら、もう一度取得できる（INV-0508-LIMITED-RETRY）。
    pub fn retry(&mut self, now: DateTime<Utc>) -> bool {
        let waited = self.failed_at.is_some_and(|at| now - at >= Duration::hours(24));
        let allowed = self.state == UpdateState::Failed && self.failures < Self::MAX_FAILURES && waited;
        if allowed {
            self.state = UpdateState::Available;
        }
        allowed
    }

    pub fn supersede(&mut self) {
        if !matches!(self.state, UpdateState::Installing | UpdateState::Installed) {
            self.state = UpdateState::Superseded;
        }
    }

    pub fn postpone(&mut self, now: DateTime<Utc>) {
        self.postponed_at = Some(now);
    }

    /// 見送ってから 24 時間たった（INV-0509-GIVE-UP）。
    pub fn waited_after_postponing(&self, now: DateTime<Utc>) -> bool {
        self.postponed_at.is_none_or(|at| now - at >= Duration::hours(24))
    }

    /// 画面がロックされなくても更新する日時（POL-0502-QUIET-TIME・INV-0509-GIVE-UP）。
    pub fn due_without_lock(&self) -> DateTime<Utc> {
        let day = Duration::hours(24);
        (self.found_at + day).max(self.postponed_at.map_or(DateTime::<Utc>::MIN_UTC, |at| at + day))
    }
}
