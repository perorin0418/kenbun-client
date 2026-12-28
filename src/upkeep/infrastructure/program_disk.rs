use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use crate::platform::disk::replace_file;
use crate::platform::log;
use crate::upkeep::domain::installation::Installation;
use crate::upkeep::domain::ports::{InstallerLauncher, ProgramFiles};

/// 動いているアプリが終わるのを待つ長さの上限
const EXIT_LIMIT: Duration = Duration::from_secs(30);

/// 実行ファイルの置き換え。インストーラーは、アプリと同じ 1 つの実行ファイル。
pub struct ProgramDisk {
    installation: Installation,
    /// 新しいバージョンの実行ファイル
    new_program: PathBuf,
}

impl ProgramDisk {
    pub fn new(installation: Installation, new_program: &Path) -> Self {
        Self { installation, new_program: new_program.to_path_buf() }
    }

    fn start(&self, argument: &str) -> Result<Child, String> {
        Command::new(self.installation.program()).arg(argument).spawn().map_err(|e| e.to_string())
    }
}

/// 動いているアプリが終わるまで、実行ファイルには書けない
fn replace_when_free(from: &Path, to: &Path) -> Result<(), String> {
    let started = Instant::now();
    loop {
        match replace_file(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if started.elapsed() >= EXIT_LIMIT => return Err(e.to_string()),
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

fn delete_previous(installation: &Installation) {
    let previous = installation.previous_program();
    if previous.exists()
        && let Err(e) = std::fs::remove_file(previous)
    {
        log::write(&format!("前のバージョンを削除できませんでした。{e}"));
    }
}

/// 動いている実行ファイルは削除できないが、名前は変えられる。名前を変えておけば、
/// すぐに再びインストールしても、後から行う削除が、新しい実行ファイルを消すことは無い。
pub fn retire_program(installation: &Installation) -> Result<PathBuf, String> {
    let retired = installation.program_dir().join(format!("kenbun-removed-{}.exe", std::process::id()));
    match std::fs::rename(installation.program(), &retired) {
        // すでに無ければ、残りの削除を続ける
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    delete_previous(installation);
    Ok(retired)
}

/// 名前を変えた実行ファイルが使われなくなったら削除する、cmd.exe の引数。1 秒ごとに、最長 1 分試す。
/// フォルダーは、空のときだけ消える。
pub fn deletion_command(retired: &Path, installation: &Installation) -> String {
    let (file, folder) = (retired.display(), installation.program_dir().display());
    format!(
        "/D /C \"(for /L %i in (1,1,60) do @if exist \"{file}\" \
         (del /F /Q \"{file}\" 2>nul & \"%SystemRoot%\\System32\\ping.exe\" -n 2 127.0.0.1 >nul)) \
         & rmdir \"{folder}\" 2>nul\""
    )
}

impl ProgramFiles for ProgramDisk {
    fn replace(&self) -> Result<(), String> {
        std::fs::create_dir_all(self.installation.program_dir()).map_err(|e| e.to_string())?;
        let program = self.installation.program();
        if program.exists() {
            replace_file(&program, &self.installation.previous_program()).map_err(|e| e.to_string())?;
        }
        replace_when_free(&self.new_program, &program)
    }

    fn restore_previous(&self) -> Result<(), String> {
        let previous = self.installation.previous_program();
        if !previous.exists() {
            return Err("前のバージョンがありません".into());
        }
        replace_when_free(&previous, &self.installation.program())?;
        self.delete_previous();
        Ok(())
    }

    fn delete_previous(&self) {
        delete_previous(&self.installation);
    }

    fn start_and_watch(&self, watch_ms: i64) -> bool {
        let Ok(mut child) = self.start(Installation::AFTER_UPDATE) else { return false };
        let limit = Instant::now() + Duration::from_millis(watch_ms.unsigned_abs());
        while Instant::now() < limit {
            match child.try_wait() {
                // 利用者が終了したときは、異常終了ではない
                Ok(Some(status)) => return status.success(),
                Ok(None) => std::thread::sleep(Duration::from_millis(200)),
                Err(_) => return false,
            }
        }
        true
    }

    fn start_after_failure(&self) {
        if let Err(e) = self.start(Installation::BACKGROUND) {
            log::write(&format!("更新に失敗した後の起動ができませんでした。{e}"));
        }
    }
}

/// 取得したインストーラーを、更新の指定で起動する。
pub struct UpdateLauncher;

impl InstallerLauncher for UpdateLauncher {
    fn launch(&self, installer: &Path) -> Result<(), String> {
        Command::new(installer).arg("--update").spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}
