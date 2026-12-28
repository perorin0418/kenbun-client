//! インストールとアンインストールの進行。画面は upkeep の setup_view が描く。

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui::{self, Frame, Margin, ViewportBuilder, ViewportCommand, vec2};

use super::instance::Instance;
use super::{apply_look, open_when_free, window_icon};
use crate::app::runtime::{App, Startup, locked};
use crate::app::setup::{self, SetupFinish};
use crate::app::uninstall_steps::AppUninstall;
use crate::platform::log;
use crate::upkeep::application::uninstall::{Choice, Prepared, begin, decide, finish, question_text};
use crate::upkeep::domain::installation::Installation;
use crate::upkeep::infrastructure::program_disk::deletion_command;
use crate::upkeep::infrastructure::windows_registry::CurrentUser;
use crate::upkeep::presentation::setup_view::{SetupAction, SetupStage, setup_view};

/// 動いているアプリが、書いているファイルを閉じて終わるのを待つ長さ
const QUIT_WAIT_MS: u64 = 30_000;
/// コマンドの黒い画面を出さない指定
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn install(installation: Installation, installer: PathBuf) -> Result<(), String> {
    show(SetupStage::ConfirmInstall, Setup::new(installation, installer))
}

pub fn uninstall(installation: Installation) -> Result<(), String> {
    show(SetupStage::ConfirmUninstall, Setup::new(installation, PathBuf::new()))
}

fn show(first: SetupStage, setup: Setup) -> Result<(), String> {
    let viewport = ViewportBuilder::default()
        .with_title("Kenbun")
        .with_inner_size(vec2(520.0, 330.0))
        .with_resizable(false)
        .with_maximize_button(false)
        .with_icon(window_icon());
    let options = eframe::NativeOptions { viewport, centered: true, ..Default::default() };
    eframe::run_native(
        "Kenbun",
        options,
        Box::new(move |creation| {
            apply_look(&creation.egui_ctx);
            Ok(Box::new(SetupWindow { stage: Arc::new(Mutex::new(first)), setup: Arc::new(setup) }))
        }),
    )
    .map_err(|e| e.to_string())
}

struct SetupWindow {
    stage: Arc<Mutex<SetupStage>>,
    setup: Arc<Setup>,
}

struct Setup {
    installation: Installation,
    installer: PathBuf,
    /// 残すか削除するかの答えを待つ間、持っておく
    uninstalling: Mutex<Option<(Arc<App>, Instance)>>,
    /// この画面を閉じた後に削除する、名前を変えた実行ファイル
    retired: Mutex<Option<PathBuf>>,
}

impl eframe::App for SetupWindow {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let stage = locked(&self.stage).clone();
        let frame = Frame::new().inner_margin(Margin::same(24));
        let action = egui::CentralPanel::default().frame(frame).show(ui, |ui| setup_view(ui, &stage)).inner;
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        let action = match (&stage, close_requested) {
            // 途中で閉じると、置き換えや削除が半端に終わる
            (SetupStage::Working(_), true) => {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                None
            }
            // 選ばずに閉じたら、アンインストールをやめたとみなす
            (SetupStage::AskRemaining(_), true) => {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                Some(SetupAction::Decide(Choice::Cancel))
            }
            _ => action,
        };
        match action {
            Some(SetupAction::Install) => self.work(&ctx, "インストールしています。", |s| s.install()),
            Some(SetupAction::Uninstall) => {
                let text = "記録を停止し、まだ送れていないものを送っています（最長 2 分）。";
                self.work(&ctx, text, |s| s.begin_uninstall());
            }
            Some(SetupAction::Decide(choice)) => self.work(&ctx, "処理しています。", move |s| s.decide(choice)),
            Some(SetupAction::Close) => ctx.send_viewport_cmd(ViewportCommand::Close),
            None => {}
        }
    }

    fn on_exit(&mut self) {
        self.setup.delete_retired_program();
    }
}

impl SetupWindow {
    fn work(
        &self,
        ctx: &egui::Context,
        text: &str,
        work: impl FnOnce(&Setup) -> Result<SetupStage, String> + Send + 'static,
    ) {
        *locked(&self.stage) = SetupStage::Working(text.into());
        let (stage, setup, ctx) = (self.stage.clone(), self.setup.clone(), ctx.clone());
        thread::spawn(move || {
            let next = work(&setup).unwrap_or_else(|e| {
                log::write(&format!("インストールかアンインストールに失敗しました。{e}"));
                SetupStage::Failed(e)
            });
            *locked(&stage) = next;
            ctx.request_repaint();
        });
    }
}

