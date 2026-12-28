use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::gathering::domain::collection_settings::{is_inside, same_path};
use crate::platform::log;

/// 見張っている間に気づいたこと。
#[derive(Debug, Default)]
struct Noticed {
    changed: AtomicBool,
    /// 見張りが外れたフォルダー
    lost: Mutex<Vec<String>>,
}

impl Noticed {
    fn lost(&self) -> MutexGuard<'_, Vec<String>> {
        self.lost.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `own_folder` は、アプリの保存先。録画やログを書くたびに調べ直さないように、中の変更は除く
    fn receive(&self, event: notify::Result<Event>, own_folder: &str) {
        let paths = |paths: &[std::path::PathBuf]| -> Vec<String> {
            paths.iter().map(|p| p.to_string_lossy().into_owned()).collect()
        };
        match event {
            // 読んだだけの通知は除く。自分がコピーするたびに調べ直さないようにする
            Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
            Ok(event) => {
                let paths = paths(&event.paths);
                if !paths.is_empty() && paths.iter().all(|p| same_path(p, own_folder) || is_inside(p, own_folder)) {
                    return;
                }
                if matches!(event.kind, EventKind::Remove(_)) {
                    self.lost().extend(paths);
                }
            }
            // ネットワークの切断などで、見張りが終わった
            Err(error) => self.lost().extend(paths(&error.paths)),
        }
        self.changed.store(true, Ordering::Relaxed);
    }
}

/// 設定したフォルダーの変更に気づく。通知の漏れは、1 時間ごとの調べ直しで補う。
pub struct FolderWatcher {
    watcher: Option<RecommendedWatcher>,
    noticed: Arc<Noticed>,
    folders: Vec<String>,
}

impl FolderWatcher {
    pub fn new(own_folder: &Path) -> Self {
        let noticed = Arc::new(Noticed::default());
        let (receiver, own_folder) = (noticed.clone(), own_folder.to_string_lossy().into_owned());
        let watcher = notify::recommended_watcher(move |event| receiver.receive(event, &own_folder))
            .inspect_err(|e| log::write(&format!("フォルダーの変更の通知を使えません。{e}")))
            .ok();
        Self { watcher, noticed, folders: Vec::new() }
    }

    /// 前に呼んでから、変更があったか。
    pub fn take_changed(&self) -> bool {
        self.noticed.changed.swap(false, Ordering::Relaxed)
    }

    /// 見張るフォルダーを合わせる。`folders` は、設定したフォルダーのうち、開けたもの。
    pub fn follow(&mut self, folders: &[String]) {
        let Some(watcher) = &mut self.watcher else { return };
        let lost = std::mem::take(&mut *self.noticed.lost());
        self.folders.retain(|f| {
            let keep = folders.contains(f) && !lost.iter().any(|l| same_path(l, f));
            if !keep {
                let _ = watcher.unwatch(Path::new(f));
            }
            keep
        });
        for folder in folders {
            // 開けないフォルダーは、次に呼ばれたときにやり直す
            if !self.folders.contains(folder) && watcher.watch(Path::new(folder), RecursiveMode::Recursive).is_ok() {
                self.folders.push(folder.clone());
                // 見張り始めるまでの変更は通知されないので、もう一度調べる
                self.noticed.changed.store(true, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn changes(watcher: &FolderWatcher) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if watcher.take_changed() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    fn settle(watcher: &FolderWatcher) {
        std::thread::sleep(Duration::from_millis(300));
        watcher.take_changed();
    }

    #[test]
    fn notices_changes_except_in_its_own_folder() {
        let root = tempfile::tempdir().unwrap();
        let own = root.path().join("own");
        std::fs::create_dir(&own).unwrap();
        let mut watcher = FolderWatcher::new(&own);
        watcher.follow(&[root.path().to_str().unwrap().to_string()]);
        settle(&watcher);
        std::fs::write(own.join("log.txt"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!watcher.take_changed());
        std::fs::write(root.path().join("a.txt"), "x").unwrap();
        assert!(changes(&watcher));
    }

    /// 削除して作り直したフォルダーも、見張り直す
    #[test]
    fn watches_a_recreated_folder_again() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        let folders = [work.to_str().unwrap().to_string()];
        std::fs::create_dir(&work).unwrap();
        let mut watcher = FolderWatcher::new(&root.path().join("own"));
        watcher.follow(&folders);
        settle(&watcher);
        std::fs::remove_dir(&work).unwrap();
        assert!(changes(&watcher));
        std::fs::create_dir(&work).unwrap();
        settle(&watcher);
        watcher.follow(&folders);
        settle(&watcher);
        std::fs::write(work.join("a.txt"), "x").unwrap();
        assert!(changes(&watcher));
    }
}
