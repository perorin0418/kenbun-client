use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Duration, Utc};

use super::collection_service::{CollectionPorts, CollectionService, access_changed, folder_problem_text};
use crate::delivery::application::fake_world::{Fake, GB, answered, at};
use crate::delivery::application::shipping_service::{LinkState, ShippingService};
use crate::delivery::domain::ports::{DeliveryNotice, UploadSubject};
use crate::gathering::domain::collected_file::CollectedFile;
use crate::gathering::domain::collection_settings::{CollectionSettings, is_inside};
use crate::gathering::domain::missing_file::MissingFile;
use crate::gathering::domain::ports::*;
use crate::gathering::domain::source_file::{Fingerprint, SourceFile};
use crate::gathering::domain::watched_folder::{AccessProblem, WatchedFolder};

const WORK: &str = r"C:\work";

#[derive(Debug, Clone)]
struct File {
    content: String,
    size: u64,
    modified_at: DateTime<Utc>,
    cloud_only: bool,
}

#[derive(Default)]
struct Disk {
    files: BTreeMap<String, File>,
    folders: BTreeSet<String>,
    disconnected: bool,
    /// 開けないファイル
    locked: BTreeSet<String>,
    /// 名前は分かるが、状態を読めないファイルと、開けないサブフォルダー
    unreadable: BTreeSet<String>,
    /// 停止か設定の変更を頼まれるまでに、調べられる残りの件数
    pause_after: Option<u32>,
    /// 次のコピーの途中で、この内容に変わる
    changes_while_copying: Option<(String, String)>,
    opened: Vec<String>,
    copies: u32,
    /// 渡すものを保存した直後に異常終了し、渡せない
    crash_before_hand_over: bool,
    /// この件数の「無い」を渡した後に、異常終了する
    crash_after_missing: Option<u32>,
    /// 渡した直後に異常終了し、渡し終えたことを保存できない
    crash_after_hand_over: bool,
    /// 履歴を削除できない
    clear_fails: bool,
    settings: CollectionSettings,
    watched: Vec<WatchedFolder>,
    sources: BTreeMap<String, SourceFile>,
    notices: Vec<CollectionNotice>,
}

/// 資料の収集と、送信と保管を、模擬サーバーにつないだ PC。
#[derive(Clone)]
struct Pc {
    fake: Fake,
    disk: Arc<Mutex<Disk>>,
    shipping: Arc<Mutex<ShippingService>>,
}

impl Pc {
    fn new() -> Self {
        let fake = Fake::new();
        let shipping = Arc::new(Mutex::new(fake.open()));
        let pc = Self { fake, disk: Arc::default(), shipping };
        pc.disk().folders.insert(WORK.into());
        pc
    }

    fn disk(&self) -> MutexGuard<'_, Disk> {
        self.disk.lock().unwrap()
    }

    fn shipping(&self) -> MutexGuard<'_, ShippingService> {
        self.shipping.lock().unwrap()
    }

    fn open(&self) -> CollectionService {
        let me = Arc::new(self.clone());
        CollectionService::open(CollectionPorts {
            files: me.clone(),
            receiver: me.clone(),
            store: me.clone(),
            notifier: me.clone(),
            clock: me,
        })
    }

    /// アプリを起動し直す
    fn reboot(&self) -> CollectionService {
        *self.shipping() = ShippingService::open(self.fake.ports(), LinkState::Online);
        let mut service = self.open();
        service.scan_all();
        service
    }

    fn write(&self, path: &str, content: &str) {
        self.put(path, content, content.len() as u64, false);
    }

    fn put(&self, path: &str, content: &str, size: u64, cloud_only: bool) {
        self.fake.pass(1_000);
        let modified_at = self.fake.world().now;
        self.disk().files.insert(path.into(), File { content: content.into(), size, modified_at, cloud_only });
    }

    fn delete(&self, path: &str) {
        self.disk().files.remove(path);
    }

    /// フォルダーの名前を変える
    fn rename(&self, from: &str, to: &str) {
        let mut disk = self.disk();
        disk.folders.remove(from);
        disk.folders.insert(to.into());
        let files = std::mem::take(&mut disk.files);
        disk.files = files.into_iter().map(|(p, f)| (p.replacen(from, to, 1), f)).collect();
    }

    fn send(&self) {
        let mut shipping = self.shipping();
        self.fake.pump(&mut shipping);
    }

    /// C:\work を設定し、書いたファイルを集めて送る
    fn collected(&self, files: &[(&str, &str)]) -> CollectionService {
        for (path, content) in files {
            self.write(path, content);
        }
        let mut service = self.open();
        service.add_folder(WORK).unwrap();
        service.scan_all();
        self.send();
        service
    }

    fn sync(&self, service: &mut CollectionService) {
        self.fake.pass(1_000);
        service.scan_all();
        self.send();
    }

    /// サーバーが受け取った資料（絶対パスと内容）
    fn received(&self) -> Vec<(String, String)> {
        self.fake
            .world()
            .received
            .iter()
            .filter_map(|r| match &r.request.subject {
                UploadSubject::Document { source_path, .. } => Some((source_path.clone(), r.content.clone())),
                UploadSubject::Recording { .. } => None,
            })
            .collect()
    }

    fn missing(&self) -> Vec<String> {
        self.fake.world().missing.iter().map(|(p, _)| p.clone()).collect()
    }
}

fn pair(path: &str, content: &str) -> (String, String) {
    (path.into(), content.into())
}

