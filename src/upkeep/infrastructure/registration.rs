//! 自動起動とアンインストールの登録。どちらも利用者ごとの設定に書く（INV-0505-NO-ADMIN）。

use crate::upkeep::domain::app_version::AppVersion;
use crate::upkeep::domain::installation::Installation;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Kenbun";

/// デスクトップ通知の送り主の登録
const TOAST_SENDER: &str = r"Software\Classes\AppUserModelId\Kenbun";

/// 利用者ごとのレジストリ（HKEY_CURRENT_USER）の、文字列の値。
pub trait UserRegistry {
    fn set(&self, key: &str, name: &str, value: &str) -> Result<(), String>;
    fn delete_value(&self, key: &str, name: &str) -> Result<(), String>;
    fn delete_key(&self, key: &str) -> Result<(), String>;
}

pub fn register(registry: &dyn UserRegistry, app: &Installation, version: AppVersion) -> Result<(), String> {
    registry.set(RUN, Installation::NAME, &app.autostart_command())?;
    registry.set(TOAST_SENDER, "DisplayName", Installation::NAME)?;
    let program = app.program().display().to_string();
    let version = version.to_string();
    for (name, value) in [
        ("DisplayName", Installation::NAME),
        ("DisplayVersion", version.trim_start_matches('v')),
        ("DisplayIcon", &program),
        ("Publisher", "perorin0418"),
        ("InstallLocation", &app.program_dir().display().to_string()),
        ("UninstallString", &app.uninstall_command()),
    ] {
        registry.set(UNINSTALL, name, value)?;
    }
    Ok(())
}

pub fn unregister(registry: &dyn UserRegistry) -> Result<(), String> {
    registry.delete_value(RUN, Installation::NAME)?;
    registry.delete_key(TOAST_SENDER)?;
    registry.delete_key(UNINSTALL)
}
