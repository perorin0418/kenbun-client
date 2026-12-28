//! 記録が使う、外の機能のインターフェース。Windows の機能は infrastructure で実装し、
//! テストでは差し替える。

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Utc};

use super::recorded_segment::RecordedSegment;
use super::segment_file::SegmentFile;

pub trait Clock: Send + Sync {
    /// PC の時計（UTC のミリ秒）。利用者や時刻の同期で変わることがある
    fn wall_ms(&self) -> i64;
    /// PC の時計が変わっても影響を受けない経過時間（ミリ秒）
    fn elapsed_ms(&self) -> i64;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorDevice {
    /// 接続し直しても変わらない識別子
    pub id: String,
    /// いまの接続での名前。同じモニターでも、つなぎ直すと変わることがある
    pub name: String,
    pub width: u32,
    pub height: u32,
}

/// いま使える機器。マイクが無いか、使用を許可されていないときは None。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceList {
    pub monitors: Vec<MonitorDevice>,
    pub speaker: Option<String>,
    pub microphone: Option<String>,
    /// モニターの一部か全部を調べられなかった理由
    pub monitors_error: Option<String>,
    /// 音の機器を調べられなかった理由。機器が無いときとは分ける
    pub speaker_error: Option<String>,
    pub microphone_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureError(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// BGRA、1 画素 4 バイト
    pub pixels: Arc<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameUpdate {
    New(Frame),
    /// 画面に変化が無い。エラーではない
    Unchanged,
}

/// 48 kHz、16 ビット。チャンネルを交互に並べる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioChunk {
    /// 最初のサンプルの時点（経過時間）
    pub at_elapsed_ms: i64,
    pub samples: Vec<i16>,
}

pub trait ScreenCapture: Send {
    fn grab(&mut self) -> Result<FrameUpdate, CaptureError>;
}

pub trait AudioCapture: Send {
    fn channels(&self) -> u16;
    /// 前に読んでから届いたデータ。音が出ていない間は空になることがある
    fn read(&mut self) -> Result<Vec<AudioChunk>, CaptureError>;
}

pub trait CaptureDevices: Send + Sync {
    fn list(&self) -> DeviceList;
    fn open_screen(&self, monitor: &MonitorDevice) -> Result<Box<dyn ScreenCapture>, CaptureError>;
    fn open_speaker(&self, id: &str) -> Result<Box<dyn AudioCapture>, CaptureError>;
    fn open_microphone(&self, id: &str) -> Result<Box<dyn AudioCapture>, CaptureError>;
}

/// 録画か録音の内容の形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaFormat {
    Video { width: u32, height: u32 },
    Audio { channels: u16 },
}

/// 1 つの区切りの書き込み先。
pub trait SegmentWriter: Send {
    fn write_frame(&mut self, frame: &Frame) -> Result<(), CaptureError>;
    fn write_audio(&mut self, samples: &[i16]) -> Result<(), CaptureError>;
    /// 書き終える。`duration_ms` は実際に記録した長さ
    fn finish(self: Box<Self>, duration_ms: i64) -> Result<(), CaptureError>;
}

/// 書きかけのファイルを調べた結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    /// 再生できるところまでで閉じた。長さ（ミリ秒）を持つ
    Playable(i64),
    /// 再生できるところが無い
    Unplayable,
    /// ほかのアプリが開いているなどで、今は調べられない。後でやり直す
    Unknown,
}

/// 区切りのファイルと、その状態の保存先。
pub trait SegmentStore: Send + Sync {
    fn create(&self, file: &SegmentFile, format: MediaFormat) -> Result<Box<dyn SegmentWriter>, CaptureError>;
    fn save(&self, file: &SegmentFile) -> Result<(), CaptureError>;
    /// 渡し終えていないファイル（書きかけと、閉じたもの）
    fn unfinished(&self) -> Vec<SegmentFile>;
    /// 書きかけのファイルを、再生できるところまでで閉じる
    fn recover(&self, file: &SegmentFile) -> Recovery;
    /// 最後に書き込んだ日時。破棄した時間帯をログに残すために使う
    fn last_written_at(&self, file: &SegmentFile) -> Option<DateTime<Utc>>;
    /// ファイルがまだあるか
    fn exists(&self, file: &SegmentFile) -> bool;
    /// ファイルを削除できなければ、状態を残し、次の起動でやり直す
    fn remove(&self, file: &SegmentFile);
    fn path_of(&self, file: &SegmentFile) -> PathBuf;
}

/// 送信と保管への受け渡し口。
pub trait SegmentReceiver: Send + Sync {
    /// 保存し終えたときだけ Ok を返す。同じ segment_id を 2 回受け取っても 1 件とする
    fn receive(&self, segment: &RecordedSegment) -> Result<(), String>;
}

/// 再起動の後にも残す設定。
pub trait RecorderSettings: Send + Sync {
    /// 読めないときは、記録を勝手に始めないように真を返す
    fn paused(&self) -> bool;
    fn set_paused(&self, paused: bool) -> Result<(), String>;
    /// モニターの番号。初めてのモニターには、使っていない、いちばん小さい番号を付けて保存する
    /// 読めなければ、別の番号を付けてしまわないようにエラーにする
    fn monitor_number(&self, monitor_id: &str) -> Result<u32, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingNotice {
    MicrophoneMissing,
    CaptureFailing { name: String },
    StoppedByStorage,
    ResumedByStorage,
    /// 閉じた後、渡す前にファイルが無くなった時間帯。古い順で、互いに離れている
    RecordingLost { ranges: Vec<(DateTime<Utc>, DateTime<Utc>)> },
}

pub trait RecordingNotifier: Send + Sync {
    fn notify(&self, notice: RecordingNotice);
    /// 復旧できなかった記録の時間帯などを、ログに残す
    fn log(&self, message: &str);
}