impl FileSystem for Pc {
    fn list(&self, folder: &str) -> Result<Listing, AccessProblem> {
        let disk = self.disk();
        if disk.disconnected {
            return Err(AccessProblem::Disconnected);
        }
        if !disk.folders.iter().any(|f| f == folder) {
            return Err(AccessProblem::NotFound);
        }
        let files = disk
            .files
            .iter()
            .filter(|(p, _)| is_inside(p, folder))
            .filter(|(p, _)| !disk.unreadable.iter().any(|u| *p == u || is_inside(p, u)))
            .map(|(p, f)| FoundFile {
                path: p.clone(),
                fingerprint: Fingerprint { size_bytes: f.size, modified_at: f.modified_at },
                cloud_only: f.cloud_only,
            })
            .collect();
        Ok(Listing { files, unreadable: disk.unreadable.iter().cloned().collect() })
    }

    fn copy(&self, path: &str) -> Result<(PathBuf, Fingerprint), CopyFailure> {
        let changed = self.disk().changes_while_copying.take();
        self.disk().opened.push(path.into());
        if let Some((path, content)) = changed {
            self.write(&path, &content);
            return Err(CopyFailure::Changed);
        }
        let mut disk = self.disk();
        if disk.locked.contains(path) {
            return Err(CopyFailure::CannotOpen("使用中です".into()));
        }
        let file = disk.files.get(path).cloned().ok_or(CopyFailure::CannotOpen("ありません".into()))?;
        disk.copies += 1;
        let copy = PathBuf::from(format!("copy-{}", disk.copies));
        self.fake.world().contents.insert(copy.clone(), (file.size, file.content));
        Ok((copy, Fingerprint { size_bytes: file.size, modified_at: file.modified_at }))
    }

    fn copy_exists(&self, copy: &Path) -> bool {
        self.fake.world().contents.contains_key(copy)
    }

    fn copies(&self) -> Vec<PathBuf> {
        self.fake.world().contents.keys().filter(|p| p.to_str().unwrap().starts_with("copy-")).cloned().collect()
    }

    fn delete_copy(&self, copy: &Path) {
        self.fake.world().contents.remove(copy);
    }
}

impl DocumentReceiver for Pc {
    fn wants_pause(&self) -> bool {
        let mut disk = self.disk();
        match &mut disk.pause_after {
            Some(0) => true,
            Some(left) => {
                *left -= 1;
                false
            }
            None => false,
        }
    }
    fn can_accept(&self, size_bytes: u64) -> bool {
        self.shipping().can_accept_document(size_bytes)
    }
    fn receive_file(&self, file: &CollectedFile) -> Result<(), String> {
        if self.disk().crash_before_hand_over {
            return Err("渡す前に終了しました".into());
        }
        self.shipping().accept_document(file)
    }
    fn receive_missing(&self, file: &MissingFile) -> Result<(), String> {
        if self.disk().crash_after_missing == Some(0) {
            panic!("途中で終了しました");
        }
        if let Some(left) = &mut self.disk().crash_after_missing {
            *left -= 1;
        }
        if self.disk().crash_before_hand_over {
            return Err("渡す前に終了しました".into());
        }
        self.shipping().accept_missing(file)
    }
}

impl CollectionStore for Pc {
    fn settings(&self) -> CollectionSettings {
        self.disk().settings.clone()
    }
    fn save_settings(&self, settings: &CollectionSettings) -> Result<(), String> {
        self.disk().settings = settings.clone();
        Ok(())
    }
    fn folders(&self) -> Vec<WatchedFolder> {
        self.disk().watched.clone()
    }
    fn save_folders(&self, folders: &[WatchedFolder]) -> Result<(), String> {
        self.disk().watched = folders.to_vec();
        Ok(())
    }
    fn sources(&self) -> Vec<SourceFile> {
        self.disk().sources.values().cloned().collect()
    }
    fn save_source(&self, source: &SourceFile) -> Result<(), String> {
        let mut disk = self.disk();
        let handing = source.file_to_hand().is_some() || source.missing_to_hand().is_some();
        if disk.crash_after_hand_over && !handing && disk.sources.contains_key(source.path()) {
            return Err("保存する前に終了しました".into());
        }
        disk.sources.insert(source.path().into(), source.clone());
        Ok(())
    }
    fn clear_sources(&self) -> Result<(), String> {
        if self.disk().clear_fails {
            return Err("使用中です".into());
        }
        self.disk().sources.clear();
        Ok(())
    }
}

impl CollectionNotifier for Pc {
    fn notify(&self, notice: CollectionNotice) {
        self.disk().notices.push(notice);
    }
    fn log(&self, _message: &str) {}
}

impl CollectionClock for Pc {
    fn now(&self) -> DateTime<Utc> {
        self.fake.world().now
    }
}

const A: &str = r"C:\work\a.txt";

#[test]
fn ac_0003_01_existing_files() {
    let pc = Pc::new();
    pc.collected(&[(A, "a"), (r"C:\work\sub\b.XLSX", "b"), (r"C:\work\c.png", "c")]);
    println!("実際: 集めた資料={:?}", pc.received());
    assert_eq!(pc.received(), [pair(A, "a"), pair(r"C:\work\sub\b.XLSX", "b")]);
}

#[test]
fn ac_0003_02_overlapping_folders() {
    let pc = Pc::new();
    pc.disk().folders.insert(r"C:\work\sub".into());
    let mut s = pc.collected(&[(r"C:\work\sub\b.txt", "b")]);
    s.add_folder(r"C:\work\sub").unwrap();
    s.scan_all();
    pc.send();
    println!("実際: 集めた資料={:?}", pc.received());
    assert_eq!(pc.received().len(), 1);
}

