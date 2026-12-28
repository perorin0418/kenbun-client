use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Duration, Utc};

use super::update_service::{UpdatePorts, UpdateService, replace_program};
use crate::delivery::application::fake_world::at;
use crate::upkeep::domain::app_update::{AppUpdate, UpdateState};
use crate::upkeep::domain::app_version::AppVersion;
use crate::upkeep::domain::ports::*;

const HOUR: i64 = 3_600_000;

struct World {
    now: DateTime<Utc>,
    elapsed: i64,
    /// 配布元の最新。None なら接続できない
    latest: Option<AppVersion>,
    genuine: bool,
    downloads: Vec<AppVersion>,
    files: Vec<PathBuf>,
    update: Option<AppUpdate>,
    handed_over: bool,
    /// 更新の準備のために、記録を止めている
    stopped: bool,
    stops: u32,
    launched: Vec<PathBuf>,
    launch_fails: bool,
    /// 配布元がハッシュ値を返さない
    no_hash: bool,
    notices: Vec<UpkeepNotice>,
    // 置き換え
    program: &'static str,
    previous: Option<&'static str>,
    replace_fails: bool,
    restore_fails: bool,
    /// 新しいバージョンが、起動してからこの時間で異常終了する
    crashes_after: Option<i64>,
    started: Vec<&'static str>,
}

#[derive(Clone)]
struct Pc(Arc<Mutex<World>>);

fn v(text: &str) -> AppVersion {
    AppVersion::parse(text).unwrap()
}

impl Pc {
    fn new(latest: Option<&str>) -> Self {
        Self(Arc::new(Mutex::new(World {
            now: at("2026-01-05T09:00:00+09:00"),
            elapsed: 0,
            latest: latest.map(v),
            genuine: true,
            downloads: Vec::new(),
            files: Vec::new(),
            update: None,
            handed_over: true,
            stopped: false,
            stops: 0,
            launched: Vec::new(),
            launch_fails: false,
            no_hash: false,
            notices: Vec::new(),
            program: "前",
            previous: None,
            replace_fails: false,
            restore_fails: false,
            crashes_after: None,
            started: Vec::new(),
        })))
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.0.try_lock().expect("1 つの文の中で 2 回使っています")
    }

    fn open(&self, current: &str) -> UpdateService {
        self.open_seeing(current, Some(false))
    }

    fn open_seeing(&self, current: &str, locked: Option<bool>) -> UpdateService {
        let me = Arc::new(self.clone());
        let ports = UpdatePorts {
            store: me.clone(),
            source: me.clone(),
            sources: me.clone(),
            launcher: me.clone(),
            notifier: me.clone(),
            clock: me,
        };
        UpdateService::open(ports, v(current), locked)
    }

    fn work(&self, s: &mut UpdateService) {
        while let Some(work) = s.next_work() {
            s.finish(work.run(self));
        }
    }

    /// 1 分ずつ進める。インストーラーを起動したら真を返す
    fn pass(&self, s: &mut UpdateService, ms: i64) -> bool {
        for _ in 0..ms / 60_000 {
            {
                let mut w = self.world();
                w.elapsed += 60_000;
                w.now += Duration::minutes(1);
            }
            self.work(s);
            if s.tick() {
                return true;
            }
        }
        false
    }

    /// 画面をロックして、少し待つ
    fn lock(&self, s: &mut UpdateService) -> bool {
        s.screen_locked();
        s.tick() || s.tick()
    }

    /// 更新して、インストーラーが失敗し、前のバージョンで起動し直す
    fn fail_once(&self, mut s: UpdateService, current: &str) -> UpdateService {
        assert!(self.lock(&mut s), "更新が始まりません");
        self.world().stopped = false;
        self.open(current)
    }
}

impl ReleaseSource for Pc {
    fn latest(&self) -> Result<AppVersion, String> {
        self.world().latest.ok_or("接続できません".into())
    }
    fn download(&self, version: AppVersion) -> Result<PathBuf, String> {
        let mut w = self.world();
        let file = PathBuf::from(format!("setup-{version}.exe"));
        w.downloads.push(version);
        if w.no_hash {
            return Err("インストーラーのハッシュ値がありません".into());
        }
        w.files.push(file.clone());
        Ok(file)
    }
    fn is_genuine(&self, _installer: &Path) -> bool {
        self.world().genuine
    }
    fn delete(&self, installer: &Path) {
        self.world().files.retain(|f| f != installer);
    }
}

