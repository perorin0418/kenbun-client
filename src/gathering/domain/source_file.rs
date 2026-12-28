use std::path::PathBuf;

use chrono::{DateTime, Duration, SubsecRound, Utc};
use serde::{Deserialize, Serialize};

use super::collected_file::CollectedFile;
use super::missing_file::MissingFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    Found,
    HandedOver,
    Missing,
    Forgotten,
}

/// ファイルの内容が変わったかを見分ける値。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub size_bytes: u64,
    pub modified_at: DateTime<Utc>,
}

/// 渡している途中のもの。渡す前に保存し、途中で終了したら同じ内容を渡し直す（INV-0208-COMPLETE）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Handing {
    File { fingerprint: Fingerprint, observed_at: DateTime<Utc>, copy: PathBuf },
    Missing { observed_at: DateTime<Utc> },
}

/// 集める対象のファイル 1 つ。設定から除いた後も、パスごとに残す（INV-0207-OBSERVED-ORDER）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceFile {
    path: String,
    state: SourceState,
    /// 最後に渡した内容。前に渡したことが無ければ None
    handed: Option<Fingerprint>,
    last_observed_at: Option<DateTime<Utc>>,
    /// 大きすぎることを通知した内容
    too_large_notified: Option<Fingerprint>,
    handing: Option<Handing>,
}

impl SourceFile {
    pub fn found(path: &str) -> Self {
        Self {
            path: path.to_string(),
            state: SourceState::Found,
            handed: None,
            last_observed_at: None,
            too_large_notified: None,
            handing: None,
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn state(&self) -> SourceState {
        self.state
    }

    /// フォルダーを調べて、元の場所にあった。渡す必要があれば真を返す
    pub fn seen(&mut self, now: Fingerprint) -> bool {
        let same = self.handed == Some(now) && self.state != SourceState::Missing;
        self.state = if same { SourceState::HandedOver } else { SourceState::Found };
        !same
    }

    /// 上限を超えていることを、この内容で初めて通知するなら真を返す（INV-0206-ELIGIBLE）
    pub fn notice_too_large(&mut self, now: Fingerprint) -> bool {
        self.too_large_notified.replace(now) != Some(now)
    }

    pub fn begin_hand_over(&mut self, fingerprint: Fingerprint, copy: PathBuf, now: DateTime<Utc>) {
        let observed_at = self.next_observed_at(now);
        self.handing = Some(Handing::File { fingerprint, observed_at, copy });
    }

    /// この内容を、渡している途中か
    pub fn is_handing(&self, now: Fingerprint) -> bool {
        matches!(self.handing, Some(Handing::File { fingerprint, .. }) if fingerprint == now)
    }

    /// 前に渡したことがある資料だけを、無くなったと伝える（INV-0210-MISSING-IF-SENT）。
    pub fn disappear(&mut self, now: DateTime<Utc>) -> bool {
        let tell = self.handed.is_some() && self.state != SourceState::Missing;
        if tell {
            let observed_at = self.next_observed_at(now);
            self.handing = Some(Handing::Missing { observed_at });
        } else if self.handed.is_none() {
            self.forget();
        }
        tell
    }

    pub fn file_to_hand(&self) -> Option<CollectedFile> {
        match &self.handing {
            Some(Handing::File { fingerprint, observed_at, copy }) => Some(CollectedFile {
                source_path: self.path.clone(),
                modified_at: fingerprint.modified_at.trunc_subsecs(3),
                observed_at: *observed_at,
                size_bytes: fingerprint.size_bytes,
                copy: copy.clone(),
            }),
            _ => None,
        }
    }

    pub fn missing_to_hand(&self) -> Option<MissingFile> {
        match &self.handing {
            Some(Handing::Missing { observed_at }) => {
                Some(MissingFile { source_path: self.path.clone(), observed_at: *observed_at })
            }
            _ => None,
        }
    }

    /// 送信と保管が保存し終えた。
    pub fn handed_over(&mut self) {
        match self.handing.take() {
            Some(Handing::File { fingerprint, .. }) => {
                self.handed = Some(fingerprint);
                self.state = SourceState::HandedOver;
            }
            Some(Handing::Missing { .. }) => self.state = SourceState::Missing,
            None => {}
        }
    }

    /// 設定から除いた。前に渡したことがあるかと、最後の日時は残す。渡せずに残っていた内容は、もう渡さない。
    /// 送信と保管が受け取っているかもしれないので、コピーはここでは消さず、起動したときの片付けに任せる
    pub fn forget(&mut self) {
        if matches!(self.handing, Some(Handing::File { .. })) {
            self.handing = None;
        }
        if self.state != SourceState::Missing {
            self.state = SourceState::Forgotten;
        }
    }

    /// 前に伝えた日時より必ず後にする。PC の時計が戻っていたら、前の 1 ミリ秒後にする
    fn next_observed_at(&mut self, now: DateTime<Utc>) -> DateTime<Utc> {
        let now = now.trunc_subsecs(3);
        let at = self.last_observed_at.map_or(now, |last| now.max(last + Duration::milliseconds(1)));
        self.last_observed_at = Some(at);
        at
    }
}