#[test]
fn ac_0003_03_added_extension() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(r"C:\work\d.pdf", "d")]);
    let before = pc.received().len();
    s.add_extension(".PDF").unwrap();
    assert!(s.wants_scan());
    s.scan_all();
    pc.send();
    println!("実際: 加える前={before}、加えた後={:?}", pc.received());
    assert_eq!((before, pc.received()), (0, vec![pair(r"C:\work\d.pdf", "d")]));
}

/// 初期値の 7 種類と、拡張子を除いたとき（INV-0201-DEFAULT-EXT・INV-0204-REMOVE-QUIET）
#[test]
fn ac_0003_35_removed_extension() {
    let pc = Pc::new();
    let names = ["a.txt", "b.md", "c.csv", "d.xlsx", "e.xlsm", "f.docx", "g.pptx", "h.pdf", "i"];
    let files: Vec<_> = names.iter().map(|n| (format!(r"C:\work\{n}"), "x")).collect();
    let mut s = pc.collected(&files.iter().map(|(p, c)| (p.as_str(), *c)).collect::<Vec<_>>());
    assert_eq!(pc.received().len(), 7);
    s.remove_extension("txt");
    pc.write(A, "変えた後");
    pc.sync(&mut s);
    pc.delete(A);
    pc.sync(&mut s);
    println!("実際: 初期値で集めた数=7、除いた後に送られた資料の合計={}、無いという通知={}", pc.received().len(), pc.missing().len());
    assert_eq!((pc.received().len(), pc.missing().len()), (7, 0));
}

#[test]
fn ac_0003_04_office_temporary() {
    let pc = Pc::new();
    pc.collected(&[(r"C:\work\~$report.docx", "x")]);
    println!("実際: 集めた資料={:?}", pc.received());
    assert!(pc.received().is_empty());
}

#[test]
fn ac_0003_05_updated_file() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "前")]);
    pc.write(A, "後");
    let modified = pc.disk().files[A].modified_at;
    pc.sync(&mut s);
    let last = pc.fake.world().received.last().cloned().unwrap();
    println!("実際: {last:?}");
    let UploadSubject::Document { source_path, modified_at, .. } = last.request.subject else { panic!() };
    assert_eq!((last.content.as_str(), source_path.as_str(), modified_at), ("後", A, modified));
}

#[test]
fn ac_0003_06_changed_while_copying() {
    let pc = Pc::new();
    let path = r"C:\work\a.xlsx";
    pc.disk().changes_while_copying = Some((path.into(), "変わった後".into()));
    pc.collected(&[(path, "途中")]);
    println!("実際: {:?}", pc.received());
    assert_eq!(pc.received(), [pair(path, "変わった後")]);
}

#[test]
fn ac_0003_07_crash_before_handing_over() {
    crash_while_handing_over(|disk, crashes| disk.crash_before_hand_over = crashes);
}

#[test]
fn ac_0003_07_crash_after_handing_over() {
    crash_while_handing_over(|disk, crashes| disk.crash_after_hand_over = crashes);
}

fn crash_while_handing_over(set: fn(&mut Disk, bool)) {
    let pc = Pc::new();
    let b = r"C:\work\b.txt";
    let mut s = pc.collected(&[(b, "b")]);
    pc.write(A, "a");
    pc.delete(b);
    set(&mut pc.disk(), true);
    s.scan_all();
    drop(s);
    set(&mut pc.disk(), false);
    let _s = pc.reboot();
    pc.send();
    println!("実際: 資料={:?}、無くなったもの={:?}", pc.received(), pc.missing());
    assert_eq!(pc.received(), [pair(b, "b"), pair(A, "a")]);
    assert_eq!(pc.missing(), [b]);
}

#[test]
fn ac_0003_08_changed_while_stopped() {
    let pc = Pc::new();
    drop(pc.collected(&[(A, "前")]));
    pc.write(A, "後");
    let _s = pc.reboot();
    pc.send();
    println!("実際: {:?}", pc.received());
    assert_eq!(pc.received()[1..], [pair(A, "後")]);
}

#[test]
fn ac_0003_09_empty_file() {
    let pc = Pc::new();
    pc.collected(&[(r"C:\work\e.txt", "")]);
    println!("実際: {:?}", pc.received());
    assert!(pc.received().is_empty());
}

#[test]
fn ac_0003_10_too_large() {
    let pc = Pc::new();
    let path = r"C:\work\f.csv";
    pc.put(path, "大きい", 5_000_000_001, false);
    let mut s = pc.collected(&[]);
    pc.sync(&mut s);
    println!("実際: 資料={:?}、通知={:?}", pc.received(), pc.disk().notices);
    assert!(pc.received().is_empty());
    assert_eq!(pc.disk().notices, [CollectionNotice::TooLarge { path: path.into() }]);
}

#[test]
fn ac_0003_11_only_latest_is_sent() {
    let pc = Pc::new();
    pc.fake.world().offline = true;
    let mut s = pc.collected(&[(A, "1")]);
    for content in ["2", "3", "4"] {
        pc.write(A, content);
        s.scan_all();
    }
    pc.fake.world().offline = false;
    pc.fake.pass(600_000);
    pc.send();
    println!("実際: {:?}", pc.received());
    assert_eq!(pc.received(), [pair(A, "4")]);
}

#[test]
fn ac_0003_12_new_upload_id_for_new_content() {
    let pc = Pc::new();
    pc.write(A, "前");
    let mut s = pc.open();
    s.add_folder(WORK).unwrap();
    s.scan_all();
    let jobs = pc.shipping().next_jobs();
    pc.write(A, "後");
    s.scan_all(); // 送信の途中で、新しい内容を受け取った
    pc.fake.world().offline = true;
    pc.fake.run(&mut pc.shipping(), jobs);
    pc.fake.world().offline = false;
    pc.fake.pass(600_000);
    pc.send();
    let starts = pc.fake.starts();
    println!("実際: 送った upload_id={starts:?}、資料={:?}", pc.received());
    assert_eq!((starts.len(), starts[0].0 == starts[1].0), (2, false));
    assert_eq!(pc.received(), [pair(A, "後")]);
}

