use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, NaiveDate, Utc};

use super::adapters::{Handover, Library, Notices};
use super::parts::{AppParts, DataFolder, PcClock};
use super::stop_requests::StopRequests;
use crate::delivery::application::connection_service::{
    Candidate, ConnectionPorts, ConnectionService, Registration, SwitchProgress, check_status,
};
use crate::delivery::application::delivery_schedule::DeliverySchedule;
use crate::delivery::application::result_service::{ResultPorts, ResultService};
use crate::delivery::application::shipping_service::{
    LinkState, ShippingPorts, ShippingService, ShippingStatus,
};
use crate::delivery::domain::day_summary::DaySummary;
use crate::delivery::application::search;
use crate::delivery::domain::ports::KenbunServer;
use crate::delivery::domain::search_result::{SearchError, SearchResult};
use crate::delivery::domain::server_connection::ServerConnection;
use crate::delivery::domain::task::Task;
use crate::delivery::infrastructure::delivery_store::DeliveryStore;
use crate::delivery::infrastructure::shipment_disk::ShipmentDisk;
use crate::gathering::application::collection_service::{CollectionPorts, CollectionService, access_changed};
use crate::gathering::application::scan_schedule::ScanSchedule;
use crate::gathering::domain::collection_settings::CollectionSettings;
use crate::gathering::domain::watched_folder::{FolderState, WatchedFolder};
use crate::gathering::infrastructure::collection_store::CollectionFile;
use crate::gathering::infrastructure::folder_disk::{self, FolderDisk};
use crate::gathering::infrastructure::folder_watcher::FolderWatcher;
use crate::platform::log;
use crate::recording::application::recording_service::{RecordingPorts, RecordingService, StartupConditions};
use crate::recording::domain::recording_state::RecordingState;
use crate::recording::infrastructure::segment_disk::SegmentDisk;
use crate::delivery::domain::task_change_queue::RejectedChange;
use crate::retrospect::domain::ports::{RecordingLibrary, ResultDesk, WallClock};
use crate::retrospect::domain::search_query::SearchQuery;
use crate::retrospect::domain::task_change::TaskChange;
use crate::upkeep::application::update_service::{UpdatePorts, UpdateService};
use crate::upkeep::domain::app_version::AppVersion;
use crate::upkeep::domain::ports::SourceStop;
use crate::upkeep::infrastructure::update_file::UpdateFile;

pub type Shared<T> = Arc<Mutex<T>>;

/// 別のスレッドが異常終了しても、保存した内容は壊れていないので、そのまま続ける
pub fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 起動したときの PC の状態と、起動のしかた。
#[derive(Debug, Clone, Copy)]
pub struct Startup {
    /// 調べられなければ None
    pub screen_locked: Option<bool>,
    /// アンインストールのために起動した。記録と収集を始めない
    pub for_uninstall: bool,
}

impl Default for Startup {
    fn default() -> Self {
        Self { screen_locked: Some(false), for_uninstall: false }
    }
}

/// 設定の画面からの、資料の収集への指示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectionCommand {
    AddFolder(String),
    RemoveFolder(String),
    ConfirmGone(String),
    Relocate { from: String, to: String },
    AddExtension(String),
    RemoveExtension(String),
}

/// 画面に示す状態。画面が、記録や送信の処理を待たずに読めるようにする。
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub recording: RecordingState,
    pub shipping: ShippingStatus,
    pub connection: ServerConnection,
    pub settings: CollectionSettings,
    pub folders: Vec<WatchedFolder>,
    pub documents_waiting_for_space: usize,
    pub switch: Option<SwitchProgress>,
}

