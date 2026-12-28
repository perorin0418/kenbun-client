//! 公開契約での通信と、鍵の扱い。

mod support;

use kenbun::app::runtime::CollectionCommand;
use kenbun::app::uninstall_steps::AppUninstall;
use kenbun::delivery::application::connection_service::{Registration, SwitchProgress};
use kenbun::delivery::application::shipping_service::LinkState;
use kenbun::delivery::domain::device_key::DeviceKey;
use kenbun::delivery::domain::ports::{ServerFailure, ServerGateway, UploadTarget};
use kenbun::delivery::domain::search_result::SearchHit;
use kenbun::delivery::infrastructure::http_server::HttpGateway;
use kenbun::platform::log;
use kenbun::retrospect::application::today_service::TodayService;
use kenbun::retrospect::domain::ports::ResultDesk;
use kenbun::retrospect::domain::search_query::SearchQuery;
use kenbun::recording::domain::recording_state::Indicator;
use kenbun::upkeep::domain::ports::UninstallSteps;
use serde_json::json;
use support::pc::{Pc, deliver_until, files_in, register};
use support::server::{KEY_A, KEY_B, MockServer, error};

#[test]
fn ac_0004_14_key_is_not_stored_in_plain_text() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    log::open(&pc.data().join("logs").join("kenbun.log"));
    let app = pc.open();
    register(&app, &server, KEY_A);
    pc.record_one(&app, 3);
    deliver_until(&pc, &app, "録画の送信", || !server.world().received.is_empty());
    log::write("調べるための 1 行");
    // Windows では、開いているデータベースを読めないので、閉じてから調べる
    drop(app);

    let files = files_in(&pc.data());
    let holding: Vec<_> = files
        .iter()
        .filter(|f| std::fs::read(f).unwrap().windows(KEY_A.len()).any(|w| w == KEY_A.as_bytes()))
        .collect();
    let has_log = files.iter().any(|f| f.ends_with("logs/kenbun.log"));
    println!("実際: 調べたファイル={}、ログを含む={has_log}、鍵を含むファイル={holding:?}", files.len());
    assert!(has_log && files.len() >= 5);
    assert!(holding.is_empty());
    // 起動し直しても、保存した鍵で送れる。書きかけだった 1 件も復旧して送る
    let app = pc.open();
    pc.record_one(&app, 3);
    deliver_until(&pc, &app, "起動し直した後の送信", || server.world().received.len() == 3);
}

#[test]
fn ac_0004_15_upload_has_no_authorization() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    pc.record_one(&app, 3);
    deliver_until(&pc, &app, "録画の送信", || !server.world().received.is_empty());

    let requests = server.world().requests.clone();
    let uploads: Vec<_> = requests.iter().filter(|r| r.path.starts_with("/storage/")).collect();
    let with_key = uploads.iter().filter(|r| r.headers.contains_key("authorization")).count();
    println!("実際: アップロードの要求={}、Authorization のある要求={with_key}", uploads.len());
    assert_eq!((uploads.len(), with_key), (1, 0));
    // 指定されたヘッダーと、内容の長さは付いている
    assert_eq!(uploads[0].headers["x-test-upload"], "1");
    assert_eq!(uploads[0].headers["content-length"], uploads[0].body.len().to_string());
}

#[test]
fn ac_0004_17_unverifiable_certificate() {
    let server = MockServer::start();
    let other = MockServer::start();
    // この PC が信頼するのは、別の証明書だけ
    let pc = Pc::new(&other.trust);
    let app = pc.open();
    let result = app.register(&server.host, KEY_A);
    let requests = server.world().requests.len();
    println!("実際: 結果={result:?}、サーバーに届いた要求={requests}");
    let Registration::Refused(reason) = result else { panic!("登録されました") };
    assert!(reason.contains("証明書を検証できない"));
    assert_eq!(requests, 0);
}

#[test]
fn ac_0007_04_unknown_kind_is_skipped() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    server.world().hits = json!([
        { "kind": "activity", "title": "見積もり", "excerpt": "…", "started_at": "2027-01-05T01:00:00Z",
          "ended_at": "2027-01-05T02:00:00Z" },
        { "kind": "photo", "title": "知らない種類", "excerpt": "…" },
        { "kind": "document", "title": "見積書.xlsx", "excerpt": "…", "source_path": "C:\\仕事\\見積書.xlsx",
          "at_source": true },
    ]);
    let hits = app.search(&SearchQuery::parse("見積").unwrap()).unwrap().hits;
    let titles: Vec<_> = hits
        .iter()
        .map(|h| match h {
            SearchHit::Activity { title, .. } | SearchHit::Document { title, .. } => title.as_str(),
        })
        .collect();
    println!("実際: 表示する結果={titles:?}");
    assert_eq!(titles, ["見積もり", "見積書.xlsx"]);
}