#[test]
fn ac_0003_13_deleted() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    pc.delete(A);
    pc.sync(&mut s);
    pc.sync(&mut s);
    println!("実際: {:?}", pc.missing());
    assert_eq!(pc.missing(), [A]);
}

#[test]
fn ac_0003_14_changed_then_deleted() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    pc.write(A, "変えた後");
    pc.disk().locked.insert(A.into());
    pc.sync(&mut s);
    pc.delete(A);
    pc.sync(&mut s);
    println!("実際: 資料={:?}、無くなったもの={:?}", pc.received(), pc.missing());
    assert_eq!((pc.received().len(), pc.missing()), (1, vec![A.to_string()]));
}

#[test]
fn ac_0003_15_disconnected() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    pc.disk().disconnected = true;
    pc.sync(&mut s);
    let text = folder_problem_text(&s.folders()[0]);
    println!("実際: 無くなったもの={:?}、表示={text:?}、通知={:?}", pc.missing(), pc.disk().notices);
    assert!(pc.missing().is_empty() && pc.disk().notices.is_empty());
    assert!(text.unwrap().starts_with("開けません"));
}

#[test]
fn ac_0003_16_removed_from_settings() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    s.remove_folder(WORK);
    pc.sync(&mut s);
    println!("実際: 無くなったもの={:?}、フォルダー={}", pc.missing(), s.folders().len());
    assert_eq!((pc.missing().len(), s.folders().len()), (0, 0));
}

#[test]
fn ac_0003_17_returned() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    let file = pc.disk().files[A].clone();
    pc.delete(A);
    pc.sync(&mut s);
    pc.disk().files.insert(A.into(), file);
    pc.sync(&mut s);
    let starts = pc.fake.starts();
    println!("実際: 資料={:?}、upload_id={starts:?}", pc.received());
    assert_eq!(pc.received().len(), 2);
    assert_ne!(starts[0].0, starts[1].0);
}

#[test]
fn ac_0003_18_deleted_while_offline() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    pc.fake.world().offline = true;
    pc.fake.pass(1_000);
    pc.delete(A);
    s.scan_all();
    let confirmed = pc.fake.world().now;
    pc.send();
    pc.fake.pass(3_600_000);
    pc.fake.world().offline = false;
    pc.send();
    println!("実際: {:?}、確認した日時={confirmed}", pc.fake.world().missing);
    assert_eq!(pc.fake.world().missing, [(A.to_string(), confirmed)]);
}

#[test]
fn ac_0003_19_added_again() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    s.remove_folder(WORK);
    pc.delete(A);
    pc.sync(&mut s);
    let before = pc.missing().len();
    s.add_folder(WORK).unwrap();
    s.scan_all();
    pc.send();
    println!("実際: 除いている間={before}、再び設定した後={:?}", pc.missing());
    assert_eq!((before, pc.missing()), (0, vec![A.to_string()]));
}

#[test]
fn ac_0003_37_same_content_is_not_sent_again() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    s.remove_folder(WORK);
    pc.sync(&mut s);
    s.add_folder(WORK).unwrap();
    pc.sync(&mut s);
    println!("実際: 資料={:?}、無くなったもの={:?}", pc.received(), pc.missing());
    assert_eq!((pc.received().len(), pc.missing().len()), (1, 0));
}

#[test]
fn ac_0003_38_changed_while_removed() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "前")]);
    s.remove_folder(WORK);
    pc.write(A, "変えた後");
    pc.sync(&mut s);
    let before = pc.received().len();
    s.add_folder(WORK).unwrap();
    pc.sync(&mut s);
    println!("実際: 除いている間={before} 件、再び設定した後={:?}", pc.received());
    assert_eq!((before, pc.received()), (1, vec![pair(A, "前"), pair(A, "変えた後")]));
}

/// 元の場所に無いと伝えた資料は、設定から除いて戻しても、もう一度伝えない（INV-0211-REMEMBER-FORGOTTEN）
#[test]
fn missing_is_told_once_even_if_the_folder_is_added_again() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    pc.delete(A);
    pc.sync(&mut s);
    s.remove_folder(WORK);
    s.add_folder(WORK).unwrap();
    pc.sync(&mut s);
    assert_eq!(pc.missing(), [A]);
}

#[test]
fn ac_0003_39_disconnected_folder_does_not_accept_the_answer() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    pc.disk().disconnected = true;
    pc.sync(&mut s);
    s.confirm_gone(WORK);
    pc.sync(&mut s);
    println!("実際: 無くなったもの={:?}、フォルダー={}", pc.missing(), s.folders().len());
    assert_eq!((pc.missing().len(), s.folders().len()), (0, 1));
}

/// 渡せずに残った資料は、設定から除くか、元の場所から無くなったら、後から送らない
#[test]
fn unsent_document_is_dropped_when_it_is_no_longer_collected() {
    for is_removed in [true, false] {
        let pc = Pc::new();
        pc.disk().crash_before_hand_over = true;
        let mut s = pc.collected(&[(A, "a")]);
        if is_removed { s.remove_folder(WORK) } else { pc.delete(A) }
        s.scan_all();
        pc.disk().crash_before_hand_over = false;
        pc.sync(&mut s);
        assert_eq!((pc.received().len(), pc.missing().len()), (0, 0), "設定から除いた={is_removed}");
        // 残ったコピーは、次に起動したときに消える
        s.delete_unused_copies(&pc.shipping().document_copies());
        assert_eq!(FileSystem::copies(&pc).len(), 0);
    }
}

