//! 画面とタスクトレイ。画像は target/screens/ に出す。

mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use egui::{Theme, ViewportCommand, ViewportId, vec2};
use egui_kittest::kittest::Queryable;
use kenbun::app::runtime::{App, CollectionCommand};
use kenbun::app::tray::{self, TrayCommand};
use kenbun::delivery::application::connection_service::Registration;
use kenbun::delivery::application::shipping_service::LinkState;
use kenbun::platform::web::Trust;
use kenbun::recording::domain::recording_state::Indicator;
use kenbun::retrospect::domain::ports::ResultDesk;
use kenbun::upkeep::application::uninstall::question_text;
use kenbun::upkeep::domain::installation::Remaining;
use kenbun::upkeep::presentation::setup_view::{SetupStage, setup_view};
use serde_json::{Value, json};
use support::pc::{Pc, deliver_until, register};
use support::screen::Screen;
use support::server::{KEY_A, KEY_B, MockServer};

const SIZE: egui::Vec2 = vec2(1180.0, 760.0);

fn activity(id: &str, from: &str, to: &str, title: &str, description: &str) -> Value {
    json!({ "activity_id": id, "started_at": from, "ended_at": to, "title": title, "description": description })
}

fn task(id: u32, title: &str, note: &str, date: &str, state: &str, origin: &str) -> (String, Value) {
    let id = format!("3f2b8a52-0f0e-4c57-9a55-3d5f3f1f0a{id:02}");
    let body = json!({
        "task_id": id, "change_number": 1, "title": title, "note": note, "planned_date": date,
        "state": state, "origin": origin, "created_at": format!("2027-01-15T00:00:{}Z", &id[34..]),
    });
    (id, body)
}

/// 今日の行った作業 2 件・やるべき作業 3 件が届いた PC。今は 2027 年 1 月 15 日 17 時
fn pc_with_results(server: &MockServer) -> (Pc, Arc<App>) {
    server.world().day = json!({
        "analysis_state": "in_progress", "analyzed_until": "2027-01-15T08:20:00Z",
        "activities": [
            activity("a1", "2027-01-15T00:05:00Z", "2027-01-15T01:40:00Z", "見積書の作成",
                "Excel で 3 社分の見積もりを比べ、保守費用の行を追加した。"),
            activity("a2", "2027-01-15T08:00:00Z", "2027-01-15T08:20:00Z", "週次の打ち合わせ",
                "Teams で進み具合を共有し、来週の担当を決めた。"),
        ],
    });
    server.world().tasks = [
        task(1, "見積書をお客さまに送る", "PDF にしてから送る", "2027-01-15", "open", "analysis"),
        task(2, "議事録を共有する", "", "2027-01-14", "open", "user"),
        task(3, "経費を精算する", "", "2027-01-15", "done", "user"),
    ]
    .into();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, server, KEY_A);
    pc.record_one(&app, 60);
    deliver_until(&pc, &app, "録画の送信", || !server.world().received.is_empty());
    (pc, app)
}

fn open_today(app: &Arc<App>, theme: Theme) -> Screen {
    let mut screen = Screen::open(app, theme, SIZE);
    screen.run_until(app, "今日の一覧", |h| {
        h.query_by_label("見積書の作成").is_some() && h.query_by_label("経費を精算する").is_some()
    });
    screen
}

#[test]
fn ac_0005_01_one_screen() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = open_today(&app, Theme::Light);
    let h = &screen.harness;
    let activities = ["見積書の作成", "週次の打ち合わせ"].iter().filter(|t| h.query_by_label(t).is_some()).count();
    let tasks = ["見積書をお客さまに送る", "議事録を共有する", "経費を精算する"]
        .iter()
        .filter(|t| h.query_by_label(t).is_some())
        .count();
    let actions: Vec<_> =
        ["検索する", "録画を見る", "設定"].into_iter().filter(|t| h.query_by_label(t).is_some()).collect();
    println!("実際: 行った作業={activities} 件、やるべき作業={tasks} 件、開く操作={actions:?}");
    assert_eq!((activities, tasks, actions.len()), (2, 3, 3));
    screen.save("today-light");
    let mut dark = open_today(&app, Theme::Dark);
    dark.save("today-dark");
}

