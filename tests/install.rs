//! インストールとアンインストール。

mod support;

use std::fs;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use chrono::{TimeZone, Utc};
use kenbun::app::runtime::{App, CollectionCommand, Startup};
use kenbun::app::setup::{self, SetupFinish};
use kenbun::app::uninstall_steps::AppUninstall;
use kenbun::delivery::application::connection_service::Registration;
use kenbun::delivery::domain::task::TaskState;
use kenbun::platform::web::Trust;
use kenbun::retrospect::domain::ports::ResultDesk;
use kenbun::retrospect::domain::task_change::TaskChange;
use kenbun::upkeep::application::uninstall::{Choice, Prepared, decide, finish, question_text};
use kenbun::upkeep::domain::installation::Remaining;
use kenbun::upkeep::infrastructure::program_disk::{deletion_command, retire_program};
use support::pc::{Pc, begin_uninstall, deliver_until, register};
use support::server::{KEY_A, KEY_B, MockServer};

fn change() -> TaskChange {
    TaskChange {
        task_id: "3f2b8a52-0f0e-4c57-9a55-3d5f3f1f0a01".into(),
        change_number: 1,
        title: "見積書を送る".into(),
        note: String::new(),
        planned_date: "2027-01-16".parse().unwrap(),
        state: TaskState::Open,
        created_at: Utc.with_ymd_and_hms(2027, 1, 15, 1, 0, 0).unwrap(),
    }
}

/// 送信済みの録画 1 件、未送信の録画 1 件・送信できない録画 1 件・未送信の録音 1 件・変更 1 件がある PC
fn pc_with_leftovers(server: &MockServer) -> (Pc, Arc<App>) {
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, server, KEY_A);
    pc.record_one(&app, 3);
    deliver_until(&pc, &app, "送信済みにする録画", || server.world().received.len() == 1);
    // 録画は断られ、録音は混み合っていて送れない
    server.world().refused_kind = Some("screen_video".into());
    server.world().busy_kind = Some("system_audio".into());
    *pc.devices.speaker.lock().unwrap() = true;
    pc.record(&app, 5);
    app.with_recording(|r| r.pause());
    *pc.devices.speaker.lock().unwrap() = false;
    app.with_recording(|r| r.resume());
    pc.record(&app, 3);
    deliver_until(&pc, &app, "断られる録画", || {
        let status = app.snapshot().shipping;
        !status.rejected.is_empty()
    });
    server.set_offline(true);
    ResultDesk::change(&*app, change()).unwrap();
    (pc, app)
}

/// 件数を数えやすいように、録画を 1 件だけ残した PC
fn pc_with_unsent(server: &MockServer, count: usize) -> (Pc, Arc<App>) {
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, server, KEY_A);
    server.set_offline(true);
    for _ in 1..count {
        pc.record_one(&app, 3);
    }
    pc.record(&app, 3);
    (pc, app)
}

#[track_caller]
fn asked(prepared: Prepared) -> Remaining {
    match prepared {
        Prepared::MustAsk(remaining) => remaining,
        Prepared::Uninstalled => panic!("確認せずに削除しました"),
    }
}

#[test]
fn ac_0010_01_no_admin_rights() {
    // アプリとインストーラーは同じ 1 つの実行ファイルなので、指定も 1 つ
    let manifest = fs::read_to_string("packaging/kenbun.manifest").unwrap();
    let level = manifest.split("requestedExecutionLevel level=\"").nth(1).unwrap().split('"').next().unwrap();
    let pc = Pc::new(&Trust::System);
    let place = pc.installation();
    let inside = [place.program(), place.data_dir().to_path_buf()].iter().all(|p| p.starts_with(pc.dir.path()));
    println!("実際: 権限={level}、保存先が利用者のフォルダーの中={inside}");
    assert_eq!(level, "asInvoker");
    assert!(inside);
}

#[test]
fn ac_0010_02_autostart_after_install() {
    let pc = Pc::new(&Trust::System);
    let installer = pc.dir.path().join("kenbun-setup.exe");
    fs::write(&installer, b"program").unwrap();
    // 2 回インストールしても 1 件だけ
    for _ in 0..2 {
        setup::install(&installer, &pc.installation(), &*pc.registry).unwrap();
    }
    let entries = pc.registry.autostart();
    println!("実際: 自動起動の登録={entries:?}");
    assert_eq!(entries, [format!("\"{}\" --background", pc.installation().program().display())]);
    assert_eq!(fs::read(pc.installation().program()).unwrap(), b"program");
}