#[test]
fn sent_content_is_the_recorded_file() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    pc.record_one(&app, 5);
    deliver_until(&pc, &app, "録画の送信", || !server.world().received.is_empty());
    let world = server.world();
    let id = &world.received[0];
    // 送った分のほかに、書きかけの記録もある
    let files: Vec<_> = pc.files("recordings").iter().map(|f| std::fs::read(f).unwrap()).collect();
    assert!(files.contains(&world.contents[id]));
    let started = &world.started[id];
    assert_eq!(started["kind"], "screen_video");
    assert_eq!(started["content_type"], "video/mp4");
    assert_eq!(started["monitor"], 1);
    drop(world);
    assert!(AppUninstall(app).remaining().is_empty());
}

/// 送った資料の、upload_id とパス
fn documents(server: &MockServer) -> Vec<(String, String)> {
    let world = server.world();
    let sent = world.received.iter().map(|id| (id.clone(), &world.started[id]));
    let mut found: Vec<_> = sent
        .filter(|(_, body)| body["kind"] == "document")
        .map(|(id, body)| (id, body["source_path"].as_str().unwrap().to_string()))
        .collect();
    found.sort_by(|a, b| a.1.cmp(&b.1));
    found
}

#[test]
fn ac_0004_11_switch_sends_all_documents_again() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let work = pc.dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    for name in ["a.txt", "b.txt"] {
        std::fs::write(work.join(name), name).unwrap();
    }
    let app = pc.open();
    register(&app, &server, KEY_A);
    app.collect(CollectionCommand::AddFolder(work.display().to_string()));
    let today = "2027-01-15".parse().unwrap();
    app.request_refresh(today, today);
    deliver_until(&pc, &app, "資料の送信と一覧の取得", || {
        app.run_collection();
        documents(&server).len() == 2 && app.day(today).is_some()
    });
    let before = documents(&server);

    let Registration::NeedsConsent { candidate, .. } = app.register(&server.host, KEY_B) else {
        panic!("同意を求めませんでした")
    };
    app.begin_switch(candidate);
    deliver_until(&pc, &app, "鍵の切り替え", || {
        app.run_recording();
        app.run_collection();
        matches!(app.snapshot().switch, Some(SwitchProgress::Done { .. }))
    });
    let is_cleared = app.day(today).is_none() && app.list_received_at(today).is_none();
    deliver_until(&pc, &app, "資料の送り直し", || {
        app.run_recording();
        app.run_collection();
        documents(&server).len() == 4
    });
    let after: Vec<_> = documents(&server).into_iter().filter(|d| !before.contains(d)).collect();
    println!("実際: 前の一覧が消えた={is_cleared}、切り替える前={before:?}、後={after:?}");
    assert!(is_cleared);
    let paths = |sent: &[(String, String)]| sent.iter().map(|(_, path)| path.clone()).collect::<Vec<_>>();
    assert_eq!(paths(&after), paths(&before));
}

#[test]
fn ac_0004_19_task_changes_stop_too() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    server.world().is_revoked = true;
    pc.record_one(&app, 3);
    deliver_until(&pc, &app, "鍵の無効", || app.snapshot().shipping.link == LinkState::KeyRejected);
    TodayService::new(app.clone(), app.wall_clock()).add("電話する", "", None).unwrap();
    let before = server.world().requests.len();
    for _ in 0..20 {
        pc.record(&app, 1);
        pc.time.0.fetch_add(600_000, std::sync::atomic::Ordering::SeqCst);
        app.run_delivery();
        while app.is_communicating() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    let sent = server.world().requests.len() - before;
    println!("実際: 無効になった後の要求={sent}、残っている変更={}", app.pending_changes().len());
    assert_eq!((sent, app.pending_changes().len()), (0, 1));
}

/// 録画を 1 件送って、操作の失敗ごとに、始めるときの upload_id を返す
fn upload_ids_after(operation: &'static str, status: u16, code: &str) -> Vec<String> {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    server.world().failures.entry(operation).or_default().push_back(error(status, code));
    pc.record_one(&app, 3);
    deliver_until(&pc, &app, "やり直した後の送信", || !server.world().received.is_empty());
    let world = server.world();
    let starts = world.requests.iter().filter(|r| r.path == "/v1/uploads");
    starts.map(|r| r.json()["upload_id"].as_str().unwrap().to_string()).collect()
}