impl UpdateStore for Pc {
    fn update(&self) -> Option<AppUpdate> {
        self.world().update.clone()
    }
    fn save_update(&self, update: &AppUpdate) -> Result<(), String> {
        self.world().update = Some(update.clone());
        Ok(())
    }
    fn clear_update(&self) -> Result<(), String> {
        self.world().update = None;
        Ok(())
    }
}

impl SourceStop for Pc {
    fn stop(&self) {
        let mut w = self.world();
        w.stopped = true;
        w.stops += 1;
    }
    fn is_handed_over(&self) -> bool {
        self.world().handed_over
    }
    fn resume(&self) {
        self.world().stopped = false;
    }
}

impl InstallerLauncher for Pc {
    fn launch(&self, installer: &Path) -> Result<(), String> {
        let mut w = self.world();
        if w.launch_fails {
            return Err("起動できません".into());
        }
        w.launched.push(installer.into());
        Ok(())
    }
}

impl UpkeepNotifier for Pc {
    fn notify(&self, notice: UpkeepNotice) {
        self.world().notices.push(notice);
    }
    fn log(&self, _message: &str) {}
}

impl UpkeepClock for Pc {
    fn now(&self) -> DateTime<Utc> {
        self.world().now
    }
    fn elapsed_ms(&self) -> i64 {
        self.world().elapsed
    }
}

impl ProgramFiles for Pc {
    fn replace(&self) -> Result<(), String> {
        let mut w = self.world();
        if w.replace_fails {
            return Err("書き込めません".into());
        }
        w.previous = Some(w.program);
        w.program = "新";
        Ok(())
    }
    fn restore_previous(&self) -> Result<(), String> {
        let mut w = self.world();
        if w.restore_fails {
            return Err("書き込めません".into());
        }
        w.program = w.previous.take().ok_or("控えがありません")?;
        Ok(())
    }
    fn delete_previous(&self) {
        self.world().previous = None;
    }
    fn start_and_watch(&self, watch_ms: i64) -> bool {
        let mut w = self.world();
        let program = w.program;
        w.started.push(program);
        w.crashes_after.is_none_or(|ms| ms > watch_ms)
    }
    fn start_after_failure(&self) {
        let mut w = self.world();
        let program = w.program;
        w.started.push(program);
    }
}

#[test]
fn ac_0009_01_newer() {
    let pc = Pc::new(Some("v1.10.0"));
    let mut s = pc.open("v1.9.0");
    pc.work(&mut s);
    println!("実際: 取得={:?}", pc.world().downloads);
    assert_eq!(pc.world().downloads, [v("v1.10.0")]);
}

#[test]
fn ac_0009_02_older() {
    let pc = Pc::new(Some("v1.9.0"));
    let mut s = pc.open("v1.10.0");
    pc.work(&mut s);
    println!("実際: 取得={:?}", pc.world().downloads);
    assert!(pc.world().downloads.is_empty());
}

#[test]
fn ac_0009_03_unreachable() {
    let pc = Pc::new(None);
    let mut s = pc.open("v1.0.0");
    pc.work(&mut s);
    pc.world().latest = Some(v("v1.1.0"));
    pc.pass(&mut s, 23 * HOUR);
    let before = pc.world().downloads.len();
    pc.pass(&mut s, HOUR);
    let w = pc.world();
    println!("実際: 23 時間後の取得={before}、24 時間後={:?}、記録の停止={}", w.downloads, w.stops);
    assert_eq!((before, w.downloads.len(), w.stops), (0, 1, 0));
}

#[test]
fn ac_0009_04_hash_differs() {
    let pc = Pc::new(Some("v1.1.0"));
    pc.world().genuine = false;
    let mut s = pc.open("v1.0.0");
    pc.work(&mut s);
    let launched = pc.lock(&mut s);
    let w = pc.world();
    println!("実際: 起動={launched}、ファイル={:?}、通知={:?}", w.files, w.notices);
    assert!(!launched && w.files.is_empty());
    assert_eq!(w.notices, [UpkeepNotice::NotGenuine { version: v("v1.1.0") }]);
}

fn ready() -> (Pc, UpdateService) {
    let pc = Pc::new(Some("v1.1.0"));
    let mut s = pc.open("v1.0.0");
    pc.work(&mut s);
    (pc, s)
}

