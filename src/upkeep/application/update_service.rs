use std::path::PathBuf;
use std::sync::Arc;

use chrono::Duration;

use crate::upkeep::domain::app_update::{AppUpdate, UpdateState};
use crate::upkeep::domain::app_version::AppVersion;
use crate::upkeep::domain::ports::{
    InstallerLauncher, ProgramFiles, SourceStop, ReleaseSource, UpdateStore, UpkeepClock, UpkeepNotice,
    UpkeepNotifier,
};

const CHECK_INTERVAL_MS: i64 = 24 * 3_600_000;
const PREPARE_LIMIT_MS: i64 = 120_000;
const WARNING_MINUTES: i64 = 10;
/// 起動してからこの長さを動けば、更新は成功とする
const WATCH_MS: i64 = 60_000;

#[derive(Clone)]
pub struct UpdatePorts {
    pub store: Arc<dyn UpdateStore>,
    pub source: Arc<dyn ReleaseSource>,
    pub sources: Arc<dyn SourceStop>,
    pub launcher: Arc<dyn InstallerLauncher>,
    pub notifier: Arc<dyn UpkeepNotifier>,
    pub clock: Arc<dyn UpkeepClock>,
}

/// 時間のかかる処理。別のスレッドで `run` を呼び、結果を `finish` に渡す。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateWork {
    Check,
    Download(AppVersion),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    Latest(Result<AppVersion, String>),
    /// ハッシュ値が一致しなかったファイルは、削除してある
    Downloaded { result: Result<PathBuf, String>, genuine: bool },
}

