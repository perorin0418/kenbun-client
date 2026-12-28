//! Windows での組み立て。OS の機能をつなぎ、起動のしかたごとに処理を分ける。

mod desktop;
mod instance;
mod session;
mod setup_window;
mod shell;
mod toast;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_SETFOREGROUND, MessageBoxW};
use windows::core::{HSTRING, w};

use self::instance::Instance;
use super::parts::{AppParts, DataFolder, PcClock, TimeSource};
use super::runtime::{App, Startup};
use super::tray;
use crate::delivery::infrastructure::http_server::HttpGateway;
use crate::delivery::infrastructure::key_file::KeyFile;
use crate::delivery::infrastructure::windows_protection::UserProtection;
use crate::platform::windows::{WindowsTime, counter_ms, take_text};
use crate::platform::web::Trust;
use crate::platform::{log, look};
use crate::recording::domain::recording_state::Indicator;
use crate::recording::infrastructure::media_foundation::MediaFoundationEncoder;
use crate::recording::infrastructure::windows_devices::WindowsDevices;
use crate::upkeep::application::update_service::replace_program;
use crate::upkeep::domain::app_version::AppVersion;
use crate::upkeep::domain::installation::Installation;
use crate::upkeep::infrastructure::github_releases::{GithubReleases, ReleaseSite};
use crate::upkeep::infrastructure::program_disk::{ProgramDisk, UpdateLauncher};
use crate::upkeep::infrastructure::registration;
use crate::upkeep::infrastructure::windows_registry::CurrentUser;

/// 配布元の公開鍵。リリースのビルドで渡す。無ければ、どの更新も受け付けない
const PUBLIC_KEY: &str = match option_env!("KENBUN_PUBLIC_KEY") {
    Some(key) => key,
    None => "",
};
/// 前のアプリが終わるのを待つ長さ
const INSTANCE_WAIT_MS: u64 = 10_000;
/// 前のアプリの通信が終わらず、保存データをまだ開けないときに待つ長さ
const OPEN_WAIT: Duration = Duration::from_secs(10);

impl TimeSource for WindowsTime {
    fn wall_ms(&self) -> i64 {
        WindowsTime::wall_ms()
    }
    fn elapsed_ms(&self) -> i64 {
        counter_ms()
    }
    fn sleep(&self, ms: i64) {
        WindowsTime::sleep(ms);
    }
}

/// アプリの入り口。
pub fn run() {
    std::panic::set_hook(Box::new(|info| log::write(&format!("異常終了：{info}"))));
    if let Err(e) = start() {
        log::write(&format!("起動できませんでした。{e}"));
        // 更新の直後は、インストーラーがすぐに前のバージョンへ戻せるように、画面を出して待たない
        if first_argument() != Installation::AFTER_UPDATE {
            let text = HSTRING::from(format!("Kenbun を起動できませんでした。\n\n{e}"));
            unsafe { MessageBoxW(None, &text, w!("Kenbun"), MB_ICONERROR | MB_SETFOREGROUND) };
        }
        std::process::exit(1);
    }
}

fn start() -> Result<(), String> {
    let installation = Installation::under(&local_app_data()?);
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    log::open(&DataFolder::new(installation.data_dir()).log());
    let argument = first_argument();
    match argument.as_str() {
        "--update" => update(&installation, &program),
        "--uninstall" => setup_window::uninstall(installation),
        _ if is_same_file(&program, &installation.program()) => {
            run_app(&installation, &argument)
        }
        // インストール先の外で起動したら、インストーラーとして動く
        _ => setup_window::install(installation, program),
    }
}

fn first_argument() -> String {
    std::env::args().nth(1).unwrap_or_default()
}

