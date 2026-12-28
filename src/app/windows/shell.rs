//! タスクトレイと画面。画面を閉じても、タスクトレイに残って記録を続ける。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use eframe::egui::{self, ViewportBuilder, ViewportCommand, pos2, vec2};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::desktop::WindowsDesktop;
use super::instance::Request;
use super::{apply_look, session, window_icon};
use crate::app::runtime::{App, locked};
use crate::app::tray::{self, TrayCommand, TrayContent};
use crate::app::window::MainWindow;
use crate::app::workers;
use crate::platform::log;

/// タスクトレイの表示を確かめる間隔
const TRAY_INTERVAL: Duration = Duration::from_millis(250);
/// 終了を頼んでから、画面が閉じるのを待つ長さの上限
const CLOSE_LIMIT: Duration = Duration::from_secs(10);
/// 見えない位置
const OFF_SCREEN: egui::Pos2 = pos2(-20_000.0, -20_000.0);

pub fn run(app: Arc<App>, in_background: bool) -> Result<(), String> {
    let mut viewport = ViewportBuilder::default()
        .with_title("Kenbun")
        .with_inner_size(vec2(1_120.0, 740.0))
        .with_min_inner_size(vec2(860.0, 560.0))
        // 使わない。有効にすると、画面のスレッドの COM の形に条件が付く
        .with_drag_and_drop(false)
        .with_icon(window_icon());
    if in_background {
        // 最初の 1 回は必ず表示されるので、見えない位置に置いてから隠す
        viewport = viewport.with_position(OFF_SCREEN);
    }
    let options = eframe::NativeOptions { viewport, centered: !in_background, ..Default::default() };
    eframe::run_native(
        "Kenbun",
        options,
        Box::new(move |creation| {
            let ctx = creation.egui_ctx.clone();
            apply_look(&ctx);
            Ok(Box::new(Shell::open(app, ctx, in_background)?))
        }),
    )
    .map_err(|e| e.to_string())
}

struct Shell {
    app: Arc<App>,
    window: MainWindow,
    tray: Tray,
    commands: Receiver<TrayCommand>,
    /// 終了してよい
    quitting: Arc<AtomicBool>,
    /// 起動したときに画面を隠すまでの、残りの回数
    frames_before_hiding: Option<u32>,
    is_off_screen: bool,
}

impl Shell {
    fn open(app: Arc<App>, ctx: egui::Context, in_background: bool) -> Result<Self, String> {
        let (sender, commands) = channel();
        let quitting = Arc::new(AtomicBool::new(false));
        let tray = Tray::open(&tray::content(&app.snapshot().recording), &ctx, sender.clone())?;
        let on_request = {
            let (sender, ctx, quitting) = (Mutex::new(sender), ctx.clone(), quitting.clone());
            move |request| {
                match request {
                    Request::Open => drop(locked(&sender).send(TrayCommand::Open)),
                    Request::Quit => quitting.store(true, Ordering::Relaxed),
                }
                ctx.request_repaint();
            }
        };
        session::watch(app.clone(), Box::new(on_request));
        let (events, received) = channel();
        workers::start(&app, events);
        watch_changes(&app, ctx, quitting.clone(), received);
        Ok(Self {
            window: MainWindow::new(app.clone(), Arc::new(WindowsDesktop)),
            app,
            tray,
            commands,
            quitting,
            frames_before_hiding: in_background.then_some(2),
            is_off_screen: in_background,
        })
    }
}

/// 画面を隠している間も、タスクトレイの表示の更新と終了のために、画面のスレッドを起こす。
fn watch_changes(
    app: &Arc<App>,
    ctx: egui::Context,
    quitting: Arc<AtomicBool>,
    events: Receiver<workers::AppEvent>,
) {
    let app = app.clone();
    thread::spawn(move || {
        let mut shown = None;
        loop {
            if events.try_recv().is_ok() {
                quitting.store(true, Ordering::Relaxed);
            }
            if quitting.load(Ordering::Relaxed) {
                ctx.request_repaint();
                thread::sleep(CLOSE_LIMIT);
                // 画面が応答しなくても、更新やアンインストールを待たせない
                app.close();
                log::write("画面が閉じないので、終了します");
                std::process::exit(0);
            }
            let content = tray::content(&app.snapshot().recording);
            if shown.as_ref() != Some(&content) {
                shown = Some(content);
                ctx.request_repaint();
            }
            thread::sleep(TRAY_INTERVAL);
        }
    });
}

