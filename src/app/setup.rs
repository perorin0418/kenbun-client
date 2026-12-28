//! インストールと、削除の仕上げ。インストーラーは、アプリと同じ 1 つの実行ファイル。

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::upkeep::application::update_service::install_program;
use crate::upkeep::domain::app_version::AppVersion;
use crate::upkeep::domain::installation::Installation;
use crate::upkeep::domain::ports::UninstallFinish;
use crate::platform::log;
use crate::upkeep::infrastructure::program_disk::{ProgramDisk, retire_program};
use crate::upkeep::infrastructure::registration::{self, UserRegistry};

/// `installer` を利用者のフォルダーに置き、自動起動とアンインストールを登録する。
pub fn install(installer: &Path, to: &Installation, registry: &dyn UserRegistry) -> Result<(), String> {
    let files = ProgramDisk::new(to.clone(), installer);
    install_program(&files, || registration::register(registry, to, AppVersion::current()))
}

/// アンインストールの仕上げで使う、フォルダーと登録。
pub struct SetupFinish<'a> {
    pub installation: &'a Installation,
    pub registry: &'a dyn UserRegistry,
}

impl UninstallFinish for SetupFinish<'_> {
    fn delete_data_folder(&self) -> Result<(), String> {
        match fs::remove_dir_all(self.installation.data_dir()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    fn retire_program(&self) -> Result<PathBuf, String> {
        retire_program(self.installation)
    }

    fn restore_program(&self, retired: &Path) {
        if let Err(e) = fs::rename(retired, self.installation.program()) {
            log::write(&format!("実行ファイルの名前を元に戻せませんでした。{e}"));
        }
    }

    fn unregister(&self) -> Result<(), String> {
        registration::unregister(self.registry)
    }

    fn wait(&self, ms: i64) {
        thread::sleep(Duration::from_millis(ms.unsigned_abs()));
    }
}