/// 409 は、code によって、同じ upload_id でやり直すか、新しい upload_id にするかが違う
#[test]
fn conflicts_are_told_apart_by_code() {
    for (operation, code, is_same_id) in [
        ("始める", "upload_conflict", false),
        ("完了", "content_missing", true),
        ("完了", "content_mismatch", true),
    ] {
        let ids = upload_ids_after(operation, 409, code);
        println!("実際: {code} の後の upload_id={ids:?}");
        assert_eq!((ids.len(), ids[0] == ids[1]), (2, is_same_id), "{code}");
    }
}

/// 429 の応答の retry_after_seconds だけ待つ（AC-0002-06）
#[test]
fn too_many_requests_is_followed() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    let (status, mut body) = error(429, "too_many_requests");
    body["retry_after_seconds"] = json!(120);
    server.world().failures.entry("始める").or_default().push_back((status, body));
    pc.record_one(&app, 3);
    let now = || pc.time.0.load(std::sync::atomic::Ordering::SeqCst);
    let before = now();
    deliver_until(&pc, &app, "待った後の送信", || !server.world().received.is_empty());
    let waited = (now() - before) / 1_000;
    println!("実際: 待った長さ={waited} 秒");
    assert!((120..180).contains(&waited));
}

/// 記録した後に大きさの変わったファイルは、録画も資料も送らない
#[test]
fn changed_files_are_not_sent() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let work = pc.dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("a.txt"), "a").unwrap();
    let app = pc.open();
    app.collect(CollectionCommand::AddFolder(work.display().to_string()));
    pc.record(&app, 3);
    app.with_recording(|r| r.pause());
    for _ in 0..3 {
        app.run_collection();
    }
    let kept: Vec<_> = files_in(&pc.data())
        .into_iter()
        .filter(|f| f.extension().is_some_and(|e| e == "mp4") || std::fs::read(f).is_ok_and(|c| c == b"a"))
        .collect();
    assert_eq!(kept.len(), 2, "{kept:?}");
    for file in &kept {
        let mut content = std::fs::read(file).unwrap();
        content.push(0);
        std::fs::write(file, content).unwrap();
    }
    register(&app, &server, KEY_A);
    deliver_until(&pc, &app, "録画と資料を送信できないという通知", || {
        let toasts = pc.toasts.0.lock().unwrap();
        ["送信できない記録があります", "資料を送信できませんでした"].iter().all(|t| toasts.iter().any(|x| x.contains(t)))
    });
    let sent = server.world().contents.len();
    println!("実際: 送った内容={sent}、通知={:?}", pc.toasts.0.lock().unwrap());
    assert_eq!((sent, app.snapshot().shipping.rejected.len()), (0, 1));
}

/// 読み取りに失敗したときは、通信の失敗とは区別する
#[test]
fn read_failure_is_not_a_connection_failure() {
    let server = MockServer::start();
    let connected = HttpGateway::new(&server.trust).connect(&server.host, &DeviceKey::parse(KEY_A).unwrap());
    // 開けるが読めないものとして、フォルダーを渡す
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("空でないフォルダーにする"), "").unwrap();
    let target = UploadTarget {
        url: format!("https://{}/storage/x", server.host),
        headers: Vec::new(),
        valid_for_ms: 1_000,
    };
    let size = std::fs::metadata(folder.path()).unwrap().len();
    let result = connected.put_content(&target, folder.path(), size);
    assert_eq!(result, Err(ServerFailure::FileBusy));
}

/// 最後の分が断られて切り替えられなかったら、記録と資料の収集が再開する（AC-0004-22）
#[test]
fn recording_and_collection_resume_when_the_switch_fails() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let work = pc.dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let app = pc.open();
    register(&app, &server, KEY_A);
    app.collect(CollectionCommand::AddFolder(work.display().to_string()));
    app.run_collection();
    pc.record(&app, 3);
    server.world().refused_kind = Some("screen_video".into());
    let Registration::NeedsConsent { candidate, .. } = app.register(&server.host, KEY_B) else {
        panic!("同意を求めませんでした")
    };
    app.begin_switch(candidate);
    deliver_until(&pc, &app, "切り替えの中止", || {
        app.run_recording();
        app.run_collection();
        matches!(app.snapshot().switch, Some(SwitchProgress::NotSwitched(_)))
    });
    pc.record(&app, 3);
    std::fs::write(work.join("後.txt"), "後").unwrap();
    // 変更の通知を使えない環境でも調べるように、設定を変える
    app.collect(CollectionCommand::AddExtension("log".into()));
    deliver_until(&pc, &app, "再開した後の資料", || {
        app.run_collection();
        !documents(&server).is_empty()
    });
    let snapshot = app.snapshot();
    println!("実際: {:?}、記録={:?}、PC={}", snapshot.switch, snapshot.recording, snapshot.connection.device_name());
    assert_ne!(snapshot.recording.indicator(), Indicator::Stopped);
    assert_eq!(snapshot.connection.device_name(), "PC-A");
}

