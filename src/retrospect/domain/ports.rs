//! ふりかえりが使う、外の機能のインターフェース。送信と保管は src/app/ がつなぐ。

use chrono::{DateTime, NaiveDate, Utc};

use crate::retrospect::domain::carried_values::{DaySummary, RecordedSegment, RejectedChange, SearchError, SearchResult, SegmentKind, Task};
use super::search_query::SearchQuery;
use super::task_change::TaskChange;

/// 送信と保管が持っている結果と、変更の受け付け。
pub trait ResultDesk: Send + Sync {
    fn day(&self, date: NaiveDate) -> Option<(DateTime<Utc>, DaySummary)>;
    fn list_received_at(&self, date: NaiveDate) -> Option<DateTime<Utc>>;
    fn tasks(&self) -> Vec<Task>;
    fn pending_changes(&self) -> Vec<TaskChange>;
    fn rejected_changes(&self) -> Vec<RejectedChange>;
    /// 保存し終えてから Ok を返す
    fn change(&self, change: TaskChange) -> Result<(), String>;
    fn acknowledge_rejected(&self, task_id: &str, change_number: u64);
    fn is_online(&self) -> bool;
    /// 直近の取得に失敗していて、持っている内容が最新とは限らない
    fn is_day_outdated(&self, date: NaiveDate) -> bool;
    fn is_list_outdated(&self, date: NaiveDate) -> bool;
    /// 取り直しを頼む。答えを待たない
    fn request_refresh(&self, day: NaiveDate, tasks: NaiveDate);
    /// 答えるまで待つので、画面とは別のスレッドで呼ぶ
    fn search(&self, query: &SearchQuery) -> Result<SearchResult, SearchError>;
}

pub trait WallClock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
    fn elapsed_ms(&self) -> i64;
}

/// 残っている録画と録音。借りている間は削除されない（INV-0409-LEASE）。
pub trait RecordingLibrary: Send + Sync {
    fn segments(&self) -> Vec<RecordedSegment>;
    /// もう削除されていれば偽を返す
    fn borrow(&self, segment_id: &str) -> bool;
    fn give_back(&self, segment_id: &str);
}

/// 音の出力の状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundState {
    /// ファイルと機器を準備している
    Preparing,
    Ready,
    /// 鳴らしている。ファイルの中の位置（ミリ秒）
    Playing(i64),
    /// 終わりまで鳴らしたか、何も準備していない
    Finished,
    /// 機器が外れたなどで、鳴らせない
    Failed,
}

/// 音の出力。PC の音とマイクの音を、別々に出す。どの操作も、終わるのを待たない。
pub trait AudioPlayer: Send {
    fn prepare(&mut self, segment: &RecordedSegment);
    /// 準備の済んだ音を、ファイルの途中から鳴らす
    fn play(&mut self, kind: SegmentKind, offset_ms: i64);
    fn stop(&mut self, kind: SegmentKind);
    fn set_muted(&mut self, kind: SegmentKind, muted: bool);
    fn state(&self, kind: SegmentKind) -> SoundState;
}

/// 展開した 1 枚の画像。RGBA、1 画素 4 バイト
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedPicture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// 録画のファイルから、ある位置の画像を取り出す。
pub trait PictureDecoder: Send {
    fn decode(&mut self, path: &std::path::Path, offset_ms: i64) -> Option<DecodedPicture>;
}