#[test]
fn ac_0010_03_no_autostart_after_uninstall() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let installer = pc.dir.path().join("kenbun-setup.exe");
    fs::write(&installer, b"program").unwrap();
    setup::install(&installer, &pc.installation(), &*pc.registry).unwrap();
    let app = pc.open();
    register(&app, &server, KEY_A);
    assert_eq!(begin_uninstall(&pc, &app), Prepared::Uninstalled);
    // 途中で失敗してもやり直せるように、登録は最後に消える
    assert_eq!(pc.registry.autostart().len(), 1);
    drop(app);
    finish(&SetupFinish { installation: &pc.installation(), registry: &*pc.registry }, Choice::Delete).unwrap();
    let left = pc.registry.0.lock().unwrap().len();
    println!("実際: 自動起動の登録={:?}、残っている登録={left}", pc.registry.autostart());
    assert_eq!(left, 0);
}

#[test]
fn ac_0010_04_everything_is_sent_then_deleted() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let work = pc.dir.path().join("仕事");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("メモ.txt"), "打ち合わせ").unwrap();
    let app = pc.open();
    register(&app, &server, KEY_A);
    app.collect(CollectionCommand::AddFolder(work.display().to_string()));
    app.run_collection();
    pc.record(&app, 5);

    let prepared = begin_uninstall(&pc, &app);
    let mut kinds: Vec<_> = {
        let world = server.world();
        world.received.iter().map(|id| world.started[id]["kind"].as_str().unwrap().to_string()).collect()
    };
    kinds.sort();
    let left = [pc.files("recordings"), pc.files("copies")].concat();
    println!("実際: 結果={prepared:?}、送られたもの={kinds:?}、残ったファイル={left:?}");
    assert_eq!(prepared, Prepared::Uninstalled);
    assert_eq!(kinds, ["document", "screen_video"]);
    assert!(left.is_empty());
    assert!(!pc.data().join("device-key.bin").exists());
    // 保存した内容からも消えている
    drop(app);
    let app = pc.open();
    assert!(!app.is_registered());
    assert!(app.snapshot().settings.folders().is_empty());
    assert_eq!(app.snapshot().shipping.waiting_recordings, 0);
    assert!(app.library().segments().is_empty());
    drop(app);
    finish(&SetupFinish { installation: &pc.installation(), registry: &*pc.registry }, Choice::Delete).unwrap();
    assert!(!pc.data().exists());
    assert!(work.join("メモ.txt").exists());
}

/// 録画が無くても、送れる資料と通知は送ってから削除する
#[test]
fn documents_are_sent_before_deleting() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let work = pc.dir.path().join("仕事");
    fs::create_dir_all(&work).unwrap();
    for name in ["1.txt", "2.txt", "3.txt", "4.txt"] {
        fs::write(work.join(name), name).unwrap();
    }
    let app = pc.open();
    app.with_recording(|r| r.pause());
    register(&app, &server, KEY_A);
    app.collect(CollectionCommand::AddFolder(work.display().to_string()));
    app.run_collection();
    assert_eq!(begin_uninstall(&pc, &app), Prepared::Uninstalled);
    assert_eq!(server.world().received.len(), 4);
}

/// 送信と保管に渡せない録画も、確認せずには削除しない
#[test]
fn recording_that_cannot_be_handed_over_is_counted() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    pc.record(&app, 3);
    let file = pc.files("recordings").remove(0);
    let hidden = file.with_extension("hidden");
    fs::rename(&file, &hidden).unwrap();
    fs::create_dir(&file).unwrap(); // 読めないファイルの代わり
    let remaining = asked(begin_uninstall(&pc, &app));
    println!("実際: 残り={remaining:?}");
    assert_eq!(remaining, Remaining { videos: 1, audios: 0, task_changes: 0, rejected_changes: 0 });
}