#[test]
fn ac_0005_02_single_window_comes_to_front() {
    let pc = Pc::new(&Trust::System);
    let app = pc.open();
    let mut screen = Screen::open(&app, Theme::Light, SIZE);
    for press in 1..=2 {
        let ctx = screen.harness.ctx.clone();
        screen.harness.state_mut().handle(TrayCommand::Open, &ctx);
        screen.harness.step();
        let viewports = &screen.harness.output().viewport_output;
        let commands = &viewports[&ViewportId::ROOT].commands;
        let focused = commands.contains(&ViewportCommand::Visible(true)) && commands.contains(&ViewportCommand::Focus);
        println!("実際: {press} 回目：画面の数={}、手前に表示={focused}", viewports.len());
        assert_eq!(viewports.len(), 1);
        assert!(focused);
    }
}

#[test]
fn ac_0001_40_pause_from_tray() {
    let pc = Pc::new(&Trust::System);
    let app = pc.open();
    app.run_recording();
    let mut screen = Screen::open(&app, Theme::Light, SIZE);
    let mut seen = Vec::new();
    for _ in 0..2 {
        let ctx = screen.harness.ctx.clone();
        screen.harness.state_mut().handle(TrayCommand::TogglePause, &ctx);
        app.run_recording();
        let content = tray::content(&app.snapshot().recording);
        seen.push((content.tooltip.contains("停止中"), content.toggle));
    }
    println!("実際: 停止中か、メニューの項目={seen:?}");
    assert_eq!(seen, [(true, "記録を再開する"), (false, "記録を一時停止する")]);
}

#[test]
fn ac_0005_04_theme_follows_windows() {
    let pc = Pc::new(&Trust::System);
    let app = pc.open();
    let mut screen = Screen::open(&app, Theme::Light, SIZE);
    let light = screen.harness.ctx.global_style().visuals.panel_fill;
    screen.harness.input_mut().system_theme = Some(Theme::Dark);
    screen.harness.run_steps(3);
    let dark = screen.harness.ctx.global_style().visuals.panel_fill;
    println!("実際: 背景の色 ライト={light:?}、変えた後={dark:?}");
    assert!(light.r() > 200 && dark.r() < 60);
    screen.save("unregistered-dark");
}

/// 録画が残っていない作業には再生のボタンが無く、残っていないことを示す（AC-0008-12）
#[test]
fn activity_without_recording_cannot_be_played() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let screen = open_today(&app, Theme::Light);
    let button = screen.harness.query_by_label("再生：見積書の作成").is_some();
    let note = screen.harness.query_by_label("録画なし").is_some();
    println!("実際: 再生のボタン={button}、「録画なし」の表示={note}");
    assert!(!button && note);
}

#[test]
fn ac_0004_08_tray_shows_key_switch() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    let Registration::NeedsConsent { candidate, .. } = app.register(&server.host, KEY_B) else {
        panic!("同意を求めませんでした")
    };
    app.begin_switch(candidate);
    app.run_delivery();
    app.run_recording();
    let content = tray::content(&app.snapshot().recording);
    println!("実際: アイコンの説明={:?}", content.tooltip);
    assert!(content.tooltip.contains("停止中") && content.tooltip.contains("鍵の切り替えの準備をしています"));
}

#[test]
fn ac_0004_16_key_is_never_shown() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = open_today(&app, Theme::Light);
    screen.harness.get_by_label("設定").click();
    screen.harness.run_steps(4);
    let registered = screen.harness.query_by_label("「PC-A」として登録済みです").is_some();
    let shapes = format!("{:?}", screen.harness.output().shapes);
    let shown = shapes.contains(KEY_A);
    println!("実際: 登録済みと PC の名前の表示={registered}、鍵の表示={shown}");
    assert!(registered && !shown);
    // 登録し直す画面にも、前の鍵は出ない
    screen.harness.get_by_label("鍵を登録し直す").click();
    screen.harness.run_steps(4);
    assert!(!format!("{:?}", screen.harness.output().shapes).contains(KEY_A));
}

