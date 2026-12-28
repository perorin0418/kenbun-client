use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};

use crate::delivery::domain::ports::{KeyVault, ServerGateway, Stopwatch};
use crate::gathering::domain::ports::CollectionClock;
use crate::recording::domain::ports::{CaptureDevices, Clock};
use crate::recording::infrastructure::segment_disk::MediaEncoder;
use crate::retrospect::domain::ports::{AudioPlayer, PictureDecoder, WallClock};
use crate::upkeep::domain::ports::{InstallerLauncher, ReleaseSource, UpkeepClock};

/// OS ごとに違う部分。テストでは差し替える。
#[derive(Clone)]
pub struct AppParts {
    pub clock: PcClock,
    pub devices: Arc<dyn CaptureDevices>,
    pub encoder: Arc<dyn MediaEncoder>,
    pub vault: Arc<dyn KeyVault>,
    pub gateway: Arc<dyn ServerGateway>,
    pub toaster: Arc<dyn Toaster>,
    pub releases: Arc<dyn ReleaseSource>,
    pub launcher: Arc<dyn InstallerLauncher>,
}

/// デスクトップ通知。
pub trait Toaster: Send + Sync {
    fn show(&self, title: &str, body: &str);
}

/// PC の時計と、経過時間。
pub trait TimeSource: Send + Sync {
    fn wall_ms(&self) -> i64;
    fn elapsed_ms(&self) -> i64;
    fn sleep(&self, ms: i64);
}

/// どのコンテキストにも、同じ時計を渡す。
#[derive(Clone)]
pub struct PcClock(pub Arc<dyn TimeSource>);

impl PcClock {
    pub fn now(&self) -> DateTime<Utc> {
        Utc.timestamp_millis_opt(self.0.wall_ms()).single().unwrap_or_else(Utc::now)
    }

    pub fn elapsed_ms(&self) -> i64 {
        self.0.elapsed_ms()
    }
}

impl Clock for PcClock {
    fn wall_ms(&self) -> i64 {
        self.0.wall_ms()
    }
    fn elapsed_ms(&self) -> i64 {
        self.0.elapsed_ms()
    }
}

macro_rules! same_clock {
    ($($port:ty),*) => {$(
        impl $port for PcClock {
            fn now(&self) -> DateTime<Utc> {
                PcClock::now(self)
            }
            fn elapsed_ms(&self) -> i64 {
                self.0.elapsed_ms()
            }
        }
    )*};
}
same_clock!(Stopwatch, WallClock, UpkeepClock);

impl CollectionClock for PcClock {
    fn now(&self) -> DateTime<Utc> {
        PcClock::now(self)
    }
}

/// データの保存先の中の、ファイルの場所。
#[derive(Debug, Clone)]
pub struct DataFolder(PathBuf);

impl DataFolder {
    pub fn new(root: &Path) -> Self {
        Self(root.to_path_buf())
    }
    pub fn root(&self) -> &Path {
        &self.0
    }
    pub fn recordings(&self) -> PathBuf {
        self.0.join("recordings")
    }
    pub fn copies(&self) -> PathBuf {
        self.0.join("copies")
    }
    pub fn updates(&self) -> PathBuf {
        self.0.join("updates")
    }
    pub fn log(&self) -> PathBuf {
        self.0.join("logs").join("kenbun.log")
    }
    pub fn key(&self) -> PathBuf {
        self.0.join("device-key.bin")
    }
    pub fn state(&self, context: &str) -> PathBuf {
        self.0.join(format!("{context}.redb"))
    }
}

/// 画面から使う OS の機能。
pub trait Desktop: Send + Sync {
    /// フォルダーを選ぶ画面を開く。選ぶまで待つので、画面とは別のスレッドで呼ぶ
    fn pick_folder(&self) -> Option<String>;
    /// ファイルを選択した状態で、フォルダーを開く
    fn reveal(&self, path: &str);
    fn audio_player(&self) -> Box<dyn AudioPlayer>;
    fn picture_decoder(&self) -> Box<dyn PictureDecoder>;
}
