//! 1 台の PC。アプリを閉じても、保存先と登録の内容は残る。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kenbun::app::parts::{AppParts, DataFolder, PcClock, TimeSource, Toaster};
use kenbun::app::runtime::{App, Startup};
use kenbun::app::uninstall_steps::AppUninstall;
use kenbun::delivery::application::connection_service::Registration;
use kenbun::delivery::infrastructure::http_server::HttpGateway;
use kenbun::delivery::infrastructure::key_file::{KeyFile, Protection};
use kenbun::platform::web::Trust;
use kenbun::recording::domain::ports::{
    AudioCapture, AudioChunk, CaptureDevices, CaptureError, DeviceList, Frame, FrameUpdate, MediaFormat,
    MonitorDevice, ScreenCapture, SegmentWriter,
};
use kenbun::recording::infrastructure::segment_disk::MediaEncoder;
use kenbun::upkeep::application::uninstall::{self, Prepared};
use kenbun::upkeep::domain::app_version::AppVersion;
use kenbun::upkeep::domain::installation::Installation;
use kenbun::upkeep::domain::ports::{InstallerLauncher, ReleaseSource};
use kenbun::upkeep::infrastructure::registration::UserRegistry;

use super::server::MockServer;

/// 通信の答えを待つ、実際の時間の上限
const REAL_LIMIT: Duration = Duration::from_secs(30);

pub struct Pc {
    pub dir: tempfile::TempDir,
    pub time: Arc<TestTime>,
    pub toasts: Arc<Toasts>,
    pub registry: Arc<Registry>,
    pub devices: Arc<Devices>,
    trust: Trust,
}

impl Pc {
    pub fn new(trust: &Trust) -> Self {
        let time = Arc::new(TestTime(AtomicI64::new(0)));
        Self {
            dir: tempfile::tempdir().unwrap(),
            toasts: Arc::default(),
            registry: Arc::default(),
            devices: Arc::new(Devices { time: time.clone(), speaker: Mutex::new(false), monitors: Mutex::new(1) }),
            time,
            trust: trust.clone(),
        }
    }

    pub fn installation(&self) -> Installation {
        Installation::under(self.dir.path())
    }

    pub fn data(&self) -> PathBuf {
        self.installation().data_dir().to_path_buf()
    }

    pub fn clock(&self) -> PcClock {
        PcClock(self.time.clone())
    }

    pub fn open(&self) -> Arc<App> {
        self.open_as(Startup::default())
    }

    pub fn open_as(&self, startup: Startup) -> Arc<App> {
        let folder = DataFolder::new(&self.data());
        let parts = AppParts {
            clock: self.clock(),
            devices: self.devices.clone(),
            encoder: Arc::new(Encoder),
            vault: Arc::new(KeyFile::new(&folder.key(), Reversed)),
            gateway: Arc::new(HttpGateway::new(&self.trust)),
            toaster: self.toasts.clone(),
            releases: Arc::new(NoRelease),
            launcher: Arc::new(NoRelease),
        };
        App::open(parts, folder, startup).unwrap()
    }

    /// 記録を続ける。1 秒ごとに画像を 1 枚取る
    pub fn record(&self, app: &App, seconds: i64) {
        for _ in 0..seconds {
            self.time.0.fetch_add(1_000, Ordering::SeqCst);
            app.run_recording();
        }
    }

    /// 記録して、そこで区切る。
    pub fn record_one(&self, app: &App, seconds: i64) {
        self.record(app, seconds);
        app.with_recording(|r| r.pause());
        app.with_recording(|r| r.resume());
    }

    /// 保存先にあるファイル。
    pub fn files(&self, under: &str) -> Vec<PathBuf> {
        files_in(&self.data().join(under))
    }
}

pub fn files_in(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else { return Vec::new() };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() { found.extend(files_in(&path)) } else { found.push(path) }
    }
    found
}

/// 送信を進めて、条件がそろうまで待つ。
#[track_caller]
pub fn deliver_until(pc: &Pc, app: &Arc<App>, what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() || app.is_communicating() {
        assert!(started.elapsed() < REAL_LIMIT, "時間内に終わりませんでした：{what}");
        app.run_delivery();
        // 失敗した後の待ち時間も過ぎるように、時計を進める。通信の速さで結果が変わらないように、通信中は進めない
        if !app.is_communicating() {
            pc.time.0.fetch_add(200, Ordering::SeqCst);
        }
        thread::sleep(Duration::from_millis(5));
    }
    app.run_delivery();
    while app.is_communicating() {
        thread::sleep(Duration::from_millis(5));
    }
}

#[track_caller]
pub fn register(app: &App, server: &MockServer, key: &str) {
    let result = app.register(&server.host, key);
    assert!(matches!(result, Registration::Registered { .. }), "{result:?}");
}

pub fn begin_uninstall(pc: &Pc, app: &Arc<App>) -> Prepared {
    uninstall::begin(&AppUninstall(app.clone()), &pc.clock()).unwrap()
}

/// PC の時計と経過時間。待つと進む
pub struct TestTime(pub AtomicI64);