fn search_documents(app: &Arc<App>, server: &MockServer) -> Screen {
    server.world().hits = json!([
        { "kind": "activity", "title": "見積書の作成", "excerpt": "3 社分の見積もりを比べた。",
          "started_at": "2027-01-15T08:00:00Z", "ended_at": "2027-01-15T08:20:00Z" },
        { "kind": "document", "title": "見積書.xlsx", "excerpt": "保守費用 120,000 円",
          "source_path": "C:\\仕事\\見積書.xlsx", "at_source": true },
        { "kind": "document", "title": "旧見積書.xlsx", "excerpt": "保守費用 98,000 円",
          "source_path": "C:\\仕事\\旧見積書.xlsx", "at_source": false },
    ]);
    let mut screen = open_today(app, Theme::Light);
    screen.harness.get_by_label("作業や資料を探す").click();
    screen.harness.run_steps(2);
    screen.harness.get_by_label("作業や資料を探す").type_text("見積");
    screen.harness.run_steps(2);
    screen.harness.get_by_label("検索する").click();
    screen.run_until(app, "検索の結果", |h| h.query_by_label("旧見積書.xlsx").is_some());
    screen
}

#[test]
fn ac_0007_07_missing_source() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = search_documents(&app, &server);
    let shown = screen.harness.query_by_label("元の場所に無い").is_some();
    let buttons: Vec<bool> = screen
        .harness
        .get_all_by_label("フォルダーを開く")
        .map(|b| egui_kittest::kittest::NodeT::accesskit_node(&b).is_disabled())
        .collect();
    println!("実際: 元の場所に無いの表示={shown}、開く操作が選べない（資料ごと）={buttons:?}");
    assert!(shown);
    assert_eq!(buttons, [false, true]);
    // 行った作業は日時・題名・抜粋、資料は題名・抜粋・絶対パスが出る（AC-0007-01-RESULT）
    let expected = [
        "見積書の作成", "3 社分の見積もりを比べた。", "1 月 15 日（金） 17:00 〜 17:20",
        "見積書.xlsx", "保守費用 120,000 円", "C:\\仕事\\見積書.xlsx",
    ];
    let found: Vec<_> = expected.into_iter().filter(|t| screen.harness.query_by_label(t).is_some()).collect();
    println!("実際: 表示された内容={found:?}");
    assert_eq!(found, expected);
    screen.save("search");
}

#[test]
fn ac_0007_08_reveal_in_folder() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = search_documents(&app, &server);
    screen.harness.get_all_by_label("フォルダーを開く").next().unwrap().click();
    screen.harness.run_steps(3);
    let revealed = screen.desktop.revealed.lock().unwrap().clone();
    println!("実際: 選択して開いた資料={revealed:?}");
    assert_eq!(revealed, ["C:\\仕事\\見積書.xlsx"]);
}

#[test]
fn player_and_settings_pages() {
    let server = MockServer::start();
    let (pc, app) = pc_with_results(&server);
    let missing = pc.dir.path().join("移動したフォルダー");
    std::fs::create_dir_all(&missing).unwrap();
    app.collect(CollectionCommand::AddFolder(missing.display().to_string()));
    app.collect(CollectionCommand::AddFolder(pc.dir.path().display().to_string()));
    app.run_collection();
    std::fs::remove_dir(&missing).unwrap();
    app.collect(CollectionCommand::AddExtension("pdf".into()));
    app.run_collection();

    let mut screen = open_today(&app, Theme::Light);
    screen.save("folder-missing");
    screen.harness.get_by_label("再生：週次の打ち合わせ").click();
    screen.run_until(&app, "再生の画面", |h| h.query_by_label("10 秒進む").is_some());
    std::thread::sleep(std::time::Duration::from_millis(300));
    screen.save("player-short");
    screen.harness.get_by_label("今日の一覧に戻る").click();
    screen.harness.run_steps(3);
    screen.harness.get_by_label("設定").click();
    screen.harness.run_steps(3);
    screen.save("settings");
    assert!(screen.harness.query_by_label("場所を選び直す…").is_some());
}