/// 設定から除いて、設定だけを保存したところで終了しても、除いた資料は送らない
#[test]
fn removed_document_is_not_sent_after_a_crash() {
    let pc = Pc::new();
    pc.disk().crash_before_hand_over = true;
    drop(pc.collected(&[(A, "a")]));
    pc.disk().crash_before_hand_over = false;
    pc.disk().settings.remove_folder(WORK);
    let _s = pc.reboot();
    pc.send();
    assert_eq!(pc.received().len(), 0);
}

#[test]
fn ac_0003_40_returned_after_the_answer() {
    let (pc, mut s) = folder_gone();
    s.confirm_gone(WORK);
    pc.sync(&mut s);
    pc.rename(r"C:\moved", WORK);
    s.add_folder(WORK).unwrap();
    pc.sync(&mut s);
    let ids: BTreeSet<_> = pc.fake.starts().into_iter().map(|(id, _)| id).collect();
    println!("実際: 無くなったもの={}、資料={}、upload_id の数={}", pc.missing().len(), pc.received().len(), ids.len());
    assert_eq!((pc.missing().len(), pc.received().len(), ids.len()), (3, 6, 6));
}

/// 履歴を削除できなければ、成功するまで失敗と答える。成功したら、すべて集め直す（POL-0206-CLEAR-HISTORY）
#[test]
fn history_deletion_can_fail_and_be_tried_again() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    pc.disk().clear_fails = true;
    assert!(s.clear_history().is_err() && s.clear_all().is_err());
    pc.disk().clear_fails = false;
    s.clear_history().unwrap();
    pc.sync(&mut s);
    assert_eq!(pc.received().len(), 2);
}

/// 送信済みの資料が 3 件あるフォルダーの名前が変わった
fn folder_gone() -> (Pc, CollectionService) {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a"), (r"C:\work\b.txt", "b"), (r"C:\work\c.txt", "c")]);
    pc.rename(WORK, r"C:\moved");
    pc.sync(&mut s);
    pc.sync(&mut s);
    (pc, s)
}

#[test]
fn ac_0003_20_folder_not_found_waits() {
    let (pc, s) = folder_gone();
    let text = folder_problem_text(&s.folders()[0]);
    println!("実際: 通知={:?}、表示={text:?}、無くなったもの={:?}", pc.disk().notices, pc.missing());
    assert_eq!(pc.disk().notices, [CollectionNotice::FolderNotFound { path: WORK.into() }]);
    assert!(text.unwrap().starts_with("見つかりません"));
    assert!(pc.missing().is_empty());
}

#[test]
fn ac_0003_21_confirmed_gone() {
    let (pc, mut s) = folder_gone();
    s.confirm_gone(WORK);
    pc.sync(&mut s);
    println!("実際: 無くなったもの={:?}、フォルダー={}", pc.missing(), s.folders().len());
    assert_eq!(pc.missing(), [A, r"C:\work\b.txt", r"C:\work\c.txt"]);
    assert_eq!((s.folders().len(), s.settings().folders().len()), (0, 0));
}

#[test]
fn ac_0003_22_relocated() {
    let (pc, mut s) = folder_gone();
    s.relocate(WORK, r"C:\moved").unwrap();
    pc.sync(&mut s);
    let ids: BTreeSet<_> = pc.fake.starts().into_iter().map(|(id, _)| id).collect();
    println!("実際: 無くなったもの={:?}、資料={:?}、upload_id の数={}", pc.missing(), pc.received(), ids.len());
    assert_eq!(pc.missing(), [A, r"C:\work\b.txt", r"C:\work\c.txt"]);
    assert_eq!(
        pc.received()[3..],
        [pair(r"C:\moved\a.txt", "a"), pair(r"C:\moved\b.txt", "b"), pair(r"C:\moved\c.txt", "c")]
    );
    assert_eq!(ids.len(), 6);
}

/// 元の場所に戻してから同じ場所を選び直しても、設定から除かず、無いとも伝えない
#[test]
fn relocating_to_the_same_place_keeps_the_folder() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    s.relocate(WORK, r"C:\WORK\").unwrap();
    pc.sync(&mut s);
    assert_eq!((s.folders().len(), pc.received().len(), pc.missing().len()), (1, 1, 0));
}

#[test]
fn ac_0003_23_renamed_back() {
    let (pc, mut s) = folder_gone();
    pc.rename(r"C:\moved", WORK);
    pc.sync(&mut s);
    println!("実際: 表示={:?}、資料={}", folder_problem_text(&s.folders()[0]), pc.received().len());
    assert_eq!((folder_problem_text(&s.folders()[0]), pc.received().len()), (None, 3));
}

#[test]
fn ac_0003_24_clock_goes_back() {
    let pc = Pc::new();
    pc.write(A, "前");
    pc.fake.world().now = at("2026-01-05T10:00:00.000+09:00");
    let mut s = pc.open();
    s.add_folder(WORK).unwrap();
    s.scan_all();
    pc.send();
    pc.fake.world().now = at("2026-01-05T09:00:00+09:00");
    pc.write(A, "後");
    pc.sync(&mut s);
    let last = pc.fake.world().received.last().cloned().unwrap();
    println!("実際: {:?}", last.request.subject);
    let UploadSubject::Document { observed_at, .. } = last.request.subject else { panic!() };
    assert_eq!((last.content.as_str(), observed_at), ("後", at("2026-01-05T10:00:00.001+09:00")));
}