fn run_app(installation: &Installation, argument: &str) -> Result<(), String> {
    let after_update = argument == Installation::AFTER_UPDATE;
    let in_background = after_update || argument == Installation::BACKGROUND;
    let Some(instance) = Instance::claim(if in_background { INSTANCE_WAIT_MS } else { 0 }) else {
        if after_update {
            return Err("前のバージョンが終了していません".into());
        }
        // すでに動いていれば、その画面を手前に出す
        if !in_background {
            instance::ask_running(instance::Request::Open);
        }
        return Ok(());
    };
    let locked = session::lock_state();
    if locked.is_none() {
        log::write("画面がロックされているかを調べられません。分かるまで記録しません");
    }
    let startup = Startup { screen_locked: locked, for_uninstall: false };
    let app = open_when_free(installation, startup)?;
    let result = shell::run(app.clone(), in_background);
    if !app.is_closing() {
        app.close();
    }
    drop(instance);
    result
}

/// 前のアプリが保存データを閉じるのを待って、開く。
fn open_when_free(installation: &Installation, startup: Startup) -> Result<Arc<App>, String> {
    let limit = Instant::now() + OPEN_WAIT;
    loop {
        // 記録の準備が、画面のスレッドの COM の形を決めてしまわないように、別のスレッドで開く
        let opened = std::thread::scope(|scope| scope.spawn(|| open_app(installation, startup)).join());
        match opened.unwrap_or_else(|_| Err("異常終了しました".into())) {
            Ok(app) => return Ok(app),
            Err(e) if Instant::now() >= limit => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

/// 更新のインストーラーとして、実行ファイルを置き換える。
fn update(installation: &Installation, new_program: &Path) -> Result<(), String> {
    let files = ProgramDisk::new(installation.clone(), new_program);
    match replace_program(&files) {
        // 新しいバージョンはもう動いているので、登録の失敗で更新の失敗とはしない
        Ok(()) => {
            if let Err(e) = registration::register(&CurrentUser, installation, AppVersion::current()) {
                log::write(&format!("更新したバージョンを登録できませんでした。{e}"));
            }
        }
        // 前のバージョンが起動して、更新できなかったことを通知する
        Err(e) => log::write(&format!("更新できませんでした。{e}")),
    }
    Ok(())
}

fn open_app(installation: &Installation, startup: Startup) -> Result<Arc<App>, String> {
    let folder = DataFolder::new(installation.data_dir());
    std::fs::create_dir_all(folder.root()).map_err(|e| e.to_string())?;
    let parts = AppParts {
        clock: PcClock(Arc::new(WindowsTime)),
        devices: Arc::new(WindowsDevices),
        encoder: Arc::new(MediaFoundationEncoder),
        vault: Arc::new(KeyFile::new(&folder.key(), UserProtection)),
        gateway: Arc::new(HttpGateway::new(&Trust::System)),
        toaster: Arc::new(toast::WindowsToaster),
        releases: Arc::new(GithubReleases::new(
            &Trust::System,
            ReleaseSite::default(),
            &folder.updates(),
            PUBLIC_KEY,
        )),
        launcher: Arc::new(UpdateLauncher),
    };
    App::open(parts, folder, startup)
}

fn local_app_data() -> Result<PathBuf, String> {
    let path = unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None) };
    path.map(|p| PathBuf::from(take_text(p))).map_err(|e| e.to_string())
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Windows に入っている日本語のフォントで、画面を整える。
fn apply_look(ctx: &egui::Context) {
    let folder = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join("Fonts");
    // 番号は、ファイルの中の UI 用の字形
    let candidates = [("YuGothM.ttc", 1, "YuGothB.ttc", 1), ("meiryo.ttc", 2, "meiryob.ttc", 2), ("msgothic.ttc", 1, "msgothic.ttc", 1)];
    let fonts = candidates.iter().find_map(|(regular, i, strong, j)| {
        look::fonts((&folder.join(regular), *i), (&folder.join(strong), *j))
    });
    if fonts.is_none() {
        log::write("日本語のフォントが見つかりません");
    }
    look::apply(ctx, fonts);
}

fn window_icon() -> egui::IconData {
    egui::IconData { rgba: tray::icon(Indicator::Recording, 64), width: 64, height: 64 }
}