/// 9 時から 17 時まで記録した日。モニター 2 台と、PC の音
/// インストールとアンインストールの画面。
#[test]
fn setup_pages() {
    let folder = r"C:\Users\user\AppData\Local\Kenbun";
    let remaining = Remaining { videos: 2, audios: 3, task_changes: 1, rejected_changes: 1 };
    let stages = [
        ("setup-install", SetupStage::ConfirmInstall, "インストールする"),
        ("setup-uninstall", SetupStage::ConfirmUninstall, "アンインストールする"),
        ("setup-working", SetupStage::Working("記録を停止しています。".into()), "しばらくお待ちください"),
        ("setup-remaining", SetupStage::AskRemaining(question_text(remaining, folder)), "残す"),
        ("setup-failed", SetupStage::Failed("動いている Kenbun を終了できませんでした".into()), "閉じる"),
    ];
    for (name, stage, expected) in stages {
        support::screen::save_page(name, egui::vec2(520.0, 330.0), expected, move |ui| {
            egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(24)).show(ui, |ui| {
                setup_view(ui, &stage);
            });
        });
    }
}

#[test]
fn busy_day() {
    let server = MockServer::start();
    let at = |hour: u32, minute: u32| format!("2027-01-{}T{:02}:{minute:02}:00Z", if hour < 9 { 14 } else { 15 }, (hour + 15) % 24);
    let works = [
        ((9, 5), (9, 40), "メールの確認と返信", "問い合わせ 3 件に返信し、1 件を担当へ回した。"),
        ((9, 45), (11, 10), "見積書の作成", "Excel で 3 社分の見積もりを比べ、保守費用の行を追加した。"),
        ((11, 15), (11, 55), "週次の打ち合わせ", "Teams で進み具合を共有し、来週の担当を決めた。"),
        ((13, 0), (13, 50), "障害の調査", "夜間のバッチが止まった原因を、ログから調べた。"),
        ((14, 0), (14, 45), "利用者向けの操作手順書の改訂と、画面の画像の差し替え", "Word の手順書の 3 章を直した。"),
        ((15, 0), (15, 40), "請求データの照合", "Excel の一覧と、システムの出力を突き合わせた。"),
        ((15, 50), (16, 20), "提案資料の作成", "PowerPoint に、費用と日程の 2 枚を追加した。"),
        ((16, 30), (16, 50), "議事録の作成", "打ち合わせの決定事項をまとめた。"),
    ];
    let activities: Vec<Value> = works
        .iter()
        .enumerate()
        .map(|(i, (from, to, title, text))| activity(&format!("a{i}"), &at(from.0, from.1), &at(to.0, to.1), title, text))
        .collect();
    server.world().day = json!({
        "analysis_state": "in_progress", "analyzed_until": "2027-01-15T07:50:00Z", "activities": activities,
    });
    server.world().tasks = [
        task(1, "見積書をお客さまに送る", "PDF にしてから送る", "2027-01-15", "open", "analysis"),
        task(2, "議事録を共有する", "", "2027-01-14", "open", "user"),
        task(3, "経費を精算する", "", "2027-01-15", "done", "user"),
        task(4, "夜間のバッチが止まった原因を報告書にまとめ、再発を防ぐ手順を運用の担当者と相談する", "", "2027-01-15", "open", "analysis"),
        task(5, "手順書のレビューを依頼する", "3 章だけでよい", "2027-01-15", "open", "user"),
        task(6, "来週の打ち合わせの部屋を予約する", "", "2027-01-15", "open", "analysis"),
        task(7, "提案資料を部長に見せる", "午前中に時間をもらう", "2027-01-16", "open", "user"),
    ]
    .into();
    let pc = Pc::new(&server.trust);
    *pc.devices.monitors.lock().unwrap() = 2;
    *pc.devices.speaker.lock().unwrap() = true;
    pc.time.0.store(-8 * 3_600_000, Ordering::SeqCst);
    let app = pc.open();
    register(&app, &server, KEY_A);
    for (minutes, rest) in [(65, 10), (45, 65), (50, 10), (45, 15), (40, 10), (30, 95)] {
        // 1 分ずつ進めて、テストを短くする
        for _ in 0..minutes {
            pc.time.0.fetch_add(60_000, Ordering::SeqCst);
            app.run_recording();
        }
        app.with_recording(|r| r.pause());
        pc.time.0.fetch_add(rest * 60_000, Ordering::SeqCst);
        app.with_recording(|r| r.resume());
    }
    deliver_until(&pc, &app, "録画の送信", || {
        !server.world().received.is_empty() && app.snapshot().shipping.waiting_recordings == 0
    });
    let mut screen = Screen::open(&app, Theme::Light, SIZE);
    screen.run_until(&app, "今日の一覧", |h| h.query_by_label("議事録の作成").is_some());
    screen.save("busy-day");
    screen.harness.get_by_label("明日").click();
    screen.run_until(&app, "明日の作業", |h| h.query_by_label("提案資料を部長に見せる").is_some());
    screen.save("tomorrow");
    screen.harness.get_by_label("再生：見積書の作成").click();
    screen.run_until(&app, "再生の画面", |h| h.query_by_label("モニター 2").is_some());
    std::thread::sleep(std::time::Duration::from_millis(300));
    screen.save("player");
}