#[test]
fn ac_0009_05_hash_matches() {
    let (_pc, s) = ready();
    println!("実際: 状態={:?}", s.update().unwrap().state());
    assert_eq!(s.update().unwrap().state(), UpdateState::Verified);
}

#[test]
fn ac_0009_06_locked() {
    let (pc, mut s) = ready();
    pc.world().handed_over = false;
    s.screen_locked();
    let early = pc.pass(&mut s, 60_000);
    pc.world().handed_over = true;
    let launched = s.tick();
    println!("実際: 渡し終える前の起動={early}、後={launched}、停止={}", pc.world().stopped);
    assert_eq!((early, launched, pc.world().stopped), (false, true, true));
}

/// 起動したときにロックされていれば更新し、分からなければ始めない（POL-0502-QUIET-TIME）
#[test]
fn update_does_not_start_while_the_lock_is_unknown() {
    let started = [Some(true), Some(false), None].map(|locked| {
        let (pc, _) = ready();
        let mut s = pc.open_seeing("v1.0.0", locked);
        s.tick() || s.tick()
    });
    assert_eq!(started, [true, false, false]);
}

#[test]
fn ac_0009_07_not_locked_for_a_day() {
    let (pc, mut s) = ready();
    pc.pass(&mut s, 24 * HOUR);
    let (notices, stops) = {
        let w = pc.world();
        (w.notices.clone(), w.stops)
    };
    let early = pc.pass(&mut s, 9 * 60_000);
    let launched = pc.pass(&mut s, 2 * 60_000);
    println!("実際: 24 時間後の通知={notices:?}、9 分後の起動={early}、その後={launched}");
    assert_eq!(notices, [UpkeepNotice::UpdatingSoon { version: v("v1.1.0"), minutes: 10 }]);
    assert_eq!((stops, early, launched), (0, false, true));
}

#[test]
fn ac_0009_08_not_closed() {
    let (pc, mut s) = ready();
    pc.world().handed_over = false;
    s.screen_locked();
    s.tick();
    let early = pc.pass(&mut s, 60_000);
    let waiting = pc.world().stopped;
    let launched = pc.pass(&mut s, 60_000);
    let resumed = !pc.world().stopped;
    pc.pass(&mut s, 5 * 60_000);
    let w = pc.world();
    println!("実際: 1 分後の停止={waiting}、2 分後の起動={launched}・再開={resumed}、停止した回数={}", w.stops);
    assert_eq!((early, waiting, launched, resumed, w.stops), (false, true, false, true, 1));
}

#[test]
fn ac_0009_09_waits_a_day_after_giving_up() {
    let (pc, mut s) = ready();
    pc.world().handed_over = false;
    pc.pass(&mut s, 24 * HOUR + 15 * 60_000);
    let (notices, stops) = {
        let w = pc.world();
        (w.notices.len(), w.stops)
    };
    pc.pass(&mut s, 23 * HOUR);
    let w = pc.world();
    println!("実際: 予告={notices} → {}、停止={stops} → {}", w.notices.len(), w.stops);
    assert_eq!((notices, stops), (1, 1));
    assert_eq!((w.notices.len(), w.stops, w.stopped), (1, 1, false));
}

#[test]
fn ac_0009_11_installer_fails() {
    let pc = Pc::new(None);
    pc.world().replace_fails = true;
    let result = replace_program(&pc);
    println!("実際: 結果={result:?}、起動={:?}", pc.world().started);
    assert_eq!((result.is_err(), pc.world().started.clone()), (true, vec!["前"]));
    let (pc, s) = ready();
    let s = pc.fail_once(s, "v1.0.0");
    println!("実際: 状態={:?}、通知={:?}", s.update().unwrap().state(), pc.world().notices);
    assert_eq!(pc.world().notices, [UpkeepNotice::UpdateFailed { version: v("v1.1.0") }]);
    // インストーラーを起動できなければ、動いているアプリのまま記録を再開する
    let (pc, mut s) = ready();
    pc.world().launch_fails = true;
    let launched = pc.lock(&mut s);
    let w = pc.world();
    println!("実際: 起動={launched}、記録の停止={}、通知={:?}", w.stopped, w.notices);
    assert_eq!((launched, w.stopped), (false, false));
    assert_eq!(w.notices, [UpkeepNotice::UpdateFailed { version: v("v1.1.0") }]);
}

#[test]
fn something_is_started_even_if_restoring_fails() {
    let pc = Pc::new(None);
    {
        let mut w = pc.world();
        w.crashes_after = Some(1_000);
        w.restore_fails = true;
    }
    assert!(replace_program(&pc).is_err());
    assert_eq!(pc.world().started.len(), 2);
}

