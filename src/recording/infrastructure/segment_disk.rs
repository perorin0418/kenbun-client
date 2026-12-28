use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};

use super::fragmented_mp4;
use crate::platform::json_store::JsonStore;
use crate::platform::log;
use crate::recording::domain::ports::{
    CaptureError, MediaFormat, RecorderSettings, Recovery, SegmentStore, SegmentWriter,
};
use crate::recording::domain::segment_file::{SegmentFile, SegmentFileState};

const SEGMENTS: &str = "segments";
const VALUES: &str = "values";

/// 画像と音を圧縮して、ファイルに書く機能。
pub trait MediaEncoder: Send + Sync {
    fn open(&self, path: &Path, format: MediaFormat) -> Result<Box<dyn SegmentWriter>, CaptureError>;
}

/// 録画と録音のファイルと、記録の設定の保存先。
#[derive(Clone)]
pub struct SegmentDisk {
    dir: PathBuf,
    store: Arc<JsonStore>,
    encoder: Arc<dyn MediaEncoder>,
}

impl SegmentDisk {
    pub fn open(dir: &Path, state: &Path, encoder: Arc<dyn MediaEncoder>) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        Ok(Self { dir: dir.to_path_buf(), store: Arc::new(JsonStore::open(state)?), encoder })
    }

    /// アンインストールで、一時停止とモニターの番号を削除する
    pub fn clear_settings(&self) -> Result<(), String> {
        self.store.clear(VALUES)
    }

    fn path(&self, segment_id: &str) -> PathBuf {
        self.dir.join(format!("{segment_id}.mp4"))
    }
}

impl SegmentStore for SegmentDisk {
    fn create(&self, file: &SegmentFile, format: MediaFormat) -> Result<Box<dyn SegmentWriter>, CaptureError> {
        self.save(file)?;
        // 始められなかった記録を残すと、次の起動で「破棄した」ことになる
        self.encoder.open(&self.path(file.segment_id()), format).inspect_err(|_| self.remove(file))
    }

    fn save(&self, file: &SegmentFile) -> Result<(), CaptureError> {
        let result = match file.state() {
            SegmentFileState::Writing | SegmentFileState::Closed => {
                self.store.put(SEGMENTS, file.segment_id(), file)
            }
            // 渡し終えたファイルは、送信と保管のもの
            SegmentFileState::HandedOver | SegmentFileState::Discarded => {
                self.store.delete(SEGMENTS, file.segment_id())
            }
        };
        result.map_err(CaptureError)
    }

    fn unfinished(&self) -> Vec<SegmentFile> {
        let mut found: Vec<SegmentFile> = self.store.all(SEGMENTS);
        found.sort_by_key(SegmentFile::started_at);
        found
    }

    fn recover(&self, file: &SegmentFile) -> Recovery {
        match fragmented_mp4::cut_unfinished_part(&self.path(file.segment_id())) {
            Ok(ms) if ms > 0 => Recovery::Playable(ms),
            Ok(_) => Recovery::Unplayable,
            Err(e) => {
                log::write(&format!("書きかけのファイルを復旧できませんでした。{e}"));
                match e.kind() {
                    ErrorKind::InvalidData | ErrorKind::UnexpectedEof | ErrorKind::NotFound => Recovery::Unplayable,
                    _ => Recovery::Unknown,
                }
            }
        }
    }

    fn last_written_at(&self, file: &SegmentFile) -> Option<DateTime<Utc>> {
        fs::metadata(self.path(file.segment_id())).and_then(|m| m.modified()).ok().map(DateTime::from)
    }

    fn exists(&self, file: &SegmentFile) -> bool {
        // 調べられないときは、あるものとして扱い、破棄しない
        self.path(file.segment_id()).try_exists().unwrap_or(true)
    }

    fn remove(&self, file: &SegmentFile) {
        if let Err(e) = fs::remove_file(self.path(file.segment_id()))
            && e.kind() != ErrorKind::NotFound
        {
            log::write(&format!("破棄した記録のファイルを削除できませんでした。次の起動でやり直します。{e}"));
            return;
        }
        let _ = self.store.delete(SEGMENTS, file.segment_id());
    }

    fn path_of(&self, file: &SegmentFile) -> PathBuf {
        self.path(file.segment_id())
    }
}

impl RecorderSettings for SegmentDisk {
    fn paused(&self) -> bool {
        match self.store.try_get(VALUES, "paused") {
            Ok(paused) => paused.unwrap_or(false),
            Err(e) => {
                log::write(&format!("一時停止の状態を読めないので、一時停止にします。{e}"));
                true
            }
        }
    }

    fn set_paused(&self, paused: bool) -> Result<(), String> {
        self.store.put(VALUES, "paused", &paused)
    }

    fn monitor_number(&self, monitor_id: &str) -> Result<u32, String> {
        let mut numbers: BTreeMap<String, u32> = self.store.try_get(VALUES, "monitors")?.unwrap_or_default();
        if let Some(number) = numbers.get(monitor_id) {
            return Ok(*number);
        }
        let number = (1..).find(|n| !numbers.values().any(|used| used == n)).unwrap_or(1);
        numbers.insert(monitor_id.to_string(), number);
        if let Err(e) = self.store.put(VALUES, "monitors", &numbers) {
            log::write(&format!("モニターの番号を保存できませんでした。{e}"));
        }
        Ok(number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::domain::recorded_segment::SegmentKind;

    struct NoEncoder;

    impl MediaEncoder for NoEncoder {
        fn open(&self, _: &Path, _: MediaFormat) -> Result<Box<dyn SegmentWriter>, CaptureError> {
            Err(CaptureError("使わない".into()))
        }
    }

    /// 再生できない・無いファイルと、今は調べられないファイルを分ける。消せないファイルの状態は残す
    #[test]
    fn unreadable_is_not_unplayable() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("recordings");
        let disk = SegmentDisk::open(&dir, &root.path().join("state"), Arc::new(NoEncoder)).unwrap();
        let file = |id: &str| SegmentFile::open(id.into(), SegmentKind::SystemAudio, None, Utc::now());
        fs::write(dir.join("broken.mp4"), "mp4 ではない").unwrap();
        // 開けないものの代わりに、フォルダーを置く
        fs::create_dir(dir.join("held.mp4")).unwrap();
        let found = ["broken", "none", "held"].map(|id| disk.recover(&file(id)));
        assert_eq!(found, [Recovery::Unplayable, Recovery::Unplayable, Recovery::Unknown]);
        for id in ["broken", "held"] {
            disk.save(&file(id)).unwrap();
            disk.remove(&file(id));
        }
        let left: Vec<_> = disk.unfinished().iter().map(|f| f.segment_id().to_string()).collect();
        assert_eq!(left, ["held"]);
    }
}