/// 名前を変えた実行ファイルだけを削除し、再びインストールしたものには触れない
#[test]
fn retired_program_is_apart_from_a_new_one() {
    let pc = Pc::new(&Trust::System);
    let place = pc.installation();
    let installer = pc.dir.path().join("kenbun-setup.exe");
    fs::write(&installer, b"program").unwrap();
    setup::install(&installer, &place, &*pc.registry).unwrap();
    let retired = retire_program(&place).unwrap();
    assert!(!place.program().exists() && retired.exists());
    setup::install(&installer, &place, &*pc.registry).unwrap();
    let command = deletion_command(&retired, &place);
    println!("実際: {command}");
    assert!(command.contains(&retired.display().to_string()));
    assert!(!command.contains("kenbun.exe") && !command.contains("/S"));
}

#[test]
fn ac_0010_05_unfinished_file_is_counted() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    server.set_offline(true);
    pc.record(&app, 12);
    // 終わりの処理をしないで、アプリが無くなる
    drop(app);
    let file = pc.files("recordings").remove(0);
    let complete = fs::metadata(&file).unwrap().len();
    fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(&[0, 0, 1, 0, b'm', b'o']).unwrap();

    let app = pc.open_as(Startup { for_uninstall: true, ..Startup::default() });
    let remaining = asked(begin_uninstall(&pc, &app));
    let size = fs::metadata(&file).unwrap().len();
    let segments = app.library().segments();
    let seconds = (segments[0].ended_at - segments[0].started_at).num_seconds();
    println!("実際: 残り={remaining:?}、閉じた録画の長さ={seconds} 秒、大きさ={size}（書けていた分 {complete}）");
    assert_eq!(remaining, Remaining { videos: 1, audios: 0, task_changes: 0, rejected_changes: 0 });
    assert_eq!(size, complete);
    assert!((11..=13).contains(&seconds));
}

#[test]
fn ac_0010_06_gives_up_after_two_minutes() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    server.set_slow(true);
    pc.record(&app, 3);
    let began = pc.time.0.load(Ordering::SeqCst);
    let remaining = asked(begin_uninstall(&pc, &app));
    let seconds = (pc.time.0.load(Ordering::SeqCst) - began) as f64 / 1_000.0;
    println!("実際: かかった時間={seconds} 秒、残り={}", remaining.text());
    assert!((120.0..121.0).contains(&seconds));
    assert_eq!(remaining.videos, 1);
    assert_eq!(pc.files("recordings").len(), 1);
}

#[test]
fn ac_0010_07_counts_are_shown() {
    let server = MockServer::start();
    let (pc, app) = pc_with_leftovers(&server);
    let remaining = asked(begin_uninstall(&pc, &app));
    let text = question_text(remaining, &pc.data().display().to_string());
    println!("実際: 残り={remaining:?}、文={text}");
    assert_eq!(remaining, Remaining { videos: 2, audios: 1, task_changes: 1, rejected_changes: 0 });
    for part in ["録画 2 件", "録音 1 件", "やるべき作業の変更 1 件", "もう一度インストールして", "登録するまで送られません"] {
        assert!(text.contains(part), "{part}");
    }
}

#[test]
fn ac_0010_08_keep() {
    let server = MockServer::start();
    let (pc, app) = pc_with_leftovers(&server);
    let before = asked(begin_uninstall(&pc, &app));
    let files_before = pc.files("recordings").len();
    assert!(decide(&AppUninstall(app.clone()), app.clock(), Choice::Keep).unwrap());
    drop(app);
    let app = pc.open_as(Startup { for_uninstall: true, ..Startup::default() });
    let after = asked(begin_uninstall(&pc, &app));
    let files = pc.files("recordings").len();
    let key = pc.data().join("device-key.bin").exists();
    println!("実際: 残り={after:?}、録画と録音のファイル={files_before}→{files}、鍵のファイル={key}");
    assert_eq!(after, before);
    assert_eq!((files_before, files), (4, 3));
    assert!(!key && !app.is_registered());
}