#[test]
fn ac_0003_25_cloud_file() {
    let pc = Pc::new();
    let path = r"C:\work\g.docx";
    pc.fake.world().other_used = 900 * GB;
    pc.put(path, "g", 1_048_576, true);
    pc.collected(&[]);
    println!("実際: 開いた={:?}、資料={:?}", pc.disk().opened, pc.received());
    assert_eq!(pc.received(), [pair(path, "g")]);
}

#[test]
fn ac_0003_26_cloud_file_cannot_open() {
    let pc = Pc::new();
    let path = r"C:\work\g.docx";
    pc.put(path, "g", 1_048_576, true);
    pc.disk().locked.insert(path.into());
    let mut s = pc.collected(&[(A, "a")]);
    let first = pc.received();
    pc.disk().locked.clear();
    pc.sync(&mut s);
    println!("実際: 1 回目={first:?}、次={:?}", pc.received());
    assert_eq!(first, [pair(A, "a")]);
    assert_eq!(pc.received()[1..], [pair(path, "g")]);
}

#[test]
fn ac_0003_27_cloud_file_waits_for_space() {
    let pc = Pc::new();
    pc.fake.world().other_used = 1_000 * GB - (6 * GB + GB / 2);
    pc.put(r"C:\work\h.pptx", "h", GB, true);
    let s = pc.collected(&[]);
    println!("実際: 開いた={:?}、待っている資料={}", pc.disk().opened, s.waiting_for_space());
    assert_eq!((pc.disk().opened.len(), s.waiting_for_space()), (0, 1));
}

#[test]
fn ac_0003_28_recordings_first() {
    let pc = Pc::new();
    pc.fake.world().offline = true;
    for n in 0..100 {
        pc.write(&format!(r"C:\work\{n:03}.txt"), "x");
    }
    let mut s = pc.open();
    s.add_folder(WORK).unwrap();
    s.scan_all();
    for id in ["v1", "v2"] {
        pc.shipping().accept_recording(&pc.fake.video(id, "2026-01-05T09:00:00+09:00")).unwrap();
    }
    pc.fake.world().offline = false;
    let mut most_documents = 0;
    let mut order = Vec::new();
    loop {
        let jobs = pc.shipping().next_jobs();
        if jobs.is_empty() {
            break;
        }
        let documents = jobs.iter().filter(|j| format!("{:?}", j.key).starts_with("Document")).count();
        most_documents = most_documents.max(documents);
        order.extend(jobs.iter().map(|j| format!("{:?}", j.key).chars().take(9).collect::<String>()));
        pc.fake.run(&mut pc.shipping(), jobs);
    }
    println!("実際: 始めた順の先頭={:?}、同時に送った資料の最大={most_documents}、資料={}", &order[..3], pc.received().len());
    assert!(order[0].starts_with("Recording") && order[1].starts_with("Recording"));
    assert_eq!((most_documents, pc.received().len()), (1, 100));
}

#[test]
fn ac_0003_29_recording_starts_during_document() {
    let pc = Pc::new();
    pc.write(A, "大きな資料");
    let mut s = pc.open();
    s.add_folder(WORK).unwrap();
    s.scan_all();
    let document = pc.shipping().next_jobs(); // 送信中のまま、終わらない
    pc.shipping().accept_recording(&pc.fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    let recording = pc.shipping().next_jobs();
    println!("実際: 先に始めた={:?}、続けて始めた={:?}", document[0].key, recording[0].key);
    assert_eq!((document.len(), recording.len()), (1, 1));
}

#[test]
fn ac_0003_30_task_change_is_not_blocked() {
    use crate::delivery::domain::ports::KenbunServer;
    let pc = Pc::new();
    pc.shipping().accept_recording(&pc.fake.video("v", "2026-01-05T09:00:00+09:00")).unwrap();
    let recording = pc.shipping().next_jobs(); // 送信中のまま、終わらない
    let mut results = pc.fake.open_results();
    let now = pc.fake.world().now;
    let day = "2026-01-05".parse().unwrap();
    let change = crate::retrospect::domain::task_item::TaskItem::add("t".into(), "見積もり", "", day, now);
    results.change(change.unwrap()).unwrap();
    for change in results.next_changes() {
        let answer = pc.fake.put_task(&change);
        results.finish_change(&change, answer);
    }
    println!("実際: 送信中の録画={}、反映した変更={}", recording.len(), pc.fake.world().applied.len());
    assert_eq!((recording.len(), pc.fake.world().applied.len()), (1, 1));
}

#[test]
fn ac_0003_31_one_copy_at_a_time() {
    let pc = Pc::new();
    pc.fake.world().other_used = 980 * GB;
    for name in ["a", "b", "c"] {
        pc.put(&format!(r"C:\work\{name}.txt"), name, GB, false);
    }
    let mut s = pc.open();
    s.add_folder(WORK).unwrap();
    s.scan_all();
    let mut waiting = vec![s.waiting_for_space()];
    for _ in 0..2 {
        pc.send();
        s.collect_waiting();
        waiting.push(s.waiting_for_space());
    }
    pc.send();
    println!("実際: 待っている資料の数={waiting:?}、資料={}", pc.received().len());
    assert_eq!((waiting, pc.received().len()), (vec![2, 1, 0], 3));
}

#[test]
fn ac_0003_32_refused_when_nearly_full() {
    let pc = Pc::new();
    pc.fake.world().other_used = 1_000 * GB - (5 * GB + GB / 2);
    pc.put(A, "a", GB, false);
    let s = pc.collected(&[]);
    println!("実際: 資料={}、待っている資料={}", pc.received().len(), s.waiting_for_space());
    assert_eq!((pc.received().len(), s.waiting_for_space()), (0, 1));
}

#[test]
fn ac_0003_33_document_refused() {
    let pc = Pc::new();
    pc.fake.world().failures.entry("start").or_default().push_back(answered(413, "too_large"));
    pc.collected(&[(A, "a")]);
    let w = pc.fake.world();
    println!("実際: コピー={}、通知={:?}", w.contents.len(), w.notices);
    assert_eq!(w.contents.len(), 0);
    assert!(matches!(&w.notices[..], [DeliveryNotice::DocumentRejected { source_path, reason }]
        if source_path == A && reason.contains("上限")));
}

#[test]
fn ac_0003_34_report_refused() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    pc.fake.world().failures.entry("missing").or_default().push_back(answered(400, "invalid_request"));
    pc.delete(A);
    pc.sync(&mut s);
    pc.fake.pass(Duration::hours(1).num_milliseconds());
    pc.sync(&mut s);
    let w = pc.fake.world();
    let calls = w.calls.iter().filter(|c| c.0 == "missing").count();
    println!("実際: 伝えた回数={calls}、通知={:?}", w.notices);
    assert_eq!(calls, 1);
    assert!(matches!(&w.notices[..], [DeliveryNotice::MissingReportRejected { source_path, .. }] if source_path == A));
}