impl eframe::App for Shell {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.tray.show(tray::content(&self.app.snapshot().recording));
        while let Ok(command) = self.commands.try_recv() {
            if command != TrayCommand::TogglePause {
                self.frames_before_hiding = None;
                if std::mem::take(&mut self.is_off_screen) {
                    let center = ViewportCommand::center_on_screen(ctx);
                    ctx.send_viewport_cmd(center.unwrap_or(ViewportCommand::OuterPosition(pos2(80.0, 80.0))));
                }
            }
            self.window.handle(command, ctx);
        }
        if self.quitting.load(Ordering::Relaxed) {
            // 画面を隠している間は、次に動いたときに閉じる
            ctx.send_viewport_cmd(ViewportCommand::Close);
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.window.show(ui) {
            self.quitting.store(true, Ordering::Relaxed);
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if let Some(left) = &mut self.frames_before_hiding {
            *left -= 1;
            if *left == 0 {
                self.frames_before_hiding = None;
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            }
            ctx.request_repaint();
        }
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested && !self.quitting.load(Ordering::Relaxed) {
            self.window.hide(&ctx);
        }
    }

    fn on_exit(&mut self) {
        self.app.close();
    }
}

struct Tray {
    icon: TrayIcon,
    toggle: MenuItem,
    shown: TrayContent,
}

impl Tray {
    fn open(content: &TrayContent, ctx: &egui::Context, commands: Sender<TrayCommand>) -> Result<Self, String> {
        let text = |e: &dyn std::fmt::Display| e.to_string();
        let open = MenuItem::new("開く", true, None);
        let toggle = MenuItem::new(content.toggle, true, None);
        let quit = MenuItem::new("終了", true, None);
        let menu = Menu::new();
        menu.append_items(&[&open, &toggle, &PredefinedMenuItem::separator(), &quit]).map_err(|e| text(&e))?;
        let ids = [
            (open.id().clone(), TrayCommand::Open),
            (toggle.id().clone(), TrayCommand::TogglePause),
            (quit.id().clone(), TrayCommand::Quit),
        ];
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip(short(&content.tooltip))
            .with_icon(image(content)?)
            .build()
            .map_err(|e| text(&e))?;

        let commands = Arc::new(Mutex::new(commands));
        let send = {
            let ctx = ctx.clone();
            move |command| {
                let _ = locked(&commands).send(command);
                ctx.request_repaint();
            }
        };
        let choose = send.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if let Some((_, command)) = ids.iter().find(|(id, _)| *id == event.id) {
                choose(*command);
            }
        })));
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                send(TrayCommand::Open);
            }
        }));
        Ok(Self { icon, toggle, shown: content.clone() })
    }

    fn show(&mut self, content: TrayContent) {
        if content == self.shown {
            return;
        }
        if content.indicator != self.shown.indicator {
            let changed = image(&content).and_then(|i| self.icon.set_icon(Some(i)).map_err(|e| e.to_string()));
            if let Err(e) = changed {
                log::write(&format!("アイコンを変えられませんでした。{e}"));
            }
        }
        let _ = self.icon.set_tooltip(Some(short(&content.tooltip)));
        self.toggle.set_text(content.toggle);
        self.shown = content;
    }
}

fn image(content: &TrayContent) -> Result<Icon, String> {
    Icon::from_rgba(tray::icon(content.indicator, 32), 32, 32).map_err(|e| e.to_string())
}

/// Windows が受け付ける、説明の長さの上限（127 文字）に収める
fn short(text: &str) -> String {
    if text.encode_utf16().count() <= 127 { text.into() } else { text.chars().take(60).chain(['…']).collect() }
}
