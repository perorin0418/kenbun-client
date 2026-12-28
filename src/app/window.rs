//! 1 つだけの画面。今日の一覧から、検索・再生・設定に移る。

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use egui::{Align, Frame, Key, Layout, Margin, Ui, ViewportCommand, vec2};

use super::parts::Desktop;
use super::runtime::{App, CollectionCommand, Snapshot};
use super::tray::{TrayCommand, indicator_text};
use crate::delivery::application::shipping_service::LinkState;
use crate::delivery::presentation::server_settings::{ServerAction, ServerSettings};
use crate::delivery::presentation::shipping_banner::shipping_banner;
use crate::gathering::presentation::folder_settings::{FolderAction, FolderSettings};
use crate::platform::look::{
    Icon, Tone, banner, colors, icon_button, strong, text_field, weak,
};
use crate::recording::application::recording_service::RecordingService;
use crate::recording::domain::recording_state::{Indicator, StopReason};
use crate::recording::presentation::quit_dialog::{QuitAnswer, quit_dialog};
use crate::retrospect::application::player_service::{PlayStart, PlayerService, first_recording, latest_recording};
use crate::retrospect::application::today_service::TodayService;
use crate::retrospect::domain::carried_values::RecordedSegment;
use crate::retrospect::domain::ports::ResultDesk;
use crate::retrospect::presentation::day_pane::day_pane;
use crate::retrospect::presentation::player_view::{PlayerView, no_recording_text};
use crate::retrospect::presentation::search_view::{SearchAction, SearchView};
use crate::retrospect::presentation::tasks_pane::TasksPane;

const SEGMENTS_REFRESH_MS: i64 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Today,
    Search,
    Player,
    Settings,
}

pub struct MainWindow {
    app: Arc<App>,
    desktop: Arc<dyn Desktop>,
    page: Page,
    /// 再生を閉じたときに戻る画面
    before_player: Page,
    today: TodayService,
    tasks: TasksPane,
    query: String,
    search: SearchView,
    player: Option<PlayerView>,
    server: ServerSettings,
    folders: FolderSettings,
    commands: (Sender<CollectionCommand>, Receiver<CollectionCommand>),
    message: Option<String>,
    asking_quit: bool,
    segments: Vec<RecordedSegment>,
    segments_at: Option<i64>,
}

impl MainWindow {
    pub fn new(app: Arc<App>, desktop: Arc<dyn Desktop>) -> Self {
        let today = TodayService::new(app.clone(), app.wall_clock());
        Self {
            app,
            desktop,
            page: Page::Today,
            before_player: Page::Today,
            today,
            tasks: TasksPane::default(),
            query: String::new(),
            search: SearchView::default(),
            player: None,
            server: ServerSettings::default(),
            folders: FolderSettings::default(),
            commands: channel(),
            message: None,
            asking_quit: false,
            segments: Vec::new(),
            segments_at: None,
        }
    }

    /// タスクトレイの操作。画面は 1 つだけで、開いていれば手前に出す。
    pub fn handle(&mut self, command: TrayCommand, ctx: &egui::Context) {
        match command {
            TrayCommand::TogglePause => {
                self.toggle_pause();
                return;
            }
            TrayCommand::Quit => self.asking_quit = true,
            TrayCommand::Open => self.today.refresh(),
        }
        for command in [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus] {
            ctx.send_viewport_cmd(command);
        }
    }

    /// 閉じるボタンを押された。記録は続けたまま、画面だけを隠す。
    pub fn hide(&mut self, ctx: &egui::Context) {
        self.close_player();
        // 次にアイコンを押したときは、今日の一覧から始める。修正の途中の作業は消さない
        self.page = Page::Today;
        self.today.back_to_today(self.tasks.is_editing());
        ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    /// 終了を選んで同意したら真を返す。
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        self.today.tick();
        self.refresh_segments();
        while let Ok(command) = self.commands.1.try_recv() {
            self.app.collect(command);
        }
        let state = self.app.snapshot();
        self.show_header(ui, &state);
        egui::CentralPanel::default().frame(Frame::new().inner_margin(Margin::symmetric(20, 14))).show(ui, |ui| {
            self.show_banners(ui, &state);
            match self.page {
                Page::Today => self.show_today(ui, state.shipping.link != LinkState::Unregistered),
                Page::Search => self.show_search(ui),
                Page::Player => self.show_player(ui),
                Page::Settings => self.show_settings(ui, &state),
            }
        });
        // 記録や送信の状態の変化を、1 秒以内に示す
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        self.asking_quit && self.ask_quit(ui.ctx())
    }

    fn refresh_segments(&mut self) {
        let now = self.app.clock().elapsed_ms();
        if self.segments_at.is_none_or(|last| now - last >= SEGMENTS_REFRESH_MS) {
            self.segments = self.app.library().segments();
            self.segments_at = Some(now);
        }
    }