#[test]
fn installed_by_hand_is_not_replaced_by_older() {
    let (pc, _) = ready();
    let mut s = pc.open("v1.2.0");
    let launched = pc.lock(&mut s);
    assert!(!launched && pc.world().notices.is_empty());
    assert_eq!(s.update().unwrap().state(), UpdateState::Superseded);
}

#[test]
fn next_update_waits_until_the_last_one_is_confirmed() {
    let (pc, mut s) = ready();
    assert!(pc.lock(&mut s));
    pc.world().latest = Some(v("v1.2.0"));
    let mut s = pc.open("v1.1.0");
    pc.work(&mut s);
    assert_eq!(s.update().unwrap().state(), UpdateState::Installing);
    pc.pass(&mut s, 2 * 60_000);
    assert_eq!(pc.world().downloads.last(), Some(&v("v1.2.0")));
    assert_eq!(pc.world().notices, [UpkeepNotice::Updated { version: v("v1.1.0") }]);
}

#[test]
fn tries_again_after_a_day_in_the_same_lock() {
    let (pc, mut s) = ready();
    pc.world().handed_over = false;
    s.screen_locked();
    pc.pass(&mut s, 5 * 60_000);
    pc.world().handed_over = true;
    let early = pc.pass(&mut s, 23 * HOUR);
    let later = pc.pass(&mut s, 2 * HOUR);
    assert_eq!((early, later), (false, true));
}

#[test]
fn unlocking_stops_the_preparation() {
    let (pc, mut s) = ready();
    pc.world().handed_over = false;
    s.screen_locked();
    s.tick();
    assert!(pc.world().stopped);
    s.screen_unlocked();
    assert!(!pc.world().stopped);
    pc.world().handed_over = true;
    assert!(!s.tick());
}

#[test]
fn ac_0009_17_installer_changed_after_download_is_not_started() {
    let (pc, mut s) = ready();
    pc.world().genuine = false;
    let launched = pc.lock(&mut s);
    let w = pc.world();
    println!("実際: 起動={launched}、残ったファイル={:?}、停止した回数={}、通知={:?}", w.files, w.stops, w.notices);
    assert!(!launched && w.launched.is_empty() && w.files.is_empty());
    assert_eq!(w.stops, 0);
    assert_eq!(w.notices, [UpkeepNotice::NotGenuine { version: v("v1.1.0") }]);
}

/// 停止を待つ間に変わっても、実行する直前に気づき、記録と収集を再開する（INV-0501-HASH）
#[test]
fn ac_0009_19_installer_changed_while_preparing_is_not_started() {
    let (pc, mut s) = ready();
    s.screen_locked();
    s.tick();
    assert!(pc.world().stopped);
    pc.world().genuine = false;
    let launched = s.tick();
    let w = pc.world();
    println!("実際: 起動={launched}、残ったファイル={:?}、停止したまま={}、通知={:?}", w.files, w.stopped, w.notices);
    assert!(!launched && w.launched.is_empty() && w.files.is_empty() && !w.stopped);
    assert_eq!(w.notices, [UpkeepNotice::NotGenuine { version: v("v1.1.0") }]);
}

/// 一致しないことも失敗に数え、24 時間以上空けて 3 回でやめる（INV-0508-LIMITED-RETRY）
#[test]
fn hash_mismatch_is_retried_three_times() {
    let pc = Pc::new(Some("v1.1.0"));
    pc.world().genuine = false;
    let mut s = pc.open("v1.0.0");
    pc.pass(&mut s, 23 * HOUR);
    let first = pc.world().downloads.len();
    pc.pass(&mut s, 5 * 24 * HOUR);
    let w = pc.world();
    println!("実際: 23 時間の間の取得={first}、6 日間={}、通知={}", w.downloads.len(), w.notices.len());
    assert_eq!((first, w.downloads.len(), w.notices.len()), (1, 3, 3));
}