impl UpdateWork {
    pub fn run(&self, source: &dyn ReleaseSource) -> UpdateOutcome {
        match self {
            Self::Check => UpdateOutcome::Latest(source.latest()),
            Self::Download(version) => {
                let result = source.download(*version);
                let genuine = result.as_ref().is_ok_and(|file| source.is_genuine(file));
                if let (Ok(file), false) = (&result, genuine) {
                    source.delete(file);
                }
                UpdateOutcome::Downloaded { result, genuine }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Idle,
    /// 予告を通知した。この経過時間になったら準備を始める
    Warned { start_at: i64 },
    /// 記録と資料の収集に停止を頼んだ。この経過時間になったら見送る
    Preparing { give_up_at: i64, in_lock: bool },
}

/// 新しいバージョンを調べて取得し、作業の邪魔にならないときに入れる。
pub struct UpdateService {
    ports: UpdatePorts,
    current: AppVersion,
    update: Option<AppUpdate>,
    checked_at: Option<i64>,
    working: bool,
    /// 取得に失敗した。次に調べた後に、もう一度取得する
    download_failed: bool,
    started_at: i64,
    locked: bool,
    /// このロックの間に、1 回見送った
    gave_up_in_this_lock: bool,
    step: Step,
}

impl UpdateService {
    /// `locked` は、起動したときに画面がロックされているか。
    /// `locked` は、調べられなければ None。画面を使っているかもしれないので、ロック中とはみなさない（POL-0502-QUIET-TIME）
    pub fn open(ports: UpdatePorts, current: AppVersion, locked: Option<bool>) -> Self {
        let mut service = Self {
            update: ports.store.update(),
            ports,
            current,
            checked_at: None,
            working: false,
            download_failed: false,
            started_at: 0,
            locked: locked == Some(true),
            gave_up_in_this_lock: false,
            step: Step::Idle,
        };
        service.started_at = service.ports.clock.elapsed_ms();
        service.after_restart();
        service
    }

    fn installing(&mut self) -> Option<&mut AppUpdate> {
        self.update.as_mut().filter(|u| u.state() == UpdateState::Installing)
    }

    /// インストーラーが起動した後に、前のバージョンで起動したら、更新は失敗している。
    fn after_restart(&mut self) {
        let (now, current) = (self.ports.clock.now(), self.current);
        let Some(update) = &mut self.update else { return };
        let version = update.version();
        if update.state() == UpdateState::Installing && version != current {
            update.roll_back(now);
            if version > current {
                self.ports.notifier.notify(UpkeepNotice::UpdateFailed { version });
            }
        }
        // 利用者が新しいバージョンを入れた後に、前に取得した古いバージョンへ戻さない（INV-0502-NEWER）
        if version <= current {
            update.supersede();
        }
        self.save();
    }

    /// アンインストールのとき。入れる途中の更新を忘れる
    pub fn forget(&mut self) -> Result<(), String> {
        self.update = None;
        self.ports.store.clear_update()
    }

    /// 新しいバージョンが 60 秒動いたら、更新は成功とする。記録が始まったかは条件にしない。
    fn confirm_success(&mut self, elapsed: i64) {
        if elapsed - self.started_at < WATCH_MS {
            return;
        }
        let Some(update) = self.installing() else { return };
        update.complete();
        let version = update.version();
        self.save();
        self.ports.notifier.notify(UpkeepNotice::Updated { version });
    }

    pub fn update(&self) -> Option<&AppUpdate> {
        self.update.as_ref()
    }

    pub fn screen_locked(&mut self) {
        self.locked = true;
        self.gave_up_in_this_lock = false;
    }

    /// ロックの間に終えるつもりの準備は、作業の邪魔をしないようにやめる（POL-0502-QUIET-TIME）
    pub fn screen_unlocked(&mut self) {
        self.locked = false;
        if matches!(self.step, Step::Preparing { in_lock: true, .. }) {
            self.stop_waiting();
        }
    }

    /// 次に行う、時間のかかる処理。1 つずつ行う
    pub fn next_work(&mut self) -> Option<UpdateWork> {
        // 成功したかを確認し終えるまで、次の更新を始めない
        if self.working || self.installing().is_some() {
            return None;
        }
        let elapsed = self.ports.clock.elapsed_ms();
        let work = if self.checked_at.is_none_or(|at| elapsed - at >= CHECK_INTERVAL_MS) {
            self.checked_at = Some(elapsed);
            self.download_failed = false;
            UpdateWork::Check
        } else if self.download_failed {
            return None;
        } else {
            let now = self.ports.clock.now();
            let update = self.update.as_mut()?;
            update.retry(now);
            if update.state() != UpdateState::Available {
                return None;
            }
            UpdateWork::Download(update.version())
        };
        self.working = true;
        Some(work)
    }

    pub fn finish(&mut self, outcome: UpdateOutcome) {
        self.working = false;
        let now = self.ports.clock.now();
        match outcome {
            UpdateOutcome::Latest(Ok(version)) => {
                let handled = |u: &AppUpdate| u.state() != UpdateState::Superseded && version <= u.version();
                if self.update.as_ref().is_some_and(handled) {
                    return;
                }
                let Some(found) = AppUpdate::found(version, self.current, now) else { return };
                self.stop_waiting();
                if let Some(old) = &mut self.update {
                    old.supersede();
                }
                self.update = Some(found);
                self.save();
            }
            UpdateOutcome::Latest(Err(e)) => {
                self.ports.notifier.log(&format!("新しいバージョンを調べられませんでした。{e}"));
            }
            UpdateOutcome::Downloaded { result: Ok(file), genuine } => {
                let Some(update) = &mut self.update else { return };
                update.download(file);
                if genuine {
                    update.verify();
                } else {
                    update.refuse(now);
                    let version = update.version();
                    self.ports.notifier.notify(UpkeepNotice::NotGenuine { version });
                }
                self.save();
            }
            UpdateOutcome::Downloaded { result: Err(e), .. } => {
                self.ports.notifier.log(&format!("新しいバージョンを取得できませんでした。{e}"));
                self.download_failed = true;
            }
        }
    }

    /// 短い間隔で呼ぶ。インストーラーを起動したら真を返すので、アプリは終了する。
    pub fn tick(&mut self) -> bool {
        let elapsed = self.ports.clock.elapsed_ms();
        self.confirm_success(elapsed);
        let Some(update) = self.update.as_ref().filter(|u| u.state() == UpdateState::Verified) else {
            return false;
        };
        let waited = update.waited_after_postponing(self.ports.clock.now());
        let quiet = self.locked && (!self.gave_up_in_this_lock || waited);
        match self.step {
            Step::Idle if quiet => self.prepare(elapsed),
            Step::Idle if !self.locked && self.ports.clock.now() >= update.due_without_lock() => {
                let version = update.version();
                self.ports.notifier.notify(UpkeepNotice::UpdatingSoon { version, minutes: WARNING_MINUTES });
                let wait = Duration::minutes(WARNING_MINUTES).num_milliseconds();
                self.step = Step::Warned { start_at: elapsed + wait };
            }
            Step::Warned { start_at } if quiet || elapsed >= start_at => self.prepare(elapsed),
            Step::Preparing { .. } if self.ports.sources.is_handed_over() => return self.launch(),
            Step::Preparing { give_up_at, .. } if elapsed >= give_up_at => self.give_up(),
            _ => {}
        }
        false
    }

    fn prepare(&mut self, elapsed: i64) {
        // 入れられないもののために、記録と収集を停止しない（INV-0501-HASH）
        if self.genuine_installer().is_none() {
            return;
        }
        self.ports.sources.stop();
        self.step = Step::Preparing { give_up_at: elapsed + PREPARE_LIMIT_MS, in_lock: self.locked };
    }

    fn give_up(&mut self) {
        let now = self.ports.clock.now();
        self.stop_waiting();
        self.gave_up_in_this_lock = true;
        if let Some(update) = &mut self.update {
            update.postpone(now);
        }
        self.save();
    }

    fn stop_waiting(&mut self) {
        if let Step::Preparing { .. } = std::mem::replace(&mut self.step, Step::Idle) {
            self.ports.sources.resume();
        }
    }

    /// 取得してから時間がたっているので、もう一度照合する。一致しなければ削除して通知し、更新をやめる。
    fn genuine_installer(&mut self) -> Option<PathBuf> {
        let update = self.update.as_mut()?;
        let installer = update.installer()?.clone();
        if self.ports.source.is_genuine(&installer) {
            return Some(installer);
        }
        let version = update.version();
        self.ports.source.delete(&installer);
        update.refuse(self.ports.clock.now());
        self.save();
        self.stop_waiting();
        self.ports.notifier.notify(UpkeepNotice::NotGenuine { version });
        None
    }

    fn launch(&mut self) -> bool {
        let Some(installer) = self.genuine_installer() else { return false };
        let Some(update) = &mut self.update else { return false };
        let version = update.version();
        update.install();
        self.save();
        let launched = self.ports.launcher.launch(&installer);
        if let Err(e) = &launched {
            let now = self.ports.clock.now();
            if let Some(update) = &mut self.update {
                update.roll_back(now);
            }
            self.save();
            self.stop_waiting();
            self.ports.notifier.log(&format!("インストーラーを起動できませんでした。{e}"));
            self.ports.notifier.notify(UpkeepNotice::UpdateFailed { version });
        }
        launched.is_ok()
    }

    fn save(&self) {
        if let Some(Err(e)) = self.update.as_ref().map(|u| self.ports.store.save_update(u)) {
            self.ports.notifier.log(&format!("更新の状態を保存できませんでした。{e}"));
        }
    }
}

/// インストーラーの中で行う置き換え。新しいバージョンが動かなければ、前のバージョンに戻す（INV-0504-KEEP-OLD）。
///
/// 前のアプリはもう終了しているので、どこで失敗しても、残っている実行ファイルを必ず起動する。
pub fn replace_program(files: &dyn ProgramFiles) -> Result<(), String> {
    let result = files.replace().and_then(|()| {
        if files.start_and_watch(WATCH_MS) {
            return Ok(());
        }
        let failed = "新しいバージョンが動きませんでした".to_string();
        files.restore_previous().map_err(|e| format!("{failed}。前のバージョンにも戻せませんでした。{e}"))?;
        Err(failed)
    });
    if result.is_err() {
        files.start_after_failure();
    } else {
        files.delete_previous();
    }
    result
}

/// 新しくインストールする。自動起動とアンインストールの登録は、実行ファイルを置けた後に行う（INV-0506-AUTOSTART）。
pub fn install_program(
    files: &dyn ProgramFiles,
    register: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    files.replace()?;
    files.delete_previous();
    register()
}