/// 動いているアプリ。`workers` のスレッドが、`run_…` を短い間隔で呼ぶ。
pub struct App {
    pub(super) parts: AppParts,
    pub(super) folder: DataFolder,
    pub(super) stops: Arc<StopRequests>,
    pub(super) recording: Mutex<RecordingService>,
    pub(super) segments: SegmentDisk,
    pub(super) shipping: Shared<ShippingService>,
    pub(super) results: Mutex<ResultService>,
    pub(super) connection: Mutex<ConnectionService>,
    pub(super) collection: Mutex<CollectionService>,
    pub(super) update: Mutex<UpdateService>,
    watcher: Mutex<FolderWatcher>,
    commands: Shared<Vec<CollectionCommand>>,
    wanted_days: Mutex<Option<(NaiveDate, NaiveDate)>>,
    schedule: Mutex<DeliverySchedule>,
    scans: Mutex<ScanSchedule>,
    snapshot: Mutex<Snapshot>,
    /// 実行中の通信の数
    in_flight: AtomicUsize,
    document_finished: AtomicBool,
    /// フォルダーを開けるかを確認している
    checking_access: AtomicBool,
    /// フォルダーを開けるかどうかが変わった
    access_changed: AtomicBool,
    /// 終了を頼まれた
    closing: AtomicBool,
}

impl App {
    pub fn open(parts: AppParts, folder: DataFolder, startup: Startup) -> Result<Arc<Self>, String> {
        let notices = Arc::new(Notices(parts.toaster.clone()));
        let clock = Arc::new(parts.clock.clone());
        let stops = Arc::new(StopRequests::default());
        if startup.for_uninstall {
            SourceStop::stop(&*stops);
        }
        let store = Arc::new(DeliveryStore::open(&folder.state("delivery"))?);
        let mut connection = ConnectionService::open(ConnectionPorts {
            store: store.clone(),
            vault: parts.vault.clone(),
            gateway: parts.gateway.clone(),
            sources: stops.clone(),
            stopwatch: clock.clone(),
            notifier: notices.clone(),
        });
        let files = Arc::new(ShipmentDisk::new(folder.root()));
        let ports = ShippingPorts {
            store: store.clone(),
            files: files.clone(),
            stopwatch: clock.clone(),
            notifier: notices.clone(),
        };
        let mut shipping = ShippingService::open(ports, connection.initial_link());
        shipping.clean_up();
        let storage = shipping.storage_level();
        let shipping = Arc::new(Mutex::new(shipping));
        let mut results =
            ResultService::open(ResultPorts { store, stopwatch: clock.clone(), notifier: notices.clone() });
        connection.clear_previous_device(&mut results);
        if !startup.for_uninstall {
            connection.notify_if_unregistered();
        }
        let commands = Shared::default();
        let handover = Arc::new(Handover {
            shipping: shipping.clone(),
            files,
            stops: stops.clone(),
            commands: commands.clone(),
        });
        let collection = CollectionService::open(CollectionPorts {
            files: Arc::new(FolderDisk::new(&folder.copies()).map_err(|e| e.to_string())?),
            receiver: handover.clone(),
            store: Arc::new(CollectionFile::open(&folder.state("gathering"))?),
            notifier: notices.clone(),
            clock: clock.clone(),
        });
        collection.delete_unused_copies(&locked(&shipping).document_copies());
        let update = UpdateService::open(
            UpdatePorts {
                store: Arc::new(UpdateFile::open(&folder.state("upkeep"))?),
                source: parts.releases.clone(),
                sources: stops.clone(),
                launcher: parts.launcher.clone(),
                notifier: notices.clone(),
                clock: clock.clone(),
            },
            AppVersion::current(),
            startup.screen_locked,
        );
        let segments =
            SegmentDisk::open(&folder.recordings(), &folder.state("recording"), parts.encoder.clone())?;
        // アンインストールのときは、停止した状態で始めて、書きかけのファイルだけを閉じる
        let recording = RecordingService::start(
            RecordingPorts {
                clock,
                devices: parts.devices.clone(),
                store: Arc::new(segments.clone()),
                receiver: handover,
                settings: Arc::new(segments.clone()),
                notifier: notices,
            },
            StartupConditions {
                screen_locked: startup.screen_locked,
                preparing_upkeep: startup.for_uninstall,
                storage,
            },
        );
        let snapshot = Snapshot {
            recording: recording.state(),
            shipping: locked(&shipping).status(),
            connection: connection.connection().clone(),
            settings: collection.settings().clone(),
            folders: collection.folders().to_vec(),
            documents_waiting_for_space: 0,
            switch: None,
        };
        let watcher = FolderWatcher::new(folder.root());
        Ok(Arc::new(Self {
            parts,
            folder,
            stops,
            recording: Mutex::new(recording),
            segments,
            shipping,
            results: Mutex::new(results),
            connection: Mutex::new(connection),
            collection: Mutex::new(collection),
            update: Mutex::new(update),
            watcher: Mutex::new(watcher),
            commands,
            wanted_days: Mutex::default(),
            schedule: Mutex::default(),
            scans: Mutex::default(),
            snapshot: Mutex::new(snapshot),
            in_flight: AtomicUsize::new(0),
            document_finished: AtomicBool::new(false),
            checking_access: AtomicBool::new(false),
            access_changed: AtomicBool::new(false),
            closing: AtomicBool::new(false),
        }))
    }