#[test]
fn ac_0009_18_no_hash() {
    let pc = Pc::new(Some("v1.1.0"));
    pc.world().no_hash = true;
    let mut s = pc.open("v1.0.0");
    // 3 回を超えて続いても、失敗には数えない
    pc.pass(&mut s, 23 * HOUR);
    let first = pc.world().downloads.len();
    pc.pass(&mut s, 4 * 24 * HOUR);
    let launched = pc.lock(&mut s);
    let (tries, stops, notices) = {
        let w = pc.world();
        (w.downloads.len(), w.stops, w.notices.clone())
    };
    println!("実際: 23 時間の間の取得={first}、5 日間={tries}、起動={launched}、記録の停止={stops}、通知={notices:?}");
    assert_eq!((first, tries, launched, stops), (1, 5, false, 0));
    assert!(notices.is_empty());
    pc.world().no_hash = false;
    s.screen_unlocked();
    let launched = pc.pass(&mut s, 24 * HOUR);
    println!("実際: ハッシュ値が返った後の更新={launched}");
    assert!(launched);
}

#[test]
fn ac_0009_12_runs_for_a_minute() {
    let pc = Pc::new(None);
    let result = replace_program(&pc);
    let w = pc.world();
    println!("実際: 結果={result:?}、起動={:?}、控え={:?}", w.started, w.previous);
    assert_eq!((result, w.started.clone(), w.previous), (Ok(()), vec!["新"], None));
    drop(w);
    // 画面がロックされていて記録が始まらなくても、60 秒動けば成功とする
    let (pc, mut s) = ready();
    assert!(pc.lock(&mut s));
    let mut s = pc.open("v1.1.0");
    s.screen_locked();
    let early = s.update().unwrap().state();
    pc.pass(&mut s, 60_000);
    let state = s.update().unwrap().state();
    println!("実際: 起動した直後={early:?}、60 秒後={state:?}");
    assert_eq!((early, state), (UpdateState::Installing, UpdateState::Installed));
}

#[test]
fn ac_0009_13_new_version_crashes() {
    let pc = Pc::new(None);
    pc.world().crashes_after = Some(30_000);
    let result = replace_program(&pc);
    let w = pc.world();
    println!("実際: 結果={result:?}、起動={:?}", w.started);
    assert_eq!((result.is_err(), w.started.clone(), w.program), (true, vec!["新", "前"], "前"));
    drop(w);
    let (pc, mut s) = ready();
    assert!(pc.lock(&mut s));
    let mut s = pc.open("v1.1.0");
    {
        let mut w = pc.world();
        w.elapsed += 30_000;
    }
    s.tick();
    let s = pc.open("v1.0.0"); // 30 秒で異常終了し、前のバージョンで起動した
    println!("実際: 状態={:?}、通知={:?}", s.update().unwrap().state(), pc.world().notices);
    assert_eq!(pc.world().notices, [UpkeepNotice::UpdateFailed { version: v("v1.1.0") }]);
}

/// v1.1.0 の更新が 3 回失敗した
fn failed_three_times() -> (Pc, UpdateService) {
    let (pc, mut s) = ready();
    for n in 0..3 {
        if n > 0 {
            pc.pass(&mut s, 24 * HOUR);
        }
        s = pc.fail_once(s, "v1.0.0");
    }
    (pc, s)
}

#[test]
fn ac_0009_14_three_failures() {
    let (pc, mut s) = failed_three_times();
    let before = pc.world().launched.len();
    pc.pass(&mut s, 25 * HOUR);
    let launched = pc.lock(&mut s);
    println!("実際: 起動した回数={before}、さらに 24 時間後={launched}、取得={}", pc.world().downloads.len());
    assert_eq!((before, launched, pc.world().downloads.len()), (3, false, 3));
}

#[test]
fn ac_0009_15_retry_interval() {
    let (pc, s) = ready();
    let mut s = pc.fail_once(s, "v1.0.0");
    pc.pass(&mut s, 23 * HOUR);
    let launched = pc.lock(&mut s);
    println!("実際: 23 時間後の起動={launched}");
    assert!(!launched);
}

#[test]
fn ac_0009_16_superseded() {
    let (pc, mut s) = failed_three_times();
    pc.world().latest = Some(v("v1.2.0"));
    pc.pass(&mut s, 24 * HOUR);
    println!("実際: 取得={:?}", pc.world().downloads);
    assert_eq!(pc.world().downloads.last(), Some(&v("v1.2.0")));
}

#[test]
fn versions_are_compared_as_numbers() {
    assert!(v("v1.10.0") > v("v1.9.9"));
    for bad in ["1.2.3", "v1.2", "v1.2.3.4", "v1.2.x", "v01.2.3", "v1.2.+3"] {
        assert_eq!(AppVersion::parse(bad), None, "{bad}");
    }
}