/// 状態を読めなかったファイルと、開けなかったサブフォルダーの中のファイルは、無くなったと伝えない（INV-0203-REACHABLE）
#[test]
fn unreadable_files_are_not_reported_as_missing() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a"), (r"C:\work\sub\b.txt", "b"), (r"C:\work\c.txt", "c")]);
    pc.disk().unreadable = [r"C:\WORK\a.txt".to_string(), r"C:\work\sub".to_string()].into();
    pc.delete(r"C:\work\c.txt");
    pc.sync(&mut s);
    pc.disk().unreadable.clear();
    pc.sync(&mut s);
    println!("実際: 無くなったもの={:?}、資料={}", pc.missing(), pc.received().len());
    assert_eq!((pc.missing(), pc.received().len()), (vec![r"C:\work\c.txt".to_string()], 3));
}

/// 設定の書き方によって、同じファイルのパスの大文字と小文字が違っても、1 つの資料として扱う
#[test]
fn ac_0003_36_paths_that_differ_only_in_case_are_the_same_file() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    let file = pc.disk().files.remove(A).unwrap();
    pc.disk().files.insert(r"C:\Work\A.txt".into(), file);
    pc.sync(&mut s);
    assert_eq!((pc.received().len(), pc.missing().len()), (1, 0));
    pc.disk().files.remove(r"C:\Work\A.txt");
    pc.sync(&mut s);
    println!("実際: 送った数={}、無いと伝えたパス={:?}", pc.received().len(), pc.missing());
    assert_eq!(pc.received().len(), 1);
    assert_eq!(pc.missing(), [A]);
}

/// 停止か設定の変更を頼まれたら途中で中断し、後で残りを集める。空き容量を待っているとは示さない
#[test]
fn scan_can_be_interrupted() {
    let pc = Pc::new();
    let mut s = pc.collected(&[]);
    for name in ["a", "b", "c"] {
        pc.write(&format!(r"C:\work\{name}.txt"), name);
    }
    pc.disk().pause_after = Some(1);
    pc.sync(&mut s);
    assert_eq!((pc.received().len(), s.waiting_for_space(), s.wants_scan()), (1, 0, true));
    s.stop();
    assert!(!s.wants_scan());
    pc.disk().pause_after = None;
    s.resume();
    assert!(s.wants_scan());
    pc.sync(&mut s);
    assert_eq!((pc.received().len(), pc.missing().len(), s.wants_scan()), (3, 0, false));
}

/// 鍵の切り替えは、停止し終えたと答えた後に履歴を削除する
#[test]
fn ac_0004_30_stop_waits_until_all_is_handed_over() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    pc.disk().crash_before_hand_over = true;
    pc.delete(A);
    pc.sync(&mut s);
    s.stop();
    let before = (s.hand_over_left(), pc.missing().len());
    pc.disk().crash_before_hand_over = false;
    let is_handed_over = s.hand_over_left();
    pc.send();
    let after = (is_handed_over, pc.missing().len());
    println!("実際: 渡せない間（渡し終えたか・サーバーに伝えた数）={before:?}、渡せるようになった後={after:?}");
    assert_eq!((before, after), ((false, 0), (true, 1)));
}

/// 渡せないうちに元に戻ったファイルを、後から「無い」と伝えたままにしない（INV-0208-COMPLETE）
#[test]
fn failed_missing_report_is_handed_over_before_the_next_scan() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a")]);
    let file = pc.disk().files[A].clone();
    pc.disk().crash_before_hand_over = true;
    pc.delete(A);
    pc.sync(&mut s);
    pc.disk().crash_before_hand_over = false;
    pc.disk().files.insert(A.into(), file);
    pc.sync(&mut s);
    // 無くなったと伝えた後に、もう一度送る
    assert_eq!((pc.missing().len(), pc.received().len()), (1, 2));
    drop(s);
    let _s = pc.reboot();
    pc.send();
    assert_eq!((pc.missing().len(), pc.received().len()), (1, 2));
}

#[test]
fn unused_copies_are_deleted_at_startup() {
    let pc = Pc::new();
    pc.fake.world().offline = true;
    let mut s = pc.collected(&[(A, "送信待ち")]);
    pc.write(r"C:\work\b.txt", "渡す途中");
    pc.disk().crash_before_hand_over = true;
    s.scan_all();
    pc.fake.world().contents.insert("copy-broken".into(), (1, "途中".into()));
    let used = pc.shipping().document_copies();
    s.delete_unused_copies(&used);
    let mut left: Vec<_> = pc.fake.world().contents.values().map(|(_, c)| c.clone()).collect();
    left.sort();
    assert_eq!(left, ["渡す途中", "送信待ち"]);
}