    fn toggle_pause(&mut self) {
        self.app.with_recording(RecordingService::toggle_pause);
    }

    fn show_header(&mut self, ui: &mut Ui, state: &Snapshot) {
        let p = colors(ui);
        let frame = Frame::new().fill(p.surface).inner_margin(Margin::symmetric(20, 10));
        egui::Panel::top("header").frame(frame).resizable(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.page == Page::Today {
                    ui.label(strong("Kenbun", 18.0).color(p.accent));
                } else if icon_button(ui, Icon::Back, "今日の一覧に戻る").clicked() {
                    self.leave();
                }
                ui.add_space(8.0);
                self.show_recording(ui, state);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, Icon::Settings, "設定").clicked() {
                        self.close_player();
                        self.page = Page::Settings;
                    }
                    if ui.button("録画を見る").clicked() {
                        self.open_latest(ui.ctx());
                    }
                    let search = icon_button(ui, Icon::Search, "検索する").clicked();
                    let width = (ui.available_width() - 8.0).clamp(120.0, 300.0);
                    let field = text_field(ui, &mut self.query, "作業や資料を探す", width);
                    if search || (field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) {
                        self.close_player();
                        self.page = Page::Search;
                        let desk: Arc<dyn ResultDesk> = self.app.clone();
                        self.search.start(desk, &self.query, ui.ctx());
                    }
                });
            });
        });
    }

    fn show_recording(&mut self, ui: &mut Ui, state: &Snapshot) {
        let p = colors(ui);
        let indicator = state.recording.indicator();
        let color = match indicator {
            Indicator::Recording => p.danger,
            Indicator::PartiallyRecording => p.warn,
            Indicator::Stopped => p.weak,
        };
        let (rect, _) = ui.allocate_exact_size(vec2(12.0, 12.0), egui::Sense::hover());
        if indicator == Indicator::Stopped {
            ui.painter().rect_filled(rect.shrink(1.0), 2.0, color);
        } else {
            ui.painter().circle_filled(rect.center(), 5.5, color);
        }
        let explanations = state.recording.explanations().join("、");
        let label = ui.label(strong(indicator_text(indicator), 14.0));
        if !explanations.is_empty() {
            label.on_hover_text(explanations);
        }
        let paused = state.recording.stop_reasons.contains(&StopReason::PausedByUser);
        if ui.button(if paused { "再開する" } else { "一時停止" }).clicked() {
            self.toggle_pause();
        }
    }

    fn show_banners(&mut self, ui: &mut Ui, state: &Snapshot) {
        if let Some(message) = self.message.clone()
            && banner(ui, Tone::Warn, &message, Some("閉じる"))
        {
            self.message = None;
        }
        let reasons = state.recording.explanations();
        if !reasons.is_empty() {
            let tone = if state.recording.indicator() == Indicator::Stopped { Tone::Plain } else { Tone::Warn };
            banner(ui, tone, &format!("{}：{}", indicator_text(state.recording.indicator()), reasons.join("、")), None);
        }
        if matches!(self.page, Page::Settings | Page::Player) {
            return;
        }
        let mut open_settings = shipping_banner(ui, &state.shipping);
        let lost: Vec<_> = state.folders.iter().filter(|f| f.problem().is_some()).collect();
        if let Some(first) = lost.first() {
            let name = first.path().rsplit(['\\', '/']).find(|n| !n.is_empty()).unwrap_or(first.path());
            let others = if lost.len() > 1 { format!("など {} 件", lost.len()) } else { String::new() };
            let text = format!("フォルダー「{name}」{others}を開けないため、この中の新しい資料を集められません。");
            open_settings |= banner(ui, Tone::Warn, &text, Some("設定を開く"));
        }
        if state.documents_waiting_for_space > 0 {
            let text = format!("空き容量を待っている資料が {} 件あります。", state.documents_waiting_for_space);
            banner(ui, Tone::Warn, &text, None);
        }
        if open_settings {
            self.close_player();
            self.page = Page::Settings;
        }
    }

    fn show_today(&mut self, ui: &mut Ui, registered: bool) {
        ui.add_space(4.0);
        let mut play = None;
        let gap = 24.0;
        let left = ((ui.available_width() - gap) * 0.54).floor();
        let right = ui.available_width() - gap - left;
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(vec2(left, height), Layout::top_down(Align::LEFT), |ui| {
                ui.set_width(left);
                ui.spacing_mut().item_spacing.x = 8.0;
                let segments = &self.segments;
                play = day_pane(ui, &mut self.today, registered, &|from, to| first_recording(segments, from, to));
            });
            ui.add_space(gap);
            ui.allocate_ui_with_layout(vec2(right, height), Layout::top_down(Align::LEFT), |ui| {
                ui.set_width(right);
                ui.spacing_mut().item_spacing.x = 8.0;
                self.tasks.show(ui, &mut self.today, registered);
            });
        });
        if let Some(start) = play {
            self.open_player(start, ui.ctx());
        }
    }

    fn show_search(&mut self, ui: &mut Ui) {
        let segments = &self.segments;
        let action = self.search.show(ui, &|from, to| first_recording(segments, from, to));
        match action {
            Some(SearchAction::Play(start)) => self.open_player(start, ui.ctx()),
            Some(SearchAction::Reveal(path)) => self.desktop.reveal(&path),
            None => {}
        }
    }

    fn show_player(&mut self, ui: &mut Ui) {
        if let Some(player) = &mut self.player {
            player.show(ui, &self.segments, self.today.today());
        }
    }

    fn show_settings(&mut self, ui: &mut Ui, state: &Snapshot) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let width = ui.available_width().min(760.0);
            let left = ((ui.available_width() - width) / 2.0).floor();
            ui.horizontal_top(|ui| {
            ui.add_space(left);
            ui.vertical(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.label(strong("設定", 18.0));
            let action = self.server.show(ui, &state.connection, &state.shipping, state.switch.as_ref());
            if let Some(action) = action {
                self.apply_server(action, ui.ctx());
            }
            let waiting = state.documents_waiting_for_space;
            if let Some(action) = self.folders.show(ui, &state.settings, &state.folders, waiting) {
                self.apply_folder(action, ui.ctx());
            }
            weak(ui, format!("Kenbun {}　記録の保存先：{}", env!("CARGO_PKG_VERSION"), self.app.folder().root().display()));
            });
            });
        });
    }

    fn apply_server(&mut self, action: ServerAction, ctx: &egui::Context) {
        match action {
            ServerAction::Register { host, key } => {
                let (sender, receiver) = channel();
                self.server.wait_for(receiver);
                let (app, ctx) = (self.app.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let _ = sender.send(app.register(&host, &key));
                    ctx.request_repaint();
                });
            }
            ServerAction::BeginSwitch(candidate) => self.app.begin_switch(candidate),
            ServerAction::CancelSwitch => self.app.cancel_switch(),
            ServerAction::DismissSwitchResult => self.app.dismiss_switch_result(),
            ServerAction::Resend(id) => self.app.resend(&id),
            ServerAction::Discard(id) => self.message = self.app.discard(&id).err(),
        }
    }

    fn apply_folder(&mut self, action: FolderAction, ctx: &egui::Context) {
        let command = match action {
            FolderAction::Add => return self.pick_folder(ctx, CollectionCommand::AddFolder),
            FolderAction::Relocate(from) => {
                return self.pick_folder(ctx, move |to| CollectionCommand::Relocate { from, to });
            }
            FolderAction::Remove(path) => CollectionCommand::RemoveFolder(path),
            FolderAction::ConfirmGone(path) => CollectionCommand::ConfirmGone(path),
            FolderAction::AddExtension(extension) => CollectionCommand::AddExtension(extension),
            FolderAction::RemoveExtension(extension) => CollectionCommand::RemoveExtension(extension),
        };
        self.app.collect(command);
    }

    fn pick_folder(&self, ctx: &egui::Context, then: impl FnOnce(String) -> CollectionCommand + Send + 'static) {
        let (desktop, sender, ctx) = (self.desktop.clone(), self.commands.0.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Some(folder) = desktop.pick_folder() {
                let _ = sender.send(then(folder));
                ctx.request_repaint();
            }
        });
    }

    // ---- 再生

    /// いちばん新しい記録を開く。
    fn open_latest(&mut self, ctx: &egui::Context) {
        match latest_recording(&self.segments) {
            Some(at) => self.open_player(PlayStart { at, missing_from: None }, ctx),
            None => self.message = Some("見られる記録は、まだありません。10 分ごとに区切って保存します。".into()),
        }
    }

    fn open_player(&mut self, start: PlayStart, ctx: &egui::Context) {
        self.close_player();
        let audio = self.desktop.audio_player();
        match PlayerService::open(self.app.library(), audio, self.app.wall_clock(), start.at) {
            Ok(mut player) => {
                player.play();
                self.player = Some(PlayerView::new(player, start, self.desktop.picture_decoder(), ctx));
                self.before_player = self.page;
                self.page = Page::Player;
            }
            Err(e) => self.message = Some(no_recording_text(e)),
        }
    }

    fn close_player(&mut self) {
        // 捨てるときに、借りた記録を返す
        if self.player.take().is_some() {
            self.page = self.before_player;
        }
    }

    fn leave(&mut self) {
        if self.page == Page::Player { self.close_player() } else { self.page = Page::Today }
    }

    fn ask_quit(&mut self, ctx: &egui::Context) -> bool {
        let warning = self.tasks.is_editing().then_some("修正の途中の作業は、保存されません。");
        let answer = quit_dialog(ctx, warning);
        if answer == Some(QuitAnswer::KeepRecording) {
            self.asking_quit = false;
        }
        answer == Some(QuitAnswer::Quit)
    }
}