impl Setup {
    fn new(installation: Installation, installer: PathBuf) -> Self {
        Self { installation, installer, uninstalling: Mutex::default(), retired: Mutex::default() }
    }

    fn install(&self) -> Result<SetupStage, String> {
        let instance = take_over()?;
        let installed = setup::install(&self.installer, &self.installation, &CurrentUser);
        drop(instance);
        self.restarting(installed)?;
        self.start_app("--installed")?;
        Ok(SetupStage::Finished("Kenbun を起動しました。タスクトレイのアイコンから、いつでも画面を開けます。".into()))
    }

    fn start_app(&self, argument: &str) -> Result<(), String> {
        Command::new(self.installation.program()).arg(argument).spawn().map(|_| ()).map_err(|e| e.to_string())
    }

    /// 終了させたアプリが入ったままなら、記録が停止したままにならないように、起動し直す。
    fn restarting<T>(&self, result: Result<T, String>) -> Result<T, String> {
        if result.is_err()
            && let Err(e) = self.start_app(Installation::BACKGROUND)
        {
            log::write(&format!("失敗した後の起動ができませんでした。{e}"));
        }
        result
    }

    fn begin_uninstall(&self) -> Result<SetupStage, String> {
        let instance = take_over()?;
        let startup = Startup { for_uninstall: true, ..Startup::default() };
        let (app, instance) = match open_when_free(&self.installation, startup) {
            Ok(app) => (app, instance),
            // まだ何も削除していない
            Err(e) => {
                drop(instance);
                return self.restarting(Err(e));
            }
        };
        let steps = AppUninstall(app.clone());
        match begin(&steps, app.clock())? {
            Prepared::Uninstalled => {
                drop(steps);
                self.finish(app, instance, Choice::Delete)
            }
            Prepared::MustAsk(remaining) => {
                *locked(&self.uninstalling) = Some((app, instance));
                let folder = self.installation.data_dir().display().to_string();
                Ok(SetupStage::AskRemaining(question_text(remaining, &folder)))
            }
        }
    }

    fn decide(&self, choice: Choice) -> Result<SetupStage, String> {
        let Some((app, instance)) = locked(&self.uninstalling).take() else {
            return Err("アンインストールを始めていません".into());
        };
        if decide(&AppUninstall(app.clone()), app.clock(), choice)? {
            return self.finish(app, instance, choice);
        }
        // 保存データを開けるのは 1 つのプロセスだけなので、閉じてから、いつものアプリに戻す
        app.close();
        drop((app, instance));
        self.start_app(Installation::BACKGROUND)?;
        Ok(SetupStage::Finished("アンインストールをやめました。記録を続けます。".into()))
    }

    fn finish(&self, app: Arc<App>, instance: Instance, choice: Choice) -> Result<SetupStage, String> {
        app.close();
        drop(app);
        let retired = finish(&SetupFinish { installation: &self.installation, registry: &CurrentUser }, choice)?;
        *locked(&self.retired) = Some(retired);
        drop(instance);
        let text = if choice.deletes_data_folder() {
            "Kenbun と、保存していた記録を削除しました。"
        } else {
            "Kenbun を削除しました。送れていないものは残しています。"
        };
        Ok(SetupStage::Finished(text.into()))
    }

    /// 動いている実行ファイルは削除できないので、このプロセスが終わった後に消えるよう、コマンドに任せる。
    fn delete_retired_program(&self) {
        let Some(retired) = locked(&self.retired).take() else { return };
        let started = Command::new("cmd.exe")
            .raw_arg(deletion_command(&retired, &self.installation))
            .current_dir(std::env::temp_dir())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        if let Err(e) = started {
            log::write(&format!("実行ファイルを削除できませんでした。{e}"));
        }
    }
}

fn take_over() -> Result<Instance, String> {
    Instance::take_over(QUIT_WAIT_MS).ok_or_else(|| "動いている Kenbun を終了できませんでした".into())
}
