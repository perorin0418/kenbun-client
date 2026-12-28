//! 導入と更新が使う、外の機能のインターフェース。

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use super::app_update::AppUpdate;
use super::app_version::AppVersion;
use super::installation::Remaining;

/// 新しいバージョンの配布元（GitHub のリリース）。
pub trait ReleaseSource: Send + Sync {
    fn latest(&self) -> Result<AppVersion, String>;
    /// インストーラーと、配布元が返すハッシュ値を取得する。ハッシュ値が無ければ失敗とする
    fn download(&self, version: AppVersion) -> Result<PathBuf, String>;
    /// 取得したときに配布元が返したハッシュ値と一致する
    fn is_genuine(&self, installer: &Path) -> bool;
    fn delete(&self, installer: &Path);
}

pub trait UpdateStore: Send + Sync {
    fn update(&self) -> Option<AppUpdate>;
    fn save_update(&self, update: &AppUpdate) -> Result<(), String>;
    fn clear_update(&self) -> Result<(), String>;
}

/// 記録と資料の収集への、停止と再開の依頼。
pub trait SourceStop: Send + Sync {
    fn stop(&self);
    /// どちらも停止し、すべての録画と録音を送信と保管に渡し終えた
    fn is_handed_over(&self) -> bool;
    /// 停止の依頼を取り下げる。ほかに停止の理由が無ければ、記録と収集が再開する
    fn resume(&self);
}

pub trait InstallerLauncher: Send + Sync {
    /// インストーラーを起動する。起動できたら、アプリは終了する
    fn launch(&self, installer: &Path) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpkeepNotice {
    NotGenuine { version: AppVersion },
    UpdatingSoon { version: AppVersion, minutes: i64 },
    UpdateFailed { version: AppVersion },
    Updated { version: AppVersion },
}

pub trait UpkeepNotifier: Send + Sync {
    fn notify(&self, notice: UpkeepNotice);
    fn log(&self, message: &str);
}

pub trait UpkeepClock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
    fn elapsed_ms(&self) -> i64;
}

/// 実行ファイルの置き換えと、起動の見張り。
pub trait ProgramFiles: Send + Sync {
    /// 今のバージョンを控えて、新しいバージョンに置き換える。失敗したら、実行ファイルは元のまま残る
    fn replace(&self) -> Result<(), String>;
    fn restore_previous(&self) -> Result<(), String>;
    fn delete_previous(&self);
    /// 起動して、この長さを過ぎても動いていれば真を返す。起動の失敗と異常終了は偽
    fn start_and_watch(&self, watch_ms: i64) -> bool;
    fn start_after_failure(&self);
}

/// アンインストールで、ほかの部分に頼むこと。
pub trait UninstallSteps: Send + Sync {
    /// 記録と資料の収集を停止する。異常終了で残った書きかけのファイルも閉じる
    fn stop_sources(&self);
    fn is_handed_over(&self) -> bool;
    fn resume_sources(&self);
    /// 記録・収集・送信を、それぞれ 1 回進める
    fn advance(&self);
    /// 通信の途中のものがある
    fn is_communicating(&self) -> bool;
    fn is_online(&self) -> bool;
    /// これから送るものの件数。送信できないものは含めない
    fn waiting_to_send(&self) -> usize;
    /// 送れていない録画と録音（送信できないもの、送信と保管に渡せていないものを含む）と、反映していない変更、受け付けられずにまだ確認していない変更
    fn remaining(&self) -> Remaining;
    /// 録画・録音・資料のコピー。`keep_unsent` なら、送れていない録画と録音を残す
    fn delete_shipments(&self, keep_unsent: bool) -> Result<(), String>;
    /// 受け取った結果と作業の変更。`keep_changes` なら、反映していない変更と、受け付けられずにまだ確認していない変更を残す
    fn delete_results(&self, keep_changes: bool) -> Result<(), String>;
    /// 資料を集めた履歴と設定
    fn delete_collection(&self) -> Result<(), String>;
    fn delete_recording_settings(&self) -> Result<(), String>;
    /// 鍵と接続の設定。`keep_device_id` なら、同じ PC の鍵かを確かめるための device_id を残す
    fn delete_connection(&self, keep_device_id: bool) -> Result<(), String>;
    /// 使い終えたコピーと、ダウンロードしたインストーラーのフォルダー
    fn delete_work_folders(&self) -> Result<(), String>;
    /// 入れる途中の更新の状態
    fn delete_update(&self) -> Result<(), String>;
    fn wait(&self, ms: i64);
}

/// アプリの保存データを閉じた後の、アンインストールの仕上げ。
pub trait UninstallFinish {
    /// データの保存先のフォルダーごと削除する
    fn delete_data_folder(&self) -> Result<(), String>;
    /// 動いている実行ファイルの名前を変え、変えた後の場所を返す
    fn retire_program(&self) -> Result<PathBuf, String>;
    fn restore_program(&self, retired: &Path);
    /// 自動起動と、Windows の設定からのアンインストールの登録
    fn unregister(&self) -> Result<(), String>;
    fn wait(&self, ms: i64);
}