#[test]
fn tasks_can_be_completed_and_undone() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = open_today(&app, Theme::Light);
    screen.harness.get_by_label("完了にする：見積書をお客さまに送る").click();
    screen.harness.run_steps(3);
    assert!(screen.harness.query_by_label("「見積書をお客さまに送る」を完了にしました").is_some());
    screen.save("undo");
    screen.harness.get_by_label("元に戻す").click();
    screen.harness.run_steps(3);
    assert!(screen.harness.query_by_label("完了にする：見積書をお客さまに送る").is_some());
    screen.harness.get_by_label("修正する：見積書をお客さまに送る").click();
    screen.harness.run_steps(3);
    screen.save("editing");
    let ctx = screen.harness.ctx.clone();
    screen.harness.state_mut().handle(TrayCommand::Quit, &ctx);
    screen.harness.run_steps(3);
    assert!(screen.harness.query_by_label("終了する").is_some());
    screen.save("quit");
}

/// タスクトレイから終了を選び、`answer` のボタンを押す。同意したら、本物と同じようにアプリを閉じる
fn answer_quit(answer: &str) -> (Pc, Arc<App>, bool) {
    let pc = Pc::new(&Trust::System);
    let app = pc.open();
    pc.record(&app, 10);
    let mut screen = Screen::open(&app, Theme::Light, SIZE);
    let ctx = screen.harness.ctx.clone();
    screen.harness.state_mut().handle(TrayCommand::Quit, &ctx);
    screen.harness.run_steps(3);
    screen.harness.get_by_label(answer).click();
    screen.harness.run_steps(3);
    let agreed = screen.agreed_to_quit.get();
    if agreed {
        app.close();
    }
    (pc, app, agreed)
}

#[test]
fn ac_0001_38_quit_agreed() {
    let (pc, app, agreed) = answer_quit("終了する");
    pc.record(&app, 10);
    let handed = app.library().segments().len();
    println!("実際: 終了する={agreed}、終了した={}、渡した録画={handed}", app.is_closing());
    assert_eq!((agreed, app.is_closing(), handed), (true, true, 1));
}

#[test]
fn ac_0001_39_quit_cancelled() {
    let (pc, app, agreed) = answer_quit("記録を続ける");
    pc.record(&app, 10);
    let during = app.library().segments().len();
    app.with_recording(|r| r.pause());
    let segments = app.library().segments();
    let seconds = (segments[0].ended_at - segments[0].started_at).num_seconds();
    println!("実際: 終了する={agreed}、途中で閉じた録画={during}、1 つの録画の長さ={seconds} 秒");
    assert_eq!((agreed, app.is_closing(), during, segments.len(), seconds), (false, false, 0, 1, 20));
}

#[test]
fn ac_0007_09_input_is_kept_when_offline() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = open_today(&app, Theme::Light);
    server.set_offline(true);
    screen.harness.get_by_label("作業や資料を探す").click();
    screen.harness.run_steps(2);
    screen.harness.get_by_label("作業や資料を探す").type_text("見積");
    screen.harness.run_steps(2);
    screen.harness.get_by_label("検索する").click();
    let message = "サーバーに接続できないため、検索できません";
    screen.run_until(&app, "検索できない説明", |h| h.query_by_label(message).is_some());
    let field = screen.harness.get_by_label("作業や資料を探す");
    let text = egui_kittest::kittest::NodeT::accesskit_node(&field).value();
    println!("実際: 説明={message:?}、入力欄={text:?}");
    assert_eq!(text.as_deref(), Some("見積"));
}