    pub fn clock(&self) -> &PcClock {
        &self.parts.clock
    }

    pub fn wall_clock(&self) -> Arc<dyn WallClock> {
        Arc::new(self.parts.clock.clone())
    }

    pub fn folder(&self) -> &DataFolder {
        &self.folder
    }

    pub fn snapshot(&self) -> Snapshot {
        locked(&self.snapshot).clone()
    }

    pub fn library(&self) -> Arc<dyn RecordingLibrary> {
        Arc::new(Library(self.shipping.clone()))
    }

    // ---- 記録

    pub fn run_recording(&self) {
        let state = {
            let mut recording = locked(&self.recording);
            self.stops.apply_to_recording(&mut recording);
            recording.tick();
            recording.state()
        };
        locked(&self.snapshot).recording = state;
    }

    /// 一時停止・再開・画面のロック・スリープなど。
    pub fn with_recording<T>(&self, operation: impl FnOnce(&mut RecordingService) -> T) -> T {
        let (value, state) = {
            let mut recording = locked(&self.recording);
            let value = operation(&mut recording);
            (value, recording.state())
        };
        locked(&self.snapshot).recording = state;
        value
    }

    // ---- 送信と保管

    /// 送信を始め、接続と空き容量を調べる。通信は、別のスレッドで行う。
    pub fn run_delivery(self: &Arc<Self>) {
        let elapsed = self.clock().elapsed_ms();
        self.advance_switch();
        let is_clean_up_due = locked(&self.schedule).begin_clean_up(elapsed);
        if is_clean_up_due {
            self.clean_up();
        }
        if let Some((server, generation)) = self.session() {
            let jobs = locked(&self.shipping).next_jobs();
            for job in jobs {
                let server = server.clone();
                self.in_background(move |app| {
                    let outcome = job.run(&*server, app.clock());
                    locked(&app.shipping).finish(generation, &job.key, outcome);
                    app.document_finished.store(true, Ordering::Relaxed);
                    app.after_answer();
                });
            }
            for change in locked(&self.results).next_changes() {
                let server = server.clone();
                self.in_background(move |app| {
                    let answer = server.put_task(&change);
                    let link = locked(&app.results).finish_change(&change, answer);
                    app.link_seen(generation, link);
                });
            }
            let wanted = locked(&self.wanted_days).take();
            if let Some((day, tasks)) = wanted {
                let fetch = locked(&self.results).begin_fetch(day, tasks);
                let server = server.clone();
                self.in_background(move |app| {
                    let fetched = fetch.run(&*server);
                    let link = locked(&app.results).finish_fetch(fetched);
                    app.link_seen(generation, link);
                });
            }
            let is_status_due = locked(&self.schedule).begin_status(elapsed);
            if is_status_due {
                self.in_background(move |app| {
                    let (link, status) = check_status(&*server);
                    if let Some(status) = status {
                        locked(&app.shipping).server_time_seen(status.server_time);
                    }
                    app.link_seen(generation, link);
                });
            }
        }
        let shipping = locked(&self.shipping).status();
        let connection = locked(&self.connection).connection().clone();
        let mut snapshot = locked(&self.snapshot);
        snapshot.shipping = shipping;
        snapshot.connection = connection;
    }