/// PC-A で資料を 1 件送り、PC-B の鍵への切り替えを始めた PC
fn switching(server: &MockServer) -> (Pc, std::sync::Arc<kenbun::app::runtime::App>) {
    let pc = Pc::new(&server.trust);
    let work = pc.dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("a.txt"), "a").unwrap();
    let app = pc.open();
    register(&app, server, KEY_A);
    app.collect(CollectionCommand::AddFolder(work.display().to_string()));
    let today = "2027-01-15".parse().unwrap();
    app.request_refresh(today, today);
    deliver_until(&pc, &app, "資料の送信と一覧の取得", || {
        app.run_collection();
        documents(server).len() == 1 && app.day(today).is_some()
    });
    pc.record(&app, 3);
    let Registration::NeedsConsent { candidate, .. } = app.register(&server.host, KEY_B) else {
        panic!("同意を求めませんでした")
    };
    app.begin_switch(candidate);
    (pc, app)
}

/// AC-0004-24-CRASH-BEFORE：新しい鍵を保存する前に終了したら、前の PC のまま、記録と収集が始まる
#[test]
fn ac_0004_24_previous_device_continues_after_a_crash() {
    let server = MockServer::start();
    let (pc, app) = switching(&server);
    deliver_until(&pc, &app, "最後の分の送信", || {
        app.run_recording();
        matches!(app.snapshot().switch, Some(SwitchProgress::SendingLast { .. }))
    });
    drop(app);
    let app = pc.open();
    std::fs::write(pc.dir.path().join("work").join("b.txt"), "b").unwrap();
    pc.record(&app, 3);
    deliver_until(&pc, &app, "起動し直した後の資料", || {
        app.run_collection();
        documents(&server).len() == 2
    });
    let snapshot = app.snapshot();
    println!("実際: PC={}、記録={:?}、資料={:?}", snapshot.connection.device_name(), snapshot.recording, documents(&server));
    assert_eq!(snapshot.connection.device_name(), "PC-A");
    assert_ne!(snapshot.recording.indicator(), Indicator::Stopped);
    assert!(snapshot.switch.is_none());
}

/// AC-0004-25-CRASH-AFTER：新しい鍵を保存した後に終了したら、前の PC の結果と履歴を削除してから、集め直す
#[test]
fn ac_0004_25_switch_is_finished_after_a_crash() {
    let server = MockServer::start();
    let (pc, app) = switching(&server);
    deliver_until(&pc, &app, "鍵の切り替え", || {
        let is_done = matches!(app.snapshot().switch, Some(SwitchProgress::Done { .. }));
        if !is_done {
            app.run_recording();
            app.run_collection();
        }
        is_done
    });
    // 履歴の削除は収集のスレッドが行うので、まだ終わっていない
    drop(app);
    let app = pc.open();
    let is_cleared = app.day("2027-01-15".parse().unwrap()).is_none();
    pc.record(&app, 3);
    deliver_until(&pc, &app, "資料の集め直し", || {
        app.run_collection();
        documents(&server).len() == 2
    });
    let snapshot = app.snapshot();
    println!("実際: PC={}、前の結果の削除={is_cleared}、資料={:?}", snapshot.connection.device_name(), documents(&server));
    assert_eq!((snapshot.connection.device_name(), is_cleared), ("PC-B", true));
    assert_ne!(snapshot.recording.indicator(), Indicator::Stopped);
}

/// 今の鍵が無効なら、記録中は、停止せずに切り替えを断る（INV-0321-SWITCH-ORDER）
#[test]
fn ac_0004_26_recording_continues_when_the_switch_is_refused() {
    let server = MockServer::start();
    let pc = Pc::new(&server.trust);
    let app = pc.open();
    register(&app, &server, KEY_A);
    pc.record(&app, 3);
    server.world().is_revoked = true;
    let _ = app.search(&SearchQuery::parse("見積").unwrap());
    deliver_until(&pc, &app, "鍵が無効になる", || app.snapshot().shipping.link == LinkState::KeyRejected);
    server.world().is_revoked = false;
    let result = app.register(&server.host, KEY_B);
    pc.record(&app, 1);
    app.run_delivery();
    let snapshot = app.snapshot();
    println!("実際: {result:?}、記録={:?}、送るもの={}", snapshot.recording, snapshot.shipping.waiting_recordings);
    let Registration::Refused(reason) = result else { panic!("断りませんでした") };
    assert!(reason.contains("無効で"));
    // 停止していれば、書きかけの記録が閉じて、送るものになる
    assert_eq!(snapshot.shipping.waiting_recordings, 0);
    assert_ne!(snapshot.recording.indicator(), Indicator::Stopped);
}
