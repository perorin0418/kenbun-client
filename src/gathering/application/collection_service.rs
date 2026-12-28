use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use crate::gathering::domain::collected_file::CollectedFile;
use crate::gathering::domain::collection_settings::{CollectionSettings, InvalidSetting, is_inside, path_key, same_path};
use crate::gathering::domain::ports::{
    CollectionClock, CollectionNotice, CollectionNotifier, CollectionStore, CopyFailure, DocumentReceiver,
    FileSystem, FoundFile, Listing,
};
use crate::gathering::domain::source_file::{SourceFile, SourceState};
use crate::gathering::domain::watched_folder::{AccessProblem, FolderState, WatchedFolder};

/// コピーの途中で変わったときに、続けてやり直す回数。超えたら次に調べるときにやり直す
const COPY_ATTEMPTS: u32 = 3;

#[derive(Clone)]
pub struct CollectionPorts {
    pub files: Arc<dyn FileSystem>,
    pub receiver: Arc<dyn DocumentReceiver>,
    pub store: Arc<dyn CollectionStore>,
    pub notifier: Arc<dyn CollectionNotifier>,
    pub clock: Arc<dyn CollectionClock>,
}

/// 設定したフォルダーを調べて、資料を集める。
pub struct CollectionService {
    ports: CollectionPorts,
    settings: CollectionSettings,
    folders: Vec<WatchedFolder>,
    /// `path_key` ごとの資料
    sources: BTreeMap<String, SourceFile>,
    /// 空き容量を待っている資料。`path_key` ごとに持つ
    waiting_for_space: BTreeMap<String, FoundFile>,
    stopped: bool,
    /// 設定が変わったか、調べている途中で中断したので、もう一度調べる
    scan_wanted: bool,
}

impl CollectionService {
    /// 前回、渡す途中だったものを渡し直す。すべての調べ直しは `scan_all` で行う。
    pub fn open(ports: CollectionPorts) -> Self {
        let sources = ports.store.sources().into_iter().map(|s| (path_key(s.path()), s)).collect();
        let settings = ports.store.settings();
        // 一覧は設定だけが決める。2 つを保存する間に終了していたら、設定に合わせる（INV-0209-SETTINGS-OWN-LIST）
        let saved = ports.store.folders();
        let folders = settings
            .folders()
            .iter()
            .map(|path| {
                let known = saved.iter().find(|f| same_path(f.path(), path)).cloned();
                known.unwrap_or_else(|| WatchedFolder::new(path))
            })
            .collect();
        let mut service = Self {
            settings,
            folders,
            sources,
            waiting_for_space: BTreeMap::new(),
            stopped: false,
            scan_wanted: false,
            ports,
        };
        // 設定から除いた直後に終了していたら、渡せずに残った内容を渡さない（INV-0211-REMEMBER-FORGOTTEN）
        service.forget_uncovered();
        service.hand_over_again();
        service
    }

    pub fn settings(&self) -> &CollectionSettings {
        &self.settings
    }

    pub fn folders(&self) -> &[WatchedFolder] {
        &self.folders
    }

    pub fn waiting_for_space(&self) -> usize {
        self.waiting_for_space.len()
    }

    /// すぐに `scan_all` を呼んでほしいか。設定を変えたことを、調べ終わる前に画面へ出せるように分けている
    pub fn wants_scan(&self) -> bool {
        self.scan_wanted && !self.stopped
    }

    /// コピーの途中で終了したときなどに残った、どこからも使われていないコピーを削除する。
    pub fn delete_unused_copies(&self, used_by_shipping: &[PathBuf]) {
        let handing: Vec<PathBuf> =
            self.sources.values().filter_map(SourceFile::file_to_hand).map(|f| f.copy).collect();
        for copy in self.ports.files.copies() {
            if !handing.contains(&copy) && !used_by_shipping.contains(&copy) {
                self.ports.files.delete_copy(&copy);
            }
        }
    }

    // ---- 停止と再開