/// 送信の状態の表示。`banner` を含む文が出るまで待ち、画面に出ている文を返す
fn banner_text(app: &Arc<App>, banner: &str) -> String {
    let mut screen = Screen::open(app, Theme::Light, SIZE);
    screen.run_until(app, banner, |h| h.query_by_label_contains(banner).is_some());
    let labels: Vec<String> = ["送信", "鍵が無効", "登録する"]
        .into_iter()
        .flat_map(|t| screen.harness.query_all_by_label_contains(t).collect::<Vec<_>>())
        .filter_map(|n| egui_kittest::kittest::NodeT::accesskit_node(&n).label().or_else(|| egui_kittest::kittest::NodeT::accesskit_node(&n).value()))
        .collect();
    labels.join("／")
}

/// AC-0002-24-SHOW・AC-0002-25-OFFLINE・AC-0002-26-KEY
#[test]
fn ac_0002_24_delay_offline_and_key_are_told_apart() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    app.with_recording(|r| r.pause());
    server.world().busy_kind = Some("screen_video".into());
    for _ in 0..2 {
        app.with_recording(|r| r.resume());
        pc.record(&app, 5);
        app.with_recording(|r| r.pause());
    }
    pc.time.0.fetch_add(15 * 60_000, Ordering::SeqCst);
    deliver_until(&pc, &app, "遅れ", || app.snapshot().shipping.delayed == 2);
    let delayed = banner_text(&app, "送信が遅れています");
    println!("実際: 接続できている={delayed}");
    assert!(delayed.contains("2 件"));

    server.set_offline(true);
    deliver_until(&pc, &app, "オフライン", || app.snapshot().shipping.link == LinkState::Offline);
    let offline = banner_text(&app, "サーバーに接続できません");
    println!("実際: 接続できない={offline}");
    assert!(offline.contains("送信待ち 2 件") && !offline.contains("遅れて"));
    // 一時停止しているので、記録を続けているとは示さない
    assert!(!offline.contains("記録は続けて"));

    server.set_offline(false);
    server.world().is_revoked = true;
    deliver_until(&pc, &app, "鍵の無効", || app.snapshot().shipping.link == LinkState::KeyRejected);
    let rejected = banner_text(&app, "鍵が無効になった");
    println!("実際: 鍵が無効={rejected}");
    assert!(rejected.contains("送信待ち 2 件") && !rejected.contains("遅れて"));
}

#[test]
fn ac_0002_27_rejected_is_not_shown_as_delay() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    server.world().refused_kind = Some("screen_video".into());
    pc.record(&app, 5);
    app.with_recording(|r| r.pause());
    pc.time.0.fetch_add(20 * 60_000, Ordering::SeqCst);
    deliver_until(&pc, &app, "拒否", || app.snapshot().shipping.rejected.len() == 1);
    let text = banner_text(&app, "送信できない記録が 1 件");
    println!("実際: {text}");
    assert!(!text.contains("遅れて"));
}

#[test]
fn ac_0004_21_unregistered_prompt_is_shown() {
    let pc = Pc::new(&Trust::System);
    let app = pc.open();
    pc.record_one(&app, 5);
    app.run_delivery();
    let text = banner_text(&app, "サーバーを登録すると、送信して");
    println!("実際: {text}、記録={:?}", app.snapshot().recording.indicator());
    assert!(text.contains("送信待ち 1 件") && text.contains("登録する"));
    assert_eq!(app.snapshot().recording.indicator(), Indicator::Recording);
}

/// 設定を開き、明日の作業を選んだまま閉じても、次に開くと今日の画面になる（REQ-0005-01）
#[test]
fn reopening_starts_from_today() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = open_today(&app, Theme::Light);
    screen.harness.get_by_label("明日").click();
    screen.harness.run_steps(3);
    assert!(screen.harness.query_by_label("それより前の日の残り").is_some());
    screen.harness.get_by_label("設定").click();
    screen.harness.run_steps(3);
    let ctx = screen.harness.ctx.clone();
    screen.harness.state_mut().hide(&ctx);
    screen.harness.state_mut().handle(TrayCommand::Open, &ctx);
    screen.harness.run_steps(3);
    let is_today = screen.harness.query_by_label("やったこと").is_some();
    let is_tomorrow = screen.harness.query_by_label("それより前の日の残り").is_some();
    println!("実際: 今日の一覧={is_today}、明日の作業={is_tomorrow}");
    assert!(is_today && !is_tomorrow);
}