#[test]
fn ac_0010_09_delete() {
    let server = MockServer::start();
    let (pc, app) = pc_with_leftovers(&server);
    asked(begin_uninstall(&pc, &app));
    assert!(decide(&AppUninstall(app.clone()), app.clock(), Choice::Delete).unwrap());
    drop(app);
    let files = pc.files("recordings").len();
    let key = pc.data().join("device-key.bin").exists();
    let app = pc.open_as(Startup { for_uninstall: true, ..Startup::default() });
    let changes = app.pending_changes().len();
    println!("実際: 録画と録音のファイル={files}、鍵のファイル={key}、反映していない変更={changes}");
    assert_eq!((files, key, changes), (0, false, 0));
}

#[test]
fn ac_0010_10_cancel() {
    let server = MockServer::start();
    let (pc, app) = pc_with_leftovers(&server);
    let before = asked(begin_uninstall(&pc, &app));
    let files_before = pc.files("recordings").len();
    let stopped = !app.snapshot().recording.stop_reasons.is_empty();
    assert!(!decide(&AppUninstall(app.clone()), app.clock(), Choice::Cancel).unwrap());
    app.run_recording();
    app.run_collection();
    let state = app.snapshot().recording;
    let files = pc.files("recordings").len();
    println!(
        "実際: 確認の間の停止={stopped}、やめた後の停止の理由={:?}、記録しているもの={}、ファイル={files_before}→{files}、鍵={}",
        state.stop_reasons, state.active, app.is_registered()
    );
    assert!(stopped && state.stop_reasons.is_empty());
    assert_eq!(state.active, 1);
    // 再開した記録の分だけ増える
    assert_eq!(files, files_before + 1);
    assert!(app.is_registered());
    assert_eq!(before.videos, 2);
    assert_eq!(app.pending_changes().len(), 1);
    assert!(!app.stops_collection());
    // 本番では、閉じてから別のプロセスが開き直す
    app.close();
    drop(app);
    let app = pc.open();
    let state = app.snapshot().recording;
    println!("実際: 開き直した後の停止の理由={:?}、記録しているもの={}", state.stop_reasons, state.active);
    assert!(state.stop_reasons.is_empty() && state.active == 1);
}

#[test]
fn ac_0010_11_continue_after_reinstall() {
    let server = MockServer::start();
    let (pc, app) = pc_with_unsent(&server, 2);
    app.with_recording(|r| r.pause());
    ResultDesk::change(&*app, change()).unwrap();
    // 送り始めた後、受け取ったと答えられる前に切れたことにする。使った upload_id が分かる
    server.set_offline(false);
    server.set_slow(true);
    app.run_delivery();
    let begun = || server.world().started.len() == 2 && server.world().tasks.len() == 1;
    wait_until("2 件の送信の始まり", begun);
    server.set_offline(true);
    server.set_slow(false);
    wait_until("通信の終わり", || !app.is_communicating());
    let used: Vec<_> = server.world().started.keys().cloned().collect();
    assert!(server.world().received.is_empty());
    // 変更は届いていなかったことにする
    ResultDesk::change(&*app, TaskChange { change_number: 2, title: "見積書を直す".into(), ..change() }).unwrap();
    let kept = asked(begin_uninstall(&pc, &app));
    assert_eq!(kept, Remaining { videos: 2, audios: 0, task_changes: 1, rejected_changes: 0 });
    decide(&AppUninstall(app.clone()), app.clock(), Choice::Keep).unwrap();
    drop(app);

    server.set_offline(false);
    server.world().requests.clear();
    let app = pc.open();
    app.with_recording(|r| r.pause());
    register(&app, &server, KEY_A);
    deliver_until(&pc, &app, "残した 2 件の送信", || server.world().received.len() == 2 && app.pending_changes().is_empty());
    let world = server.world();
    let mut received = world.received.clone();
    received.sort();
    let puts = world.requests.iter().filter(|r| r.path.starts_with("/v1/tasks/")).count();
    println!("実際: 送られた upload_id が同じ={}、変更の要求={puts} 回、題名={}", received == used, world.tasks[&change().task_id]["title"]);
    assert_eq!(received, used);
    assert_eq!(puts, 1);
    assert_eq!(world.tasks[&change().task_id]["title"], "見積書を直す");
}