    pub fn stop(&mut self) {
        self.stopped = true;
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// 渡せずに残っている内容と、元の場所に無いという確認を渡す。すべて渡し終えたら真を返す。
    /// 鍵の切り替えは履歴を削除するので、残したまま進めると、二度と伝わらない（INV-0321-SWITCH-ORDER）
    pub fn hand_over_left(&mut self) -> bool {
        self.hand_over_again();
        !self.sources.values().any(is_left)
    }

    pub fn resume(&mut self) {
        self.stopped = false;
        self.scan_wanted = true;
    }

    /// 履歴を削除する。次に調べるときは、すべての資料を集め直す（POL-0206-CLEAR-HISTORY）。
    /// 失敗したら、成功するまで集め始めない。古い履歴が残ると、集め直さない資料が出る
    pub fn clear_history(&mut self) -> Result<(), String> {
        self.sources.clear();
        self.waiting_for_space.clear();
        self.ports.store.clear_sources()
    }

    /// アンインストールで、履歴と設定を削除する。
    pub fn clear_all(&mut self) -> Result<(), String> {
        self.clear_history()?;
        self.settings = CollectionSettings::default();
        self.folders.clear();
        self.ports.store.save_settings(&self.settings)?;
        self.ports.store.save_folders(&self.folders)
    }

    // ---- 設定

    pub fn add_folder(&mut self, folder: &str) -> Result<(), InvalidSetting> {
        self.settings.add_folder(folder)?;
        let path = self.settings.folders().last().cloned().unwrap_or_default();
        self.folders.push(WatchedFolder::new(&path));
        self.save_settings();
        self.save_folders();
        self.scan_wanted = true;
        Ok(())
    }

    pub fn remove_folder(&mut self, folder: &str) {
        self.settings.remove_folder(folder);
        // 重なった親のフォルダーで、まだ集める資料があることもある
        self.scan_wanted = true;
        for f in self.folders.iter_mut().filter(|f| f.path() == folder) {
            f.remove();
        }
        self.drop_removed_folders();
        self.save_settings();
        self.forget_uncovered();
    }

    pub fn add_extension(&mut self, extension: &str) -> Result<(), InvalidSetting> {
        self.settings.add_extension(extension)?;
        self.save_settings();
        self.scan_wanted = true;
        Ok(())
    }

    pub fn remove_extension(&mut self, extension: &str) {
        self.settings.remove_extension(extension);
        self.save_settings();
        self.forget_uncovered();
    }

    /// 見つからないフォルダーを、利用者が「削除・移動した」と答えた。中の資料を、元の場所に無いと伝える。
    pub fn confirm_gone(&mut self, folder: &str) {
        let accepted = self.folders.iter_mut().find(|f| f.path() == folder).is_some_and(|f| f.confirm_gone());
        if !accepted {
            return;
        }
        // 途中で終了しても、もう一度答えられるように、すべて伝えてから設定を保存する（INV-0208-COMPLETE）
        let gone: Vec<String> = self.sources.keys().filter(|p| is_inside(p, folder)).cloned().collect();
        for path in gone {
            self.disappear(&path);
        }
        self.settings.remove_folder(folder);
        self.save_settings();
        self.drop_removed_folders();
        self.forget_uncovered();
    }

    /// 見つからないフォルダーの、移動した先を選び直した。
    pub fn relocate(&mut self, folder: &str, moved_to: &str) -> Result<(), InvalidSetting> {
        // 元の場所を選び直したなら、戻ってきたものとして調べ直す
        if same_path(folder, moved_to) {
            self.scan_wanted = true;
            return Ok(());
        }
        // 先に加える。途中で終了しても、古いフォルダーが設定に残り、もう一度答えられる
        let added = self.add_folder(moved_to);
        self.confirm_gone(folder);
        added
    }

    // ---- 調べて集める

    pub fn scan_all(&mut self) {
        if self.stopped {
            return;
        }
        self.scan_wanted = false;
        // 先に渡し終えておかないと、戻ってきたファイルを、後から「無い」と伝えることがある
        self.hand_over_again();
        self.waiting_for_space.clear();
        let mut done = BTreeSet::new();
        // 重なったフォルダーの片方だけを開けないことがあるので、先に全部を調べる
        let mut listings = Vec::new();
        for folder in &self.folders {
            listings.push(self.ports.files.list(folder.path()));
        }
        let closed: Vec<String> = self
            .folders
            .iter()
            .zip(&listings)
            .filter(|(_, listing)| listing.is_err())
            .map(|(folder, _)| folder.path().to_string())
            .collect();
        for (index, listing) in listings.into_iter().enumerate() {
            if !self.scan_folder(index, listing, &closed, &mut done) {
                self.scan_wanted = true;
                break;
            }
        }
        self.save_folders();
    }

    /// 空き容量を待っている資料を、もう一度渡してみる。資料の送信が終わるごとに呼ぶ。
    pub fn collect_waiting(&mut self) {
        if self.stopped {
            return;
        }
        let mut waiting = std::mem::take(&mut self.waiting_for_space).into_iter();
        while let Some((key, file)) = waiting.next() {
            if self.ports.receiver.wants_pause() {
                self.waiting_for_space.insert(key, file);
                self.waiting_for_space.extend(waiting);
                self.scan_wanted = true;
                return;
            }
            self.collect(&file);
        }
    }

    /// 途中で中断したら偽を返す。`closed` は、開けなかったフォルダー
    fn scan_folder(
        &mut self,
        index: usize,
        listing: Result<Listing, AccessProblem>,
        closed: &[String],
        done: &mut BTreeSet<String>,
    ) -> bool {
        let folder = self.folders[index].path().to_string();
        let listing = match listing {
            Ok(listing) => listing,
            Err(problem) => {
                if self.folders[index].lose_access(problem) {
                    self.ports.notifier.notify(CollectionNotice::FolderNotFound { path: folder });
                }
                return true;
            }
        };
        self.folders[index].regain_access();
        let present: BTreeSet<String> = listing.files.iter().map(|f| path_key(&f.path)).collect();
        let gone: Vec<String> = self
            .sources
            .keys()
            .filter(|p| is_inside(p, &folder) && !present.contains(*p))
            .filter(|p| self.settings.is_target(p))
            .filter(|p| !listing.unreadable.iter().any(|u| same_path(p, u) || is_inside(p, u)))
            // 開けないフォルダーの中は、利用者が答えるまで、無いとは判断しない（INV-0203-REACHABLE）
            .filter(|p| !closed.iter().any(|f| is_inside(p, f)))
            .cloned()
            .collect();
        for path in gone {
            self.disappear(&path);
        }
        for file in &listing.files {
            if self.ports.receiver.wants_pause() {
                return false;
            }
            // 重なったフォルダーのファイルは 1 回だけ集める（INV-0202-NO-OVERLAP）
            if self.settings.is_target(&file.path) && done.insert(path_key(&file.path)) {
                self.look_at(file);
            }
        }
        true
    }

    fn look_at(&mut self, file: &FoundFile) {
        let source =
            self.sources.entry(path_key(&file.path)).or_insert_with(|| SourceFile::found(&file.path));
        let before = source.clone();
        let size = file.fingerprint.size_bytes;
        let must_hand = source.seen(file.fingerprint) && size > 0;
        let too_large = must_hand && size > CollectedFile::MAX_BYTES;
        if too_large && source.notice_too_large(file.fingerprint) {
            self.ports.notifier.notify(CollectionNotice::TooLarge { path: file.path.clone() });
        }
        if *source != before {
            let result = self.ports.store.save_source(source);
            self.logged(result);
        }
        if must_hand && !too_large {
            self.collect(file);
        }
    }

    fn collect(&mut self, file: &FoundFile) {
        let key = path_key(&file.path);
        // クラウドにだけあるファイルは、ダウンロードした分も PC の容量を使う（POL-0202-CLOUD）
        let needed = file.fingerprint.size_bytes * if file.cloud_only { 2 } else { 1 };
        if !self.ports.receiver.can_accept(needed) {
            self.waiting_for_space.insert(key, file.clone());
            return;
        }
        // 同じ内容を渡せずに残っているなら、コピーを増やさずに渡し直す
        if self.sources.get(&key).is_some_and(|s| s.is_handing(file.fingerprint)) {
            self.hand_over(&key);
            return;
        }
        for _ in 0..COPY_ATTEMPTS {
            match self.ports.files.copy(&file.path) {
                Ok((copy, fingerprint)) => {
                    if fingerprint.size_bytes == 0 || fingerprint.size_bytes > CollectedFile::MAX_BYTES {
                        self.ports.files.delete_copy(&copy);
                        return;
                    }
                    let now = self.ports.clock.now();
                    let mut replaced = None;
                    if let Some(source) = self.sources.get_mut(&key) {
                        replaced = source.file_to_hand().map(|f| f.copy);
                        source.begin_hand_over(fingerprint, copy, now);
                    }
                    self.hand_over_replacing(&key, replaced);
                    return;
                }
                Err(CopyFailure::Changed) => {}
                Err(CopyFailure::CannotOpen(reason)) => {
                    self.ports.notifier.log(&format!("資料を開けませんでした。次に調べるときにやり直します。{reason}"));
                    return;
                }
            }
        }
    }

    fn disappear(&mut self, key: &str) {
        let now = self.ports.clock.now();
        let Some(source) = self.sources.get_mut(key) else { return };
        let before = source.clone();
        if source.disappear(now) {
            self.hand_over_replacing(key, before.file_to_hand().map(|f| f.copy));
        } else if *source != before {
            let result = self.ports.store.save_source(source);
            self.logged(result);
        }
    }

    /// 前に渡せなかったコピーは、新しい状態を保存できた後に削除する。
    fn hand_over_replacing(&mut self, key: &str, replaced: Option<PathBuf>) {
        if self.hand_over(key)
            && let Some(copy) = replaced
        {
            self.ports.files.delete_copy(&copy);
        }
    }

    /// 渡す内容を保存してから渡し、保存し終えたと答えられたら、渡し終えたとする（INV-0208-COMPLETE）。
    /// 渡す内容を保存できなければ偽を返す
    fn hand_over(&mut self, key: &str) -> bool {
        let Some(source) = self.sources.get_mut(key) else { return false };
        if let Err(e) = self.ports.store.save_source(source) {
            self.ports.notifier.log(&format!("資料の収集の状態を保存できませんでした。{e}"));
            return false;
        }
        let result = match (source.file_to_hand(), source.missing_to_hand()) {
            // コピーがもう無いのは、前回渡し終えて、送信まで済んだとき
            (Some(file), _) if !self.ports.files.copy_exists(&file.copy) => Ok(()),
            (Some(file), _) => self.ports.receiver.receive_file(&file),
            (None, Some(missing)) => self.ports.receiver.receive_missing(&missing),
            (None, None) => return true,
        };
        match result {
            Ok(()) => {
                source.handed_over();
                let saved = self.ports.store.save_source(source);
                self.logged(saved);
            }
            Err(e) => self.ports.notifier.log(&format!("資料を渡せませんでした。後でやり直します。{e}")),
        }
        true
    }

    fn hand_over_again(&mut self) {
        let unfinished: Vec<String> = self
            .sources
            .iter()
            .filter(|(_, s)| is_left(s))
            .map(|(key, _)| key.clone())
            .collect();
        for path in unfinished {
            self.hand_over(&path);
        }
    }

    /// 設定に当てはまらなくなった資料を、対象から除く。元の場所に無いとは伝えない（INV-0204-REMOVE-QUIET）。
    fn forget_uncovered(&mut self) {
        let settings = &self.settings;
        let mut changed = Vec::new();
        for source in self.sources.values_mut() {
            let covered = settings.covers(source.path()) && settings.is_target(source.path());
            if !covered && source.state() != SourceState::Forgotten {
                source.forget();
                changed.push(source.clone());
            }
        }
        self.waiting_for_space.retain(|path, _| settings.covers(path) && settings.is_target(path));
        for source in &changed {
            self.logged(self.ports.store.save_source(source));
        }
    }

    fn drop_removed_folders(&mut self) {
        self.folders.retain(|f| f.state() != FolderState::Removed);
        self.save_folders();
    }

    fn save_folders(&self) {
        self.logged(self.ports.store.save_folders(&self.folders));
    }

    fn save_settings(&self) {
        self.logged(self.ports.store.save_settings(&self.settings));
    }

    fn logged(&self, result: Result<(), String>) {
        if let Err(e) = result {
            self.ports.notifier.log(&format!("資料の収集の状態を保存できませんでした。{e}"));
        }
    }
}

/// まだ渡し終えていないものがあるか。
fn is_left(source: &SourceFile) -> bool {
    source.file_to_hand().is_some() || source.missing_to_hand().is_some()
}

/// 前に調べたときから、フォルダーを開けるかどうかか、開けない理由が変わったか。
pub fn access_changed(folders: &[WatchedFolder], problem: impl Fn(&str) -> Option<AccessProblem>) -> bool {
    folders.iter().any(|f| problem(f.path()) != f.problem())
}

/// 設定の画面に示す、フォルダーの状態の説明。
pub fn folder_problem_text(folder: &WatchedFolder) -> Option<&'static str> {
    folder.problem().map(|problem| match problem {
        AccessProblem::Disconnected => "開けません。接続できるようになったら、続きを集めます",
        AccessProblem::NotFound => "見つかりません。移動か削除をしたときは、下から選んでください",
    })
}