#[test]
fn ac_0006_07_blank_title_is_explained() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = open_today(&app, Theme::Light);
    let enter = |screen: &mut Screen, field: &str, text: &str| {
        screen.harness.get_by_label(field).click();
        screen.harness.run_steps(2);
        screen.harness.get_by_label(field).type_text(text);
        screen.harness.run_steps(2);
    };
    enter(&mut screen, "作業を追加", "　");
    screen.harness.get_by_label("追加").click();
    screen.harness.run_steps(3);
    let shown = screen.harness.query_by_label("題名を入力してください").is_some();
    println!("実際: 説明の表示={shown}、変更の数={}", app.pending_changes().len());
    assert!(shown && app.pending_changes().is_empty());
    // 補足も一緒に追加できる
    enter(&mut screen, "作業を追加", "電話する");
    enter(&mut screen, "補足（任意）", "午後に");
    screen.save("adding");
    screen.harness.get_by_label("追加").click();
    screen.harness.run_steps(3);
    let added: Vec<_> = app.pending_changes().into_iter().map(|c| (c.title, c.note)).collect();
    println!("実際: 追加した作業={added:?}");
    assert_eq!(added, [("電話する".to_string(), "午後に".to_string())]);
}

/// 更新を選ぶと、やったことと、やるべき作業を受け取り直す（REQ-0005-05・REQ-0006-09）。
/// 修正していた作業が無くなったら、修正をやめて示す
#[test]
fn refresh_button_receives_again() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = open_today(&app, Theme::Light);
    screen.harness.get_by_label("修正する：見積書をお客さまに送る").click();
    screen.harness.run_steps(3);
    server.world().day["activities"][0]["title"] = json!("新しい作業");
    server.world().tasks = [task(4, "新しい候補", "", "2027-01-15", "open", "analysis")].into();
    screen.harness.get_by_label("更新").click();
    screen.run_until(&app, "受け取り直した内容", |h| {
        h.query_by_label("新しい作業").is_some() && h.query_by_label("新しい候補").is_some()
    });
    let message = "修正していた「見積書をお客さまに送る」が一覧から無くなったため、修正をやめました";
    let (told, editing) =
        (screen.harness.query_by_label(message).is_some(), screen.harness.query_by_label("保存").is_some());
    println!("実際: 修正をやめた説明={told}、修正の欄={editing}");
    assert!(told && !editing);
}

/// AC-0006-26-SHOWN・AC-0006-28-ACK：断られた変更の内容をすべて示し、確認すると消える
#[test]
fn refused_change_is_shown_until_confirmed() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = open_today(&app, Theme::Light);
    server.world().failures.entry("作業の変更").or_default().push_back(support::server::error(400, "invalid_request"));
    screen.harness.get_by_label("完了にする：見積書をお客さまに送る").click();
    let title = "「見積書をお客さまに送る」の変更は反映されませんでした";
    screen.run_until(&app, "断られた変更", |h| h.query_by_label_contains(title).is_some());
    let shown = |screen: &Screen| {
        [title, "行う日：1 月 15 日（金）　状態：完了", "補足：PDF にしてから送る"]
            .map(|t| screen.harness.query_by_label_contains(t).is_some())
    };
    let before = shown(&screen);
    screen.save("refused-change");
    screen.harness.get_by_label("確認した").click();
    screen.harness.run_steps(3);
    let after = shown(&screen);
    println!("実際: 題名・行う日と状態・補足の表示={before:?}、確認した後={after:?}");
    assert_eq!((before, after), ([true; 3], [false; 3]));
}