impl TimeSource for TestTime {
    fn wall_ms(&self) -> i64 {
        1_800_000_000_000 + self.0.load(Ordering::SeqCst)
    }
    fn elapsed_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
    fn sleep(&self, ms: i64) {
        thread::sleep(Duration::from_millis(10));
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

#[derive(Default)]
pub struct Toasts(pub Mutex<Vec<String>>);

impl Toaster for Toasts {
    fn show(&self, title: &str, _body: &str) {
        self.0.lock().unwrap().push(title.to_string());
    }
}

#[derive(Default)]
pub struct Registry(pub Mutex<BTreeMap<(String, String), String>>);

impl Registry {
    /// 自動起動の登録
    pub fn autostart(&self) -> Vec<String> {
        let values = self.0.lock().unwrap();
        values.iter().filter(|((key, _), _)| key.ends_with(r"\Run")).map(|(_, v)| v.clone()).collect()
    }
}

impl UserRegistry for Registry {
    fn set(&self, key: &str, name: &str, value: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert((key.into(), name.into()), value.into());
        Ok(())
    }
    fn delete_value(&self, key: &str, name: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(&(key.to_string(), name.to_string()));
        Ok(())
    }
    fn delete_key(&self, key: &str) -> Result<(), String> {
        self.0.lock().unwrap().retain(|(k, _), _| k != key);
        Ok(())
    }
}

/// 暗号化の代わり。元の文字列がそのまま残らないようにだけする
struct Reversed;

impl Protection for Reversed {
    fn protect(&self, plain: &[u8]) -> Result<Vec<u8>, String> {
        Ok(plain.iter().map(|b| !b).collect())
    }
    fn unprotect(&self, protected: &[u8]) -> Result<Vec<u8>, String> {
        self.protect(protected)
    }
}

struct NoRelease;

impl ReleaseSource for NoRelease {
    fn latest(&self) -> Result<AppVersion, String> {
        Err("使わない".into())
    }
    fn download(&self, _version: AppVersion) -> Result<PathBuf, String> {
        Err("使わない".into())
    }
    fn is_genuine(&self, _installer: &Path) -> bool {
        false
    }
    fn delete(&self, _installer: &Path) {}
}

impl InstallerLauncher for NoRelease {
    fn launch(&self, _installer: &Path) -> Result<(), String> {
        Err("使わない".into())
    }
}

/// モニターと、つないだときだけ使えるスピーカー。
pub struct Devices {
    time: Arc<TestTime>,
    pub speaker: Mutex<bool>,
    pub monitors: Mutex<u32>,
}

impl CaptureDevices for Devices {
    fn list(&self) -> DeviceList {
        DeviceList {
            monitors: (1..=*self.monitors.lock().unwrap())
                .map(|i| MonitorDevice { id: format!("monitor-{i}"), name: format!("DISPLAY{i}"), width: 4, height: 2 })
                .collect(),
            speaker: self.speaker.lock().unwrap().then(|| "speaker".to_string()),
            ..DeviceList::default()
        }
    }
    fn open_screen(&self, _monitor: &MonitorDevice) -> Result<Box<dyn ScreenCapture>, CaptureError> {
        Ok(Box::new(Screen))
    }
    fn open_speaker(&self, _id: &str) -> Result<Box<dyn AudioCapture>, CaptureError> {
        Ok(Box::new(Sound { time: self.time.clone(), read_until: self.time.elapsed_ms() }))
    }
    fn open_microphone(&self, _id: &str) -> Result<Box<dyn AudioCapture>, CaptureError> {
        Err(CaptureError("マイクは無い".into()))
    }
}

struct Screen;

impl ScreenCapture for Screen {
    fn grab(&mut self) -> Result<FrameUpdate, CaptureError> {
        Ok(FrameUpdate::New(Frame { width: 4, height: 2, pixels: Arc::new(vec![9; 32]) }))
    }
}

struct Sound {
    time: Arc<TestTime>,
    read_until: i64,
}

impl AudioCapture for Sound {
    fn channels(&self) -> u16 {
        1
    }
    fn read(&mut self) -> Result<Vec<AudioChunk>, CaptureError> {
        let (from, to) = (self.read_until, self.time.elapsed_ms());
        self.read_until = to;
        let samples = vec![1; ((to - from) * 48) as usize];
        Ok(if samples.is_empty() { Vec::new() } else { vec![AudioChunk { at_elapsed_ms: from, samples }] })
    }
}

/// 圧縮はしないが、本物と同じ形（断片ごとの MP4）で書く。
struct Encoder;

impl MediaEncoder for Encoder {
    fn open(&self, path: &Path, _format: MediaFormat) -> Result<Box<dyn SegmentWriter>, CaptureError> {
        let mut file = File::create(path).unwrap();
        let mdhd = part(b"mdhd", &numbers(&[0, 0, 0, 1_000, 0, 0]));
        file.write_all(&part(b"moov", &part(b"trak", &part(b"mdia", &mdhd)))).unwrap();
        Ok(Box::new(Writer(file)))
    }
}

struct Writer(File);

impl Writer {
    fn fragment(&mut self, ms: u32) {
        let tfhd = part(b"tfhd", &numbers(&[0x8, 1, ms]));
        let trun = part(b"trun", &numbers(&[0, 1]));
        let moof = part(b"moof", &part(b"traf", &[tfhd, trun].concat()));
        self.0.write_all(&[moof, part(b"mdat", b"content")].concat()).unwrap();
    }
}

impl SegmentWriter for Writer {
    fn write_frame(&mut self, _frame: &Frame) -> Result<(), CaptureError> {
        self.fragment(1_000);
        Ok(())
    }
    fn write_audio(&mut self, samples: &[i16]) -> Result<(), CaptureError> {
        self.fragment(samples.len() as u32 / 48);
        Ok(())
    }
    fn finish(self: Box<Self>, _duration_ms: i64) -> Result<(), CaptureError> {
        Ok(())
    }
}

fn part(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes(), kind.as_slice(), body].concat()
}

fn numbers(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}