#[test]
fn access_change_is_noticed_both_ways() {
    let pc = Pc::new();
    let mut s = pc.collected(&[]);
    let disconnected = Some(AccessProblem::Disconnected);
    assert!(!access_changed(s.folders(), |_| None) && access_changed(s.folders(), |_| disconnected));
    pc.disk().disconnected = true;
    s.scan_all();
    assert!(access_changed(s.folders(), |_| None) && !access_changed(s.folders(), |_| disconnected));
    // 接続は戻ったのに、フォルダーが無い
    assert!(access_changed(s.folders(), |_| Some(AccessProblem::NotFound)));
}

/// 最初の収集が終わる前に終了しても、追加したフォルダーは残る（INV-0209-SETTINGS-OWN-LIST）
#[test]
fn folder_added_just_before_quitting_is_collected() {
    let pc = Pc::new();
    pc.write(A, "a");
    pc.open().add_folder(WORK).unwrap();
    // 設定だけを保存したところで終了した場合
    pc.disk().watched.clear();
    let s = pc.reboot();
    pc.send();
    assert_eq!((s.folders().len(), pc.received()), (1, vec![pair(A, "a")]));
}

/// 「削除・移動した」と答えて、伝えている途中で終了しても、もう一度答えればすべて伝わる（AC-0003-21）
#[test]
fn answer_can_be_given_again_after_a_crash() {
    let pc = Pc::new();
    let mut s = pc.collected(&[(A, "a"), (r"C:\work\b.txt", "b"), (r"C:\work\c.txt", "c")]);
    pc.rename(WORK, r"C:\moved");
    pc.sync(&mut s);
    pc.disk().crash_after_missing = Some(1);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.confirm_gone(WORK))).unwrap_err();
    pc.disk().crash_after_missing = None;
    let mut s = pc.reboot();
    assert_eq!(s.folders()[0].problem(), Some(AccessProblem::NotFound));
    s.confirm_gone(WORK);
    pc.send();
    let mut missing = pc.missing();
    missing.sort();
    println!("実際: 伝わった資料={missing:?}");
    assert_eq!(missing, [A, r"C:\work\b.txt", r"C:\work\c.txt"]);
    assert!(s.folders().is_empty());
}

/// 移動した先を選び直している途中で終了しても、もう一度選べば、すべて伝わり、新しい場所も集まる（AC-0003-22）
#[test]
fn relocation_can_be_done_again_after_a_crash() {
    let (pc, mut s) = folder_gone();
    pc.disk().crash_after_missing = Some(1);
    let moved = r"C:\moved";
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.relocate(WORK, moved))).unwrap_err();
    pc.disk().crash_after_missing = None;
    let mut s = pc.reboot();
    assert_eq!(s.folders().len(), 2);
    let _ = s.relocate(WORK, moved);
    pc.sync(&mut s);
    let mut missing = pc.missing();
    missing.sort();
    assert_eq!(missing, [A, r"C:\work\b.txt", r"C:\work\c.txt"]);
    assert_eq!((s.folders().len(), pc.received().len()), (1, 6));
}

/// 親も設定していても、見つからない子の中の資料は、答えるまで「無い」と伝えない（INV-0203-REACHABLE）
#[test]
fn missing_child_folder_waits_for_the_answer() {
    let pc = Pc::new();
    let sub = r"C:\work\sub";
    pc.disk().folders.insert(sub.into());
    let mut s = pc.collected(&[(A, "a"), (r"C:\work\sub\b.txt", "b")]);
    s.add_folder(sub).unwrap();
    pc.sync(&mut s);
    pc.rename(sub, r"C:\work\renamed");
    pc.sync(&mut s);
    assert_eq!(pc.missing(), Vec::<String>::new());
    assert_eq!(pc.disk().notices, [CollectionNotice::FolderNotFound { path: sub.into() }]);
    s.confirm_gone(sub);
    pc.send();
    assert_eq!(pc.missing(), [r"C:\work\sub\b.txt"]);
}

/// 渡せない状態が続いても、コピーは増えない
#[test]
fn copies_do_not_pile_up_while_handing_over_fails() {
    let pc = Pc::new();
    pc.disk().crash_before_hand_over = true;
    pc.write(A, "a");
    let mut s = pc.open();
    s.add_folder(WORK).unwrap();
    for _ in 0..3 {
        s.scan_all();
    }
    assert_eq!(FileSystem::copies(&pc).len(), 1);
    pc.write(A, "変えた後");
    s.scan_all();
    assert_eq!(FileSystem::copies(&pc).len(), 1);
    pc.disk().crash_before_hand_over = false;
    pc.sync(&mut s);
    assert_eq!(pc.received(), [pair(A, "変えた後")]);
}

/// 空き容量が戻ってまとめて集める間も、停止の依頼に従う
#[test]
fn collecting_waiting_documents_can_be_paused() {
    let pc = Pc::new();
    pc.fake.world().other_used = 994 * GB;
    for name in ["a", "b", "c"] {
        pc.put(&format!(r"C:\work\{name}.txt"), name, 2 * GB, false);
    }
    let mut s = pc.open();
    s.add_folder(WORK).unwrap();
    s.scan_all();
    let waiting = s.waiting_for_space();
    pc.fake.world().other_used = 0;
    pc.disk().pause_after = Some(1);
    s.collect_waiting();
    assert_eq!((waiting, s.waiting_for_space(), s.wants_scan()), (3, 2, true));
}