#[test]
fn ac_0004_04_input_is_kept() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    server.set_offline(true);
    let mut screen = Screen::open(&app, Theme::Light, SIZE);
    screen.harness.get_by_label("設定").click();
    screen.harness.run_steps(3);
    let fields = [("例：kenbun.example.com", server.host.as_str()), ("発行した鍵を貼り付ける", KEY_A)];
    for (field, text) in fields {
        screen.harness.get_by_label(field).click();
        screen.harness.run_steps(2);
        screen.harness.get_by_label(field).type_text(text);
        screen.harness.run_steps(2);
    }
    screen.harness.get_by_label("登録する").click();
    screen.run_until(&app, "接続できない説明", |h| h.query_by_label_contains("接続できません").is_some());
    let left = fields.map(|(field, _)| {
        let node = screen.harness.get_by_label(field);
        egui_kittest::kittest::NodeT::accesskit_node(&node).value().unwrap_or_default().chars().count()
    });
    println!("実際: 登録={:?}、残っている文字の数={left:?}", app.snapshot().shipping.link);
    assert_eq!(left, fields.map(|(_, text)| text.chars().count()));
    assert_eq!(app.snapshot().shipping.link, LinkState::Unregistered);
}

/// AC-0008-06-NO-MIC・AC-0008-07-NONE・AC-0008-08-SKIP・AC-0008-11-JUMP の、画面での示し方
#[test]
fn player_explains_missing_recordings() {
    let server = MockServer::start();
    server.world().day = json!({
        "analysis_state": "up_to_date", "analyzed_until": "2027-01-15T09:00:00Z",
        "activities": [activity("a1", "2027-01-15T08:01:00Z", "2027-01-15T08:04:00Z", "最初の作業", ""),
            activity("a2", "2027-01-15T08:20:00Z", "2027-01-15T08:44:00Z", "途中からの作業", "")],
    });
    let pc = Pc::new(&server.trust);
    *pc.devices.speaker.lock().unwrap() = true;
    let app = pc.open();
    register(&app, &server, KEY_A);
    // 17:00 から 5 分と、17:40 から 5 分
    pc.record(&app, 300);
    app.with_recording(|r| r.pause());
    pc.time.0.store(40 * 60_000, Ordering::SeqCst);
    app.with_recording(|r| r.resume());
    pc.record(&app, 300);
    app.with_recording(|r| r.pause());
    let mut screen = Screen::open(&app, Theme::Light, SIZE);
    screen.run_until(&app, "今日の一覧", |h| h.query_by_label("再生：最初の作業").is_some());
    let has = |screen: &Screen, text: &str| screen.harness.query_by_label_contains(text).is_some();

    screen.harness.get_by_label("再生：最初の作業").click();
    screen.harness.run_steps(3);
    let opened = has(&screen, "17:01:00") && has(&screen, "マイク：録音なし") && !has(&screen, "PC の音：録音なし");
    println!("実際: 作業の始まりの時刻から始まり、マイクの録音が無いと示す={opened}");
    assert!(opened);
    // 17:05 で途切れ、次の記録に進む
    pc.time.0.fetch_add(4 * 60_000 + 1_000, Ordering::SeqCst);
    screen.harness.run_steps(3);
    let skipped = has(&screen, "分を飛ばしました") && has(&screen, "17:40:0");
    screen.save("player-skipped");
    println!("実際: 飛ばした長さを示して、次の記録から続ける={skipped}");
    assert!(skipped);
    // 帯の中央の 17:30 には、記録が無い
    screen.harness.get_by_label("再生する時刻（1 時間）").click();
    screen.harness.run_steps(3);
    let nearest = has(&screen, "この時刻の記録は残っていません。いちばん近い記録は 1 月 15 日（金） 17:40 です");
    println!("実際: いちばん近い記録の日時={nearest}");
    assert!(nearest);
    // 17:20 に始めた作業は、17:40 からしか残っていない（AC-0008-14-LATE）
    screen.harness.get_by_label("今日の一覧に戻る").click();
    screen.harness.run_steps(3);
    screen.harness.get_by_label("再生：途中からの作業").click();
    screen.harness.run_steps(3);
    let late = has(&screen, "17:20 から 17:40 までの記録はありません") && has(&screen, "17:40:0");
    screen.save("player-late");
    println!("実際: 残っているところから始め、無い時間を示す={late}");
    assert!(late);
}

#[test]
fn broken_picture_is_explained() {
    let server = MockServer::start();
    let (_pc, app) = pc_with_results(&server);
    let mut screen = open_today(&app, Theme::Light);
    screen.desktop.is_broken.store(true, Ordering::SeqCst);
    screen.harness.get_by_label("録画を見る").click();
    screen.run_until(&app, "取り出せない説明", |h| h.query_by_label("この時刻の画像を取り出せません").is_some());
}
