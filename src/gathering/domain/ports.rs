//! 資料の収集が使う、外の機能のインターフェース。

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use super::collected_file::CollectedFile;
use super::collection_settings::CollectionSettings;
use super::missing_file::MissingFile;
use super::source_file::{Fingerprint, SourceFile};
use super::watched_folder::{AccessProblem, WatchedFolder};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFile {
    /// Windows が返す大文字と小文字のままの絶対パス
    pub path: String,
    pub fingerprint: Fingerprint,
    /// クラウドにだけあり、開くとダウンロードされる
    pub cloud_only: bool,
}

/// フォルダーの中を調べた結果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    pub files: Vec<FoundFile>,
    /// 開けなかったサブフォルダーと、状態を読めなかったファイル。どちらも、無くなったとは判断しない
    pub unreadable: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyFailure {
    /// コピーの途中で内容が変わった
    Changed,
    CannotOpen(String),
}

pub trait FileSystem: Send + Sync {
    /// サブフォルダーも含めて、すべてのファイルを調べる
    fn list(&self, folder: &str) -> Result<Listing, AccessProblem>;
    /// 内容のコピーを作る。コピーの前後で大きさと更新日時が同じだったときだけ成功とする
    fn copy(&self, path: &str) -> Result<(PathBuf, Fingerprint), CopyFailure>;
    fn copy_exists(&self, copy: &Path) -> bool;
    /// 今あるコピーのすべて
    fn copies(&self) -> Vec<PathBuf>;
    fn delete_copy(&self, copy: &Path);
}

/// 送信と保管への受け渡し口。保存し終えたときだけ Ok を返す。
pub trait DocumentReceiver: Send + Sync {
    /// 停止か設定の変更を頼まれているので、調べている途中でも中断してほしい
    fn wants_pause(&self) -> bool;
    fn can_accept(&self, size_bytes: u64) -> bool;
    fn receive_file(&self, file: &CollectedFile) -> Result<(), String>;
    fn receive_missing(&self, file: &MissingFile) -> Result<(), String>;
}

pub trait CollectionStore: Send + Sync {
    fn settings(&self) -> CollectionSettings;
    fn save_settings(&self, settings: &CollectionSettings) -> Result<(), String>;
    fn folders(&self) -> Vec<WatchedFolder>;
    fn save_folders(&self, folders: &[WatchedFolder]) -> Result<(), String>;
    fn sources(&self) -> Vec<SourceFile>;
    fn save_source(&self, source: &SourceFile) -> Result<(), String>;
    fn clear_sources(&self) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectionNotice {
    FolderNotFound { path: String },
    TooLarge { path: String },
}

pub trait CollectionNotifier: Send + Sync {
    fn notify(&self, notice: CollectionNotice);
    fn log(&self, message: &str);
}

pub trait CollectionClock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}
