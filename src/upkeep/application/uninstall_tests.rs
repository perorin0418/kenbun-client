use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};

use super::uninstall::{Choice, begin, decide, finish};
use crate::upkeep::domain::installation::Remaining;
use crate::upkeep::domain::ports::{UninstallFinish, UninstallSteps, UpkeepClock};

/// アンインストールの仕上げを頼まれた PC。`broken` の手順は失敗する
#[derive(Default)]
struct Disk {
    broken: Option<&'static str>,
    /// 保存先を消せるようになるまでの回数
    busy: Cell<u32>,
    done: RefCell<Vec<&'static str>>,
}

impl Disk {
    fn act(&self, name: &'static str) -> Result<(), String> {
        if self.broken == Some(name) {
            return Err("使用中です".into());
        }
        self.done.borrow_mut().push(name);
        Ok(())
    }
}

impl UninstallFinish for Disk {
    fn delete_data_folder(&self) -> Result<(), String> {
        if self.busy.get() > 0 {
            self.busy.set(self.busy.get() - 1);
            return Err("使用中です".into());
        }
        self.act("保存先")
    }
    fn retire_program(&self) -> Result<PathBuf, String> {
        self.act("実行ファイル").map(|()| "removed.exe".into())
    }
    fn restore_program(&self, _retired: &Path) {
        self.done.borrow_mut().push("実行ファイルを戻す");
    }
    fn unregister(&self) -> Result<(), String> {
        self.act("登録")
    }
    fn wait(&self, _ms: i64) {}
}

/// 途中で失敗したら、Windows の設定からもう一度行えるように、登録と実行ファイルを残す（REQ-0010-02）
#[test]
fn failed_uninstall_can_be_done_again() {
    for (broken, expected) in [
        ("保存先", vec![]),
        ("実行ファイル", vec!["保存先"]),
        ("登録", vec!["保存先", "実行ファイル", "実行ファイルを戻す"]),
    ] {
        let disk = Disk { broken: Some(broken), ..Disk::default() };
        let error = finish(&disk, Choice::Delete).unwrap_err();
        println!("実際: {broken}の失敗：行ったこと={:?}、説明={error}", disk.done.borrow());
        assert_eq!(*disk.done.borrow(), expected);
        assert!(error.contains("もう一度、アンインストールしてください"));
    }
}

#[test]
fn data_folder_is_kept_or_retried() {
    let disk = Disk { busy: Cell::new(3), ..Disk::default() };
    finish(&disk, Choice::Delete).unwrap();
    assert_eq!(*disk.done.borrow(), ["保存先", "実行ファイル", "登録"]);
    let kept = Disk::default();
    finish(&kept, Choice::Keep).unwrap();
    assert_eq!(*kept.done.borrow(), ["実行ファイル", "登録"]);
}
/// 残りの無いアプリ。`broken` の削除は失敗する
struct Data {
    broken: &'static str,
    done: Mutex<Vec<&'static str>>,
}

impl Data {
    fn act(&self, name: &'static str) -> Result<(), String> {
        if self.broken == name {
            return Err("使用中です".into());
        }
        self.done.lock().unwrap().push(name);
        Ok(())
    }
}

impl UninstallSteps for Data {
    fn stop_sources(&self) {}
    fn is_handed_over(&self) -> bool {
        true
    }
    fn resume_sources(&self) {
        self.done.lock().unwrap().push("再開");
    }
    fn advance(&self) {}
    fn is_communicating(&self) -> bool {
        false
    }
    fn is_online(&self) -> bool {
        true
    }
    fn waiting_to_send(&self) -> usize {
        0
    }
    fn remaining(&self) -> Remaining {
        Remaining::default()
    }
    fn delete_shipments(&self, _keep_unsent: bool) -> Result<(), String> {
        self.act("送るもの")
    }
    fn delete_results(&self, _keep_changes: bool) -> Result<(), String> {
        self.act("結果")
    }
    fn delete_collection(&self) -> Result<(), String> {
        self.act("収集")
    }
    fn delete_recording_settings(&self) -> Result<(), String> {
        self.act("記録の設定")
    }
    fn delete_connection(&self, _keep_device_id: bool) -> Result<(), String> {
        self.act("接続")
    }
    fn delete_work_folders(&self) -> Result<(), String> {
        self.act("作業用")
    }
    fn delete_update(&self) -> Result<(), String> {
        self.act("更新")
    }
    fn wait(&self, _ms: i64) {}
}

struct Still;

impl UpkeepClock for Still {
    fn now(&self) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH
    }
    fn elapsed_ms(&self) -> i64 {
        0
    }
}

/// データの削除の途中で失敗したら、記録を再開せず、後の削除にも進まずに、もう一度行うよう案内する
#[test]
fn failed_deletion_is_explained() {
    let order = ["送るもの", "結果", "収集", "記録の設定", "接続", "作業用", "更新"];
    for (index, broken) in order.into_iter().enumerate() {
        for choice in [None, Some(Choice::Keep), Some(Choice::Delete)] {
            let data = Data { broken, done: Mutex::default() };
            let error = match choice {
                None => begin(&data, &Still).unwrap_err(),
                Some(choice) => decide(&data, &Still, choice).unwrap_err(),
            };
            assert_eq!(*data.done.lock().unwrap(), order[..index]);
            assert!(error.contains("もう一度、アンインストールしてください"));
        }
    }
}
