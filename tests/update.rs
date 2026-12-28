//! 更新の後も、設定と送れていないものが残る。更新に失敗して戻ったときも同じ。
#![cfg(unix)]

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use kenbun::app::runtime::CollectionCommand;
use kenbun::platform::web::Trust;
use kenbun::recording::domain::recording_state::StopReason;
use kenbun::retrospect::application::today_service::TodayService;
use kenbun::retrospect::domain::ports::ResultDesk;
use kenbun::upkeep::application::update_service::replace_program;
use kenbun::upkeep::infrastructure::program_disk::ProgramDisk;
use support::pc::{Pc, deliver_until, register};
use support::server::{KEY_A, MockServer};

/// 決まった終了コードで終わる実行ファイル。0 以外は異常終了と同じ
fn program(path: &Path, exit_code: i32) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\nexit {exit_code}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    path.to_path_buf()
}

// 並行すると、書き終えた直後の実行ファイルを起動できないことがあるので、1 つのテストで順に確かめる
#[test]
fn ac_0009_10_settings_survive_update() {
    for (exit_code, name) in [(0, "成功した更新"), (1, "失敗して前のバージョンに戻った更新")] {
        let server = MockServer::start();
        let pc = Pc::new(&server.trust);
        let folder = pc.dir.path().join("仕事").display().to_string();
        fs::create_dir_all(&folder).unwrap();
        let old = program(&pc.installation().program(), 0);
        let old_content = fs::read(&old).unwrap();

        let app = pc.open();
        register(&app, &server, KEY_A);
        app.collect(CollectionCommand::AddFolder(folder.clone()));
        app.run_collection();
        server.set_offline(true);
        pc.record_one(&app, 3);
        pc.record(&app, 3);
        app.with_recording(|r| r.pause());
        app.close();
        drop(app);

        let new = program(&pc.dir.path().join("download").join("kenbun-setup.exe"), exit_code);
        let result = replace_program(&ProgramDisk::new(pc.installation(), &new));
        assert_eq!(result.is_ok(), exit_code == 0, "{result:?}");
        let went_back = fs::read(&old).unwrap() == old_content;
        assert!(!pc.installation().previous_program().exists());

        let app = pc.open();
        app.run_delivery();
        app.run_collection();
        let state = app.snapshot();
        let waiting = state.shipping.waiting_recordings;
        let folders = state.settings.folders().to_vec();
        println!(
            "実際: {name}：停止の理由={:?}、未送信の録画={waiting}、フォルダー={}、登録済みの PC={}、前のバージョン={went_back}",
            state.recording.stop_reasons,
            folders.len(),
            state.connection.device_name(),
        );
        assert!(state.recording.stop_reasons.contains(&StopReason::PausedByUser));
        assert_eq!(waiting, 2);
        assert_eq!(folders, [folder]);
        // 鍵も残っているので、接続できれば送れる
        server.set_offline(false);
        deliver_until(&pc, &app, "更新の後の送信", || server.world().received.len() == 2);
    }
}

/// 更新に失敗して前のバージョンに戻っても、新しいバージョンが項目を増やした保存データを読める（REQ-0010-03）
#[test]
fn data_saved_by_a_newer_version_can_be_read() {
    let pc = Pc::new(&Trust::System);
    let work = pc.dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("a.txt"), "a").unwrap();
    let app = pc.open();
    app.collect(CollectionCommand::AddFolder(work.display().to_string()));
    app.run_collection();
    pc.record_one(&app, 5);
    TodayService::new(app.clone(), app.wall_clock()).add("電話する", "", None).unwrap();
    app.with_recording(|r| r.pause());
    app.run_delivery();
    let before = (app.snapshot().shipping, app.snapshot().settings, app.pending_changes(), app.library().segments());
    app.close();
    drop(app);

    let mut rows = 0;
    for path in pc.files("").into_iter().filter(|p| p.extension().is_some_and(|e| e == "redb")) {
        rows += add_unknown_field(&path);
    }
    let app = pc.open();
    app.run_collection();
    app.run_delivery();
    let after = (app.snapshot().shipping, app.snapshot().settings, app.pending_changes(), app.library().segments());
    println!("実際: 項目を増やした値={rows}、送信待ち={:?}、変更={}", after.0, after.2.len());
    assert!(rows >= 5);
    assert_eq!(after, before);
    assert_eq!(app.snapshot().recording.explanations(), ["一時停止しています"]);
}

/// 保存したすべての値に、知らない項目を加える
fn add_unknown_field(path: &Path) -> usize {
    use redb::{ReadableTable, TableHandle};
    let database = redb::Database::open(path).unwrap();
    let write = database.begin_write().unwrap();
    let names: Vec<String> = write.list_tables().unwrap().map(|t| t.name().to_string()).collect();
    let mut changed = 0;
    for name in names {
        let mut table = write.open_table(redb::TableDefinition::<&str, &[u8]>::new(&name)).unwrap();
        let rows: Vec<(String, Vec<u8>)> = table
            .iter()
            .unwrap()
            .map(|row| row.map(|(key, value)| (key.value().to_string(), value.value().to_vec())).unwrap())
            .collect();
        for (key, bytes) in rows {
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if let Some(object) = value.as_object_mut() {
                object.insert("added_later".into(), serde_json::json!({ "x": 1 }));
                table.insert(key.as_str(), serde_json::to_vec(&value).unwrap().as_slice()).unwrap();
                changed += 1;
            }
        }
    }
    write.commit().unwrap();
    changed
}