    fn in_background(self: &Arc<Self>, work: impl FnOnce(&Arc<Self>) + Send + 'static) {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let app = self.clone();
        std::thread::spawn(move || {
            // 途中で異常終了しても、通信中の数を必ず戻す
            struct Done(Arc<App>);
            impl Drop for Done {
                fn drop(&mut self) {
                    self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let done = Done(app);
            work(&done.0);
        });
    }

    pub fn is_communicating(&self) -> bool {
        self.in_flight.load(Ordering::SeqCst) > 0
    }

    /// 今の鍵で呼び出すサーバーと、その鍵の世代。別々に取ると、間に鍵を登録したときに食い違う
    fn session(&self) -> Option<(Arc<dyn KenbunServer>, u64)> {
        let connection = locked(&self.connection);
        let server = connection.server()?;
        Some((server, locked(&self.shipping).generation()))
    }

    fn link_seen(&self, generation: u64, link: LinkState) {
        locked(&self.shipping).link_seen(generation, link);
        self.after_answer();
    }

    /// サーバーの答えで接続の状態が変わったら、ほかの部分に伝える。
    fn after_answer(&self) {
        let (link, reconnected) = {
            let mut shipping = locked(&self.shipping);
            (shipping.link(), shipping.take_reconnected())
        };
        if reconnected {
            locked(&self.results).reconnected();
        }
        if link == LinkState::KeyRejected {
            let mut connection = locked(&self.connection);
            // 待つ間に、新しい鍵を登録していることがある
            if locked(&self.shipping).link() == LinkState::KeyRejected {
                connection.key_rejected();
            }
        }
    }

    fn clean_up(&self) {
        let level = locked(&self.shipping).clean_up_and_report();
        if let Some(level) = level {
            self.with_recording(|r| r.storage_changed(level));
        }
    }

    pub fn resend(&self, segment_id: &str) {
        locked(&self.shipping).resend(segment_id);
    }

    /// 送信できない録画か録音を削除する。削除できなければ、利用者に示す文を返す
    pub fn discard(&self, segment_id: &str) -> Result<(), String> {
        locked(&self.shipping).discard(segment_id).map_err(|e| e.text().to_string())
    }

    // ---- サーバーの登録

    /// サーバーに確認するので、画面とは別のスレッドで呼ぶ。
    pub fn register(&self, host: &str, key: &str) -> Registration {
        match ConnectionService::check(&*self.parts.gateway, host, key) {
            Ok(candidate) => {
                let mut connection = locked(&self.connection);
                let mut shipping = locked(&self.shipping);
                let mut results = locked(&self.results);
                connection.register(candidate, &mut shipping, &mut results)
            }
            Err(reason) => Registration::Refused(reason),
        }
    }

    pub fn begin_switch(&self, candidate: Candidate) {
        locked(&self.connection).begin_switch(candidate);
    }

    pub fn cancel_switch(&self) {
        let mut connection = locked(&self.connection);
        connection.cancel_switch();
        locked(&self.snapshot).switch = None;
    }

    pub fn dismiss_switch_result(&self) {
        let mut snapshot = locked(&self.snapshot);
        if matches!(snapshot.switch, Some(SwitchProgress::Done { .. } | SwitchProgress::NotSwitched(_))) {
            snapshot.switch = None;
        }
    }

    fn advance_switch(&self) {
        // 切り替えをやめた後に、古い進み具合を書き戻さないように、示し終えるまで持っておく
        let mut connection = locked(&self.connection);
        if !connection.is_switching() {
            return;
        }
        let progress = {
            let mut shipping = locked(&self.shipping);
            let mut results = locked(&self.results);
            connection.advance_switch(&mut shipping, &mut results)
        };
        if progress.is_some() {
            locked(&self.snapshot).switch = progress;
        }
    }

    // ---- 資料の収集

    pub fn collect(&self, command: CollectionCommand) {
        locked(&self.commands).push(command);
    }

    pub fn run_collection(self: &Arc<Self>) {
        let elapsed = self.clock().elapsed_ms();
        if locked(&self.scans).begin_access_check(elapsed) {
            self.check_access();
        }
        let mut collection = locked(&self.collection);
        // 依頼を読むより先に印を付ける。間に鍵の切り替えが終わると、前の PC の資料を新しい鍵で伝えてしまう
        let commands = std::mem::take(&mut *locked(&self.commands));
        if !commands.is_empty() {
            self.stops.collection_will_hand_over();
        }
        let (wants_stop, clear_history) = self.stops.take_collection_requests();
        let mut is_history_left = false;
        if clear_history {
            match collection.clear_history() {
                Ok(()) => locked(&self.connection).history_cleared(),
                Err(e) => {
                    log::write(&format!("資料を集めた履歴を削除できませんでした。やり直します。{e}"));
                    self.stops.clear_history_again();
                    is_history_left = true;
                }
            }
        }
        // 古い履歴が残っている間は、集め始めない
        let wants_stop = wants_stop || is_history_left;
        if wants_stop != collection.is_stopped() {
            if wants_stop { collection.stop() } else { collection.resume() }
        }
        for command in commands {
            apply(&mut collection, command);
        }
        let is_handed_over = collection.is_stopped() && collection.hand_over_left();
        self.stops.collection_is(collection.is_stopped(), is_handed_over);
        // 調べるのに時間がかかるので、設定を変えたことを先に示す
        self.show_collection(&collection);
        if self.document_finished.swap(false, Ordering::Relaxed) {
            collection.collect_waiting();
        }
        let is_scan_wanted = collection.wants_scan() | self.access_changed.swap(false, Ordering::Relaxed);
        let is_scan_due =
            locked(&self.scans).begin(elapsed, is_scan_wanted, || locked(&self.watcher).take_changed());
        if is_scan_due {
            collection.scan_all();
        }
        self.show_collection(&collection);
        let reachable: Vec<String> = collection
            .folders()
            .iter()
            .filter(|f| f.state() == FolderState::Reachable)
            .map(|f| f.path().to_string())
            .collect();
        drop(collection);
        locked(&self.watcher).follow(&reachable);
    }

    fn show_collection(&self, collection: &CollectionService) {
        let mut snapshot = locked(&self.snapshot);
        snapshot.settings = collection.settings().clone();
        snapshot.folders = collection.folders().to_vec();
        snapshot.documents_waiting_for_space = collection.waiting_for_space();
    }

    /// 接続できないネットワークのフォルダーでは長くかかるので、収集を待たせないように別のスレッドで確認する。
    fn check_access(self: &Arc<Self>) {
        if self.checking_access.swap(true, Ordering::Relaxed) {
            return;
        }
        let app = self.clone();
        std::thread::spawn(move || {
            let folders = locked(&app.snapshot).folders.clone();
            if access_changed(&folders, folder_disk::access_problem) {
                app.access_changed.store(true, Ordering::Relaxed);
            }
            app.checking_access.store(false, Ordering::Relaxed);
        });
    }

    pub fn stops_collection(&self) -> bool {
        locked(&self.collection).is_stopped()
    }

    // ---- 更新

    /// インストーラーを起動したら真を返すので、アプリは終了する。
    pub fn run_upkeep(&self) -> bool {
        let work = locked(&self.update).next_work();
        if let Some(work) = work {
            let outcome = work.run(&*self.parts.releases);
            locked(&self.update).finish(outcome);
        }
        locked(&self.update).tick()
    }

    pub fn screen_locked(&self, is_locked: bool) {
        self.with_recording(|r| if is_locked { r.screen_locked() } else { r.screen_unlocked() });
        let mut update = locked(&self.update);
        if is_locked { update.screen_locked() } else { update.screen_unlocked() }
    }

    // ---- 終了

    pub fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Relaxed)
    }