#[track_caller]
fn wait_until(what: &str, done: impl Fn() -> bool) {
    let started = std::time::Instant::now();
    while !done() {
        assert!(started.elapsed().as_secs() < 30, "時間内に終わりませんでした：{what}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn asked_or_done(pc: &Pc, app: &Arc<App>) {
    if let Prepared::MustAsk(_) = begin_uninstall(pc, app) {
        decide(&AppUninstall(app.clone()), app.clock(), Choice::Keep).unwrap();
    }
}

#[test]
fn ac_0010_12_documents_are_collected_again() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let work = pc.dir.path().join("仕事");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("メモ.txt"), "打ち合わせ").unwrap();
    let folder = work.display().to_string();
    let app = pc.open();
    register(&app, &server, KEY_A);
    server.set_offline(true);
    app.collect(CollectionCommand::AddFolder(folder.clone()));
    app.run_collection();
    assert_eq!(pc.files("copies").len(), 1);
    asked_or_done(&pc, &app);
    assert_eq!(pc.files("copies").len(), 0);
    drop(app);

    server.set_offline(false);
    let app = pc.open();
    register(&app, &server, KEY_A);
    app.collect(CollectionCommand::AddFolder(folder));
    app.run_collection();
    let documents = || {
        let world = server.world();
        world.received.iter().filter(|id| world.started[*id]["kind"] == "document").cloned().collect::<Vec<_>>()
    };
    deliver_until(&pc, &app, "資料の送信", || !documents().is_empty());
    let id = documents().remove(0);
    let content = String::from_utf8(server.world().contents[&id].clone()).unwrap();
    println!("実際: 送られた資料={}、内容={content}", documents().len());
    assert_eq!(content, "打ち合わせ");
}

#[test]
fn ac_0010_13_other_key_is_refused() {
    let server = MockServer::start();
    let (pc, app) = pc_with_unsent(&server, 1);
    asked_or_done(&pc, &app);
    drop(app);
    server.set_offline(false);
    let app = pc.open();
    let result = app.register(&server.host, KEY_B);
    println!("実際: 結果={result:?}、登録={}", app.is_registered());
    let Registration::Refused(reason) = result else { panic!("登録されました") };
    for part in ["PC-A の記録が 1 件残っている", "PC-A の鍵を登録する", "アンインストールして残りの削除を選んで"] {
        assert!(reason.contains(part), "{part}");
    }
    assert!(!app.is_registered());
}
#[test]
fn ac_0010_14_rejected_change_is_asked() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    app.with_recording(|r| r.pause());
    register(&app, &server, KEY_A);
    server.world().refuses_tasks = true;
    ResultDesk::change(&*app, change()).unwrap();
    deliver_until(&pc, &app, "断られる変更", || !app.rejected_changes().is_empty());
    let remaining = asked(begin_uninstall(&pc, &app));
    let text = question_text(remaining, "D");
    assert_eq!(remaining, Remaining { rejected_changes: 1, ..Remaining::default() });
    assert!(text.contains("まだ確認していないやるべき作業の変更 1 件") && !text.contains("送られません"));
    // 残すと、もう一度インストールしたときに確認できる
    decide(&AppUninstall(app.clone()), app.clock(), Choice::Keep).unwrap();
    drop(app);
    let app = pc.open_as(Startup { for_uninstall: true, ..Startup::default() });
    let kept = app.rejected_changes();
    asked(begin_uninstall(&pc, &app));
    decide(&AppUninstall(app.clone()), app.clock(), Choice::Keep).unwrap();
    drop(app);
    // 送るものは残していないので、記録中でも、別の PC の鍵を登録できる。確認していない変更は消えない
    let app = pc.open();
    pc.record(&app, 1);
    register(&app, &server, KEY_B);
    assert_eq!(app.rejected_changes().len(), 1);
    drop(app);
    let app = pc.open_as(Startup { for_uninstall: true, ..Startup::default() });
    asked(begin_uninstall(&pc, &app));
    decide(&AppUninstall(app.clone()), app.clock(), Choice::Delete).unwrap();
    println!("実際: 残り={remaining:?}、残した後={}、削除した後={}", kept.len(), app.rejected_changes().len());
    assert_eq!((kept.len(), kept[0].change.title.as_str()), (1, "見積書を送る"));
    assert!(app.rejected_changes().is_empty());
}