    /// 書いているファイルを閉じ、渡し終えて、動きを止める。
    pub fn close(&self) {
        self.with_recording(RecordingService::end_session);
        self.closing.store(true, Ordering::Relaxed);
        log::write("終了しました");
    }
}

fn apply(collection: &mut CollectionService, command: CollectionCommand) {
    let result = match command {
        CollectionCommand::AddFolder(path) => collection.add_folder(&path),
        CollectionCommand::Relocate { from, to } => collection.relocate(&from, &to),
        CollectionCommand::AddExtension(extension) => collection.add_extension(&extension),
        CollectionCommand::RemoveFolder(path) => {
            collection.remove_folder(&path);
            Ok(())
        }
        CollectionCommand::ConfirmGone(path) => {
            collection.confirm_gone(&path);
            Ok(())
        }
        CollectionCommand::RemoveExtension(extension) => {
            collection.remove_extension(&extension);
            Ok(())
        }
    };
    if let Err(e) = result {
        log::write(&format!("資料の収集の設定を変えませんでした（{e:?}）"));
    }
}

/// 今日の画面から、受け取った結果と変更の送信への受け渡し。
impl ResultDesk for App {
    fn day(&self, date: NaiveDate) -> Option<(DateTime<Utc>, DaySummary)> {
        locked(&self.results).day(date).map(|d| (d.received_at, d.summary.clone()))
    }
    fn list_received_at(&self, date: NaiveDate) -> Option<DateTime<Utc>> {
        locked(&self.results).list(date).map(|l| l.received_at)
    }
    fn tasks(&self) -> Vec<Task> {
        locked(&self.results).tasks().cloned().collect()
    }
    fn pending_changes(&self) -> Vec<TaskChange> {
        locked(&self.results).pending_changes().cloned().collect()
    }
    fn rejected_changes(&self) -> Vec<RejectedChange> {
        locked(&self.results).rejected_changes().cloned().collect()
    }
    fn change(&self, change: TaskChange) -> Result<(), String> {
        locked(&self.results).change(change)
    }
    fn acknowledge_rejected(&self, task_id: &str, change_number: u64) {
        locked(&self.results).acknowledge_rejected(task_id, change_number);
    }
    fn is_online(&self) -> bool {
        locked(&self.snapshot).shipping.link == LinkState::Online
    }
    fn is_day_outdated(&self, date: NaiveDate) -> bool {
        locked(&self.results).is_day_outdated(date)
    }
    fn is_list_outdated(&self, date: NaiveDate) -> bool {
        locked(&self.results).is_list_outdated(date)
    }
    fn request_refresh(&self, day: NaiveDate, tasks: NaiveDate) {
        *locked(&self.wanted_days) = Some((day, tasks));
    }
    fn search(&self, query: &SearchQuery) -> Result<SearchResult, SearchError> {
        let (server, generation) = self.session().ok_or(SearchError::NoValidKey)?;
        let (link, result) = search::search(&*server, query);
        self.link_seen(generation, link);
        result
    }
}

impl App {
    /// アンインストールの後にも残す、送るために要る情報だけにする。
    pub(super) fn forget_connection(&self, keep_device_id: bool) -> Result<(), String> {
        locked(&self.connection).unregister(keep_device_id)
    }

    pub fn is_registered(&self) -> bool {
        locked(&self.connection).initial_link() != LinkState::Unregistered
    }
}
