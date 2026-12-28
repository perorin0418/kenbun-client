use std::sync::Arc;

use super::connection_service::{Candidate, ConnectionPorts, ConnectionService, Registration, SwitchProgress};
use super::fake_world::{Fake, answered, at};
use super::result_service::ResultService;
use super::shipping_service::{LinkState, ShippingService};
use crate::delivery::domain::carried_values::TaskChange;
use crate::delivery::domain::device_key::DeviceKey;
use crate::delivery::domain::ports::DeliveryNotice;
use crate::delivery::domain::recording_shipment::ShipmentState;
use crate::delivery::domain::server_connection::ConnectionState;
use crate::delivery::domain::task::TaskState;
use crate::gathering::domain::collected_file::CollectedFile;

const KEY_A: &str = "key-of-pc-a-0123456789012345678901";
const KEY_A2: &str = "reissued-key-of-pc-a-01234567890123";
const KEY_B: &str = "key-of-pc-b-0123456789012345678901";

struct Pc {
    fake: Fake,
    connection: ConnectionService,
    shipping: ShippingService,
    results: ResultService,
}

impl Pc {
    fn boot(fake: Fake) -> Self {
        let me = Arc::new(fake.clone());
        let connection = ConnectionService::open(ConnectionPorts {
            store: me.clone(),
            vault: me.clone(),
            gateway: me.clone(),
            sources: me.clone(),
            stopwatch: me.clone(),
            notifier: me,
        });
        let shipping = ShippingService::open(fake.ports(), connection.initial_link());
        let results = fake.open_results();
        Self { fake, connection, shipping, results }
    }

    fn new() -> Self {
        let fake = Fake::new();
        for (key, id, name) in [(KEY_A, "id-a", "PC-A"), (KEY_A2, "id-a", "PC-A"), (KEY_B, "id-b", "PC-B")] {
            fake.world().keys.insert(key.into(), (id.into(), name.into()));
        }
        Self::boot(fake)
    }

    /// PC-A の鍵を登録してある
    fn with_a() -> Self {
        let mut pc = Self::new();
        assert!(matches!(pc.register(KEY_A), Registration::Registered { .. }));
        pc.fake.world().notices.clear();
        pc
    }

    fn register(&mut self, key: &str) -> Registration {
        // 接続先も、PC と一緒に替わることを見分けられるようにする
        let host = if key == KEY_B { "b.example.com" } else { "kenbun.example.com" };
        match ConnectionService::check(&self.fake, host, key) {
            Ok(candidate) => self.connection.register(candidate, &mut self.shipping, &mut self.results),
            Err(reason) => Registration::Refused(reason),
        }
    }

    fn consent(&mut self, key: &str) -> Candidate {
        let Registration::NeedsConsent { candidate, .. } = self.register(key) else { panic!("同意を求めません") };
        candidate
    }

    fn agree(&mut self, key: &str) {
        let candidate = self.consent(key);
        self.connection.begin_switch(candidate);
    }

    fn send(&mut self) {
        let Some(server) = self.connection.server() else { return };
        for job in self.shipping.next_jobs() {
            let outcome = job.run(&*server, &self.fake);
            self.shipping.finish(self.shipping.generation(), &job.key, outcome);
        }
        if self.shipping.link() == LinkState::KeyRejected {
            self.connection.key_rejected();
        }
    }

    fn send_all(&mut self) {
        for _ in 0..10 {
            self.send();
        }
    }

    fn step(&mut self) -> Option<SwitchProgress> {
        self.connection.advance_switch(&mut self.shipping, &mut self.results)
    }

    fn videos(&mut self, ids: &[&str]) {
        for id in ids {
            self.shipping.accept_recording(&self.fake.video(id, "2026-01-05T09:00:00+09:00")).unwrap();
        }
    }

    fn reject_one(&mut self) {
        self.fake.world().failures.entry("start").or_default().push_back(answered(400, "invalid_request"));
        self.videos(&["bad"]);
        self.send();
        assert_eq!(self.shipping.recordings()[0].state(), ShipmentState::Rejected);
    }

    fn device(&self) -> String {
        self.connection.connection().device_name().to_string()
    }

    fn log(&self) -> Vec<&'static str> {
        self.fake.world().source_log.clone()
    }

    /// 受け取った録画の、PC の名前
    fn owners(&self) -> Vec<String> {
        self.fake.world().received_by.iter().map(|(name, _)| name.clone()).collect()
    }
}

#[test]
fn ac_0004_01_valid_key() {
    let mut pc = Pc::new();
    pc.videos(&["v"]);
    let result = pc.register(KEY_A);
    pc.send_all();
    println!("実際: 結果={result:?}、送った件数={}", pc.owners().len());
    assert_eq!(result, Registration::Registered { device_name: "PC-A".into() });
    assert_eq!(pc.owners(), ["PC-A"]);
}

/// 登録できず、何も保存されない（AC-0004-02-INVALID・AC-0004-03-FORM・AC-0004-04-UNREACHABLE）
fn refused(pc: &mut Pc, key: &str) -> String {
    let result = pc.register(key);
    println!("実際: 結果={result:?}、保存した鍵={}", pc.fake.world().vault.is_some());
    assert!(pc.fake.world().vault.is_none());
    assert_eq!(pc.connection.connection().state(), ConnectionState::Unregistered);
    let Registration::Refused(reason) = result else { panic!("登録されました") };
    reason
}

#[test]
fn ac_0004_02_invalid_key() {
    assert!(refused(&mut Pc::new(), &"x".repeat(40)).contains("この鍵は無効です"));
}

#[test]
fn ac_0004_03_short_key() {
    let mut pc = Pc::new();
    // オフラインでも同じ答えになるので、サーバーには問い合わせていない
    pc.fake.world().offline = true;
    assert!(refused(&mut pc, &"x".repeat(31)).contains("鍵の形が違います"));
}

#[test]
fn ac_0004_04_unreachable() {
    let mut pc = Pc::new();
    pc.fake.world().offline = true;
    assert!(refused(&mut pc, KEY_A).contains("接続できません"));
}

#[test]
fn ac_0004_05_send_first_then_switch() {
    let mut pc = Pc::with_a();
    pc.videos(&["v1", "v2"]);
    pc.agree(KEY_B);
    let first = pc.step().unwrap();
    let log_while_sending = pc.log();
    pc.send_all();
    pc.fake.world().stop_is_slow = true;
    let stopping = pc.step().unwrap();
    pc.videos(&["last"]); // 停止するまでに記録した分
    pc.fake.world().sources_stopped = true;
    let last = pc.step().unwrap();
    pc.send_all();
    let done = pc.step().unwrap();
    println!("実際: {first:?} → {stopping:?} → {last:?} → {done:?}、送り元={:?}、操作={:?}", pc.owners(), pc.log());
    assert_eq!((first, log_while_sending.len()), (SwitchProgress::SendingFirst { unsent: 2 }, 0));
    assert_eq!(last, SwitchProgress::SendingLast { unsent: 1 });
    assert_eq!(done, SwitchProgress::Done { device_name: "PC-B".into() });
    assert_eq!(pc.owners(), ["PC-A", "PC-A", "PC-A"]);
    assert_eq!(pc.log(), ["停止", "履歴の削除", "再開"]);
    pc.videos(&["after"]);
    pc.send_all();
    assert_eq!(pc.owners()[3], "PC-B");
}

#[test]
fn ac_0004_06_gives_up_after_two_minutes() {
    let mut pc = Pc::with_a();
    pc.agree(KEY_B);
    pc.step();
    pc.videos(&["last"]);
    pc.fake.world().offline = true;
    pc.send();
    pc.fake.pass(119_999);
    let before = pc.step().unwrap();
    pc.fake.pass(1);
    let after = pc.step().unwrap();
    println!("実際: 直前={before:?}、2 分={after:?}、鍵={}、操作={:?}", pc.device(), pc.log());
    assert_eq!(before, SwitchProgress::SendingLast { unsent: 1 });
    assert!(matches!(after, SwitchProgress::NotSwitched(ref t) if t.contains("1 件")));
    assert_eq!((pc.device().as_str(), pc.log()), ("PC-A", vec!["停止", "再開"]));
}

/// 切り替えに同意し、記録と収集が停止して、最後の録画が残っている
fn stopped_with_last_video() -> Pc {
    let mut pc = Pc::with_a();
    pc.agree(KEY_B);
    pc.step();
    pc.videos(&["last"]);
    assert_eq!(pc.log(), ["停止"]);
    pc
}

#[test]
fn ac_0004_22_last_video_is_rejected() {
    let mut pc = stopped_with_last_video();
    pc.fake.world().failures.entry("start").or_default().push_back(answered(400, "invalid_request"));
    pc.send();
    let result = pc.step().unwrap();
    println!("実際: {result:?}、鍵={}、操作={:?}", pc.device(), pc.log());
    assert!(matches!(result, SwitchProgress::NotSwitched(ref t) if t.contains("送信できない") && t.contains("1 件")));
    assert_eq!((pc.device().as_str(), pc.log()), ("PC-A", vec!["停止", "再開"]));
}

#[test]
fn ac_0004_23_key_is_rejected_after_stopping() {
    let mut pc = stopped_with_last_video();
    pc.fake.world().keys.remove(KEY_A);
    pc.send();
    let result = pc.step().unwrap();
    println!("実際: {result:?}、鍵={}、残り={}、操作={:?}", pc.device(), pc.shipping.unsent(), pc.log());
    assert!(matches!(result, SwitchProgress::NotSwitched(ref t) if t.contains("鍵が無効")));
    assert_eq!((pc.device().as_str(), pc.shipping.unsent()), ("PC-A", 1));
    assert_eq!(pc.log(), ["停止", "再開"]);
}

#[test]
fn ac_0004_07_cancel() {
    let mut pc = Pc::with_a();
    for n in 0..1_000 {
        let copy = std::path::PathBuf::from(format!("copy-{n}"));
        pc.fake.world().contents.insert(copy.clone(), (1, format!("資料 {n}")));
        let file = CollectedFile {
            source_path: format!(r"C:\work\{n}.txt"),
            modified_at: at("2026-01-05T09:00:00+09:00"),
            observed_at: at("2026-01-05T09:00:00+09:00"),
            size_bytes: 1,
            copy,
        };
        pc.shipping.accept_document(&file).unwrap();
    }
    pc.agree(KEY_B);
    pc.send_all();
    pc.step();
    pc.connection.cancel_switch();
    let sent = pc.owners().len();
    pc.send();
    println!("実際: 鍵={}、操作={:?}、送った件数={sent} → {}", pc.device(), pc.log(), pc.owners().len());
    assert_eq!((pc.device().as_str(), pc.log().len(), pc.step()), ("PC-A", 0, None));
    assert!(pc.owners().len() > sent);
}

#[test]
fn ac_0004_09_rejected_recording_blocks() {
    let mut pc = Pc::with_a();
    pc.reject_one();
    pc.agree(KEY_B);
    let result = pc.step().unwrap();
    println!("実際: {result:?}、鍵={}、操作={:?}", pc.device(), pc.log());
    assert!(matches!(result, SwitchProgress::NotSwitched(ref t) if t.contains("1 件") && t.contains("削除")));
    assert_eq!((pc.device().as_str(), pc.log().len()), ("PC-A", 0));
}

#[test]
fn ac_0004_10_old_key_is_invalid() {
    let mut pc = Pc::with_a();
    pc.fake.world().keys.remove(KEY_A);
    pc.videos(&["v1", "v2"]);
    pc.send();
    let result = pc.register(KEY_B);
    println!("実際: {result:?}、鍵={}", pc.device());
    let Registration::Refused(reason) = result else { panic!("断りません") };
    assert!(reason.contains("再発行") && reason.contains("アンインストール"));
    assert_eq!(pc.device(), "PC-A");
}

#[test]
fn ac_0004_11_switch_clears_results() {
    let mut pc = Pc::with_a();
    let today = "2026-01-05".parse().unwrap();
    let server = pc.connection.server().unwrap();
    let fetched = pc.results.begin_fetch(today, today).run(&*server);
    pc.results.finish_fetch(fetched);
    assert!(pc.results.day(today).is_some());
    pc.agree(KEY_B);
    pc.step();
    let done = pc.step();
    println!("実際: {done:?}、一覧={:?}、操作={:?}", pc.results.day(today), pc.log());
    assert_eq!(done, Some(SwitchProgress::Done { device_name: "PC-B".into() }));
    assert!(pc.results.day(today).is_none() && pc.results.list(today).is_none());
    // 履歴を消してから再開するので、資料はすべて集め直される
    assert_eq!(pc.log(), ["停止", "履歴の削除", "再開"]);
}

#[test]
fn ac_0004_12_same_name_other_device() {
    let mut pc = Pc::with_a();
    pc.fake.world().keys.insert(KEY_B.into(), ("id-other".into(), "PC-A".into()));
    pc.reject_one();
    pc.agree(KEY_B);
    let result = pc.step();
    println!("実際: {result:?}");
    assert!(matches!(result, Some(SwitchProgress::NotSwitched(_))));
    assert_eq!(pc.fake.world().vault, Some(DeviceKey::parse(KEY_A).unwrap()));
}

#[test]
fn ac_0004_13_reissued_key() {
    let mut pc = Pc::with_a();
    pc.videos(&["v1", "v2"]);
    let ids: Vec<_> = pc.shipping.recordings().iter().map(|r| r.upload_id().to_string()).collect();
    let result = pc.register(KEY_A2);
    pc.send_all();
    let sent: Vec<_> = pc.fake.world().received_by.iter().map(|(_, id)| id.clone()).collect();
    println!("実際: {result:?}、送った upload_id={sent:?}");
    assert_eq!(result, Registration::Registered { device_name: "PC-A".into() });
    assert_eq!(sent, ids);
}

#[test]
fn ac_0004_18_plain_http_url() {
    let mut pc = Pc::with_a();
    pc.fake.world().url = "http://storage.example/upload".into();
    pc.videos(&["v"]);
    pc.send_all();
    let calls: Vec<_> = pc.fake.world().calls.iter().map(|c| c.0).collect();
    println!("実際: 呼び出し={calls:?}");
    assert_eq!(calls, ["start"]);
    assert_eq!(pc.shipping.recordings()[0].state(), ShipmentState::Waiting);
}

/// 鍵が無効になり、送信待ちの録画が 3 件ある
fn unauthorized() -> Pc {
    let mut pc = Pc::with_a();
    pc.fake.world().keys.remove(KEY_A);
    pc.videos(&["v1", "v2", "v3"]);
    pc.send_all();
    pc
}

#[test]
fn ac_0004_19_unauthorized_stops() {
    let mut pc = unauthorized();
    pc.fake.pass(3_600_000);
    pc.send_all();
    let notices = pc.fake.world().notices.clone();
    let left = pc.shipping.unsent();
    println!("実際: 通知={notices:?}、残り={left}、記録と収集への操作={:?}", pc.log());
    assert_eq!(notices, [DeliveryNotice::KeyRejected]);
    assert_eq!((left, pc.log().len()), (3, 0));
    // 起動し直しても、鍵が無効なことを覚えている
    assert_eq!(Pc::boot(pc.fake).connection.initial_link(), LinkState::KeyRejected);
}

#[test]
fn ac_0004_20_replaced_key_continues() {
    let mut pc = unauthorized();
    pc.register(KEY_A2);
    pc.send_all();
    println!("実際: 送った件数={}、残り={}", pc.owners().len(), pc.shipping.unsent());
    assert_eq!((pc.owners().len(), pc.shipping.unsent()), (3, 0));
}

#[test]
fn ac_0004_21_unregistered_prompt() {
    let mut pc = Pc::new();
    pc.connection.notify_if_unregistered();
    pc.videos(&["v"]);
    pc.send_all();
    let notices = pc.fake.world().notices.clone();
    let status = pc.shipping.status();
    println!("実際: 通知={notices:?}、状態={:?}、送信待ち={}", status.link, status.waiting_recordings);
    assert_eq!(notices, [DeliveryNotice::RegistrationNeeded]);
    assert_eq!((status.link, status.waiting_recordings), (LinkState::Unregistered, 1));
}

#[test]
fn key_is_masked_in_debug() {
    let key = DeviceKey::parse(&format!(" {KEY_A}\r\n")).unwrap();
    assert_eq!((key.expose(), format!("{key:?}").as_str()), (KEY_A, "DeviceKey(***)"));
}

/// 前の鍵で送っていたものの答えが、登録し直した後に届く
#[test]
fn late_answer_for_the_old_key_does_not_reject_the_new_one() {
    let mut pc = Pc::with_a();
    pc.videos(&["v1", "v2"]);
    let (server, generation) = (pc.connection.server().unwrap(), pc.shipping.generation());
    let jobs = pc.shipping.next_jobs();
    assert!(matches!(pc.register(KEY_A2), Registration::Registered { .. }));
    pc.fake.world().keys.remove(KEY_A);
    for job in &jobs {
        let outcome = job.run(&*server, &pc.fake);
        pc.shipping.finish(generation, &job.key, outcome);
    }
    assert_eq!(pc.shipping.link(), LinkState::Online);
    pc.send_all();
    assert_eq!((pc.owners().len(), pc.shipping.unsent()), (2, 0));
    assert!(pc.fake.world().notices.is_empty());
}

/// 切り替える前に始めた取得の結果は、切り替えた後の一覧に入れない
#[test]
fn late_fetch_for_the_old_device_is_dropped() {
    let mut pc = Pc::with_a();
    let today = "2026-01-05".parse().unwrap();
    let server = pc.connection.server().unwrap();
    let fetched = pc.results.begin_fetch(today, today).run(&*server);
    pc.agree(KEY_B);
    pc.step();
    assert!(matches!(pc.step(), Some(SwitchProgress::Done { .. })));
    pc.results.finish_fetch(fetched);
    assert!(pc.results.day(today).is_none());
}

#[test]
fn nothing_is_sent_with_a_rejected_key() {
    let pc = unauthorized();
    assert!(pc.connection.server().is_none());
    assert_eq!(pc.connection.initial_link(), LinkState::KeyRejected);
}

/// 切り替えの途中で保存できなくなるか終了しても、鍵と接続先は同じ PC のものになる
#[test]
fn ac_0004_24_key_and_device_never_disagree() {
    for saves in 0..=2 {
        let mut pc = Pc::with_a();
        pc.agree(KEY_B);
        pc.step();
        pc.fake.world().connection_saves_left = Some(saves);
        let result = pc.step().unwrap();
        let expected = if saves < 2 { ("PC-A", KEY_A) } else { ("PC-B", KEY_B) };
        println!("実際: 保存できた回数={saves}：{result:?}、PC={}", pc.device());
        assert_eq!(matches!(result, SwitchProgress::Done { .. }), saves == 2);
        assert_eq!(pc.device(), expected.0);
        pc.fake.world().connection_saves_left = None;
        let pc = Pc::boot(pc.fake);
        assert_eq!(pc.device(), expected.0);
        assert_eq!(pc.fake.world().vault, Some(DeviceKey::parse(expected.1).unwrap()));
    }
}

/// 鍵を保存した直後に終了しても、次の起動で切り替えを終え、残りの削除を続ける
#[test]
fn ac_0004_25_switch_continues_after_a_crash() {
    let mut pc = Pc::with_a();
    let key = DeviceKey::parse(KEY_B).unwrap();
    {
        let mut w = pc.fake.world();
        w.connection.begin_switch("kenbun.example.com", "id-b", "PC-B", key.fingerprint());
        w.vault = Some(key);
        w.source_log.clear();
    }
    let mut again = Pc::boot(pc.fake.clone());
    again.connection.clear_previous_device(&mut again.results);
    println!("実際: PC={}、依頼={:?}", again.device(), again.log());
    assert_eq!((again.device().as_str(), again.log()), ("PC-B", vec!["履歴の削除"]));
    // 履歴の削除が終わるまでは、起動のたびに続ける
    assert!(Pc::boot(pc.fake.clone()).connection.connection().must_clear());
    again.connection.history_cleared();
    pc = Pc::boot(pc.fake);
    assert!(!pc.connection.connection().must_clear());
}

/// 鍵のファイルを読めないときも、残りを送れないまま別の PC の鍵に切り替えない（INV-0320）
#[test]
fn unreadable_key_with_unsent_records_refuses_another_device() {
    let mut pc = Pc::with_a();
    pc.videos(&["v"]);
    pc.fake.world().vault = None;
    let mut pc = Pc::boot(pc.fake);
    let Registration::Refused(reason) = pc.register(KEY_B) else { panic!("断りませんでした") };
    println!("実際: {reason}");
    assert!(reason.contains("読み取れず") && reason.contains("1 件"));
    // 同じ PC の鍵を登録し直せば、続きを送れる
    assert!(matches!(pc.register(KEY_A2), Registration::Registered { .. }));
    pc.send_all();
    assert_eq!(pc.owners(), ["PC-A"]);
}

/// 今の鍵で送れないなら、記録中は、停止する前に断る。停止すると、送れないものが増えるため（INV-0321-SWITCH-ORDER）
#[test]
fn recording_is_not_stopped_only_to_refuse_the_switch() {
    let mut pc = Pc::with_a();
    pc.connection.key_rejected();
    pc.fake.world().sources_holding = true;
    let Registration::Refused(reason) = pc.register(KEY_B) else { panic!("断りませんでした") };
    println!("実際: {reason}、依頼={:?}", pc.log());
    assert!(reason.contains("無効で") && pc.log().is_empty());
    // 一時停止などで残りが無ければ、切り替えられる
    pc.fake.world().sources_holding = false;
    pc.agree(KEY_B);
    // 同意した後に記録が始まっても、停止せずに断る
    pc.fake.world().sources_holding = true;
    assert!(matches!(pc.step(), Some(SwitchProgress::NotSwitched(_))) && pc.log().is_empty());
}

/// 残してアンインストールした後でも、残りが無くなっていれば別の PC の鍵を登録できる
#[test]
fn another_device_can_be_registered_when_nothing_is_left() {
    let mut pc = Pc::with_a();
    pc.connection.unregister(true).unwrap();
    pc.agree(KEY_B);
    assert_eq!(pc.step(), Some(SwitchProgress::SendingLast { unsent: 0 }));
    assert_eq!(pc.step(), Some(SwitchProgress::Done { device_name: "PC-B".into() }));
}

/// 残りは無いのに停止が終わらないときは、残りの件数ではなく、停止できなかったと伝える
#[test]
fn ac_0004_32_sources_did_not_stop() {
    let mut pc = Pc::with_a();
    pc.fake.world().stop_is_slow = true;
    pc.agree(KEY_B);
    pc.step();
    pc.fake.pass(120_000);
    let Some(SwitchProgress::NotSwitched(reason)) = pc.step() else { panic!("あきらめませんでした") };
    println!("実際: {reason}");
    assert!(reason.contains("停止できなかった"));
    assert_eq!(pc.log(), ["停止", "再開"]);
}

/// 前の PC の結果を削除できなければ、次の起動でもう一度削除する
#[test]
fn failed_deletion_is_tried_again_at_the_next_start() {
    let mut pc = Pc::with_a();
    pc.agree(KEY_B);
    pc.step();
    pc.fake.world().results_unsavable = true;
    assert!(matches!(pc.step(), Some(SwitchProgress::Done { .. })));
    pc.connection.history_cleared();
    pc.fake.world().results_unsavable = false;
    let mut pc = Pc::boot(pc.fake);
    assert!(pc.connection.connection().must_clear());
    pc.connection.clear_previous_device(&mut pc.results);
    pc.connection.history_cleared();
    assert!(!Pc::boot(pc.fake).connection.connection().must_clear());
}
fn rejected_change(pc: &mut Pc) -> TaskChange {
    let change = TaskChange {
        task_id: "t1".into(),
        change_number: 1,
        title: "見積書を送る".into(),
        note: String::new(),
        planned_date: "2026-01-06".parse().unwrap(),
        state: TaskState::Open,
        created_at: at("2026-01-05T09:00:00+09:00"),
    };
    pc.results.change(change).unwrap();
    let sent = pc.results.next_changes().remove(0);
    pc.results.finish_change(&sent, Err(answered(400, "invalid_request")));
    sent
}

#[test]
fn ac_0004_27_rejected_change_is_not_lost() {
    let mut pc = Pc::with_a();
    let change = rejected_change(&mut pc);
    let Registration::Refused(reason) = pc.register(KEY_B) else { panic!("断りません") };
    println!("実際: {reason}、残っている変更={}", pc.results.rejected_changes().count());
    assert!(reason.contains("1 件") && reason.contains("確認した"));
    assert_eq!((pc.device().as_str(), pc.results.rejected_changes().count(), pc.log().len()), ("PC-A", 1, 0));
    pc.results.acknowledge_rejected(&change.task_id, change.change_number);
    assert!(matches!(pc.register(KEY_B), Registration::NeedsConsent { .. }));
}

/// 先に送っている間に断られたら、停止せずに、切り替えをやめる
#[test]
fn ac_0004_31_change_rejected_while_sending_first() {
    let mut pc = Pc::with_a();
    pc.agree(KEY_B);
    rejected_change(&mut pc);
    let step = pc.step();
    println!("実際: {step:?}、鍵={}、操作={:?}", pc.device(), pc.log());
    assert!(matches!(step, Some(SwitchProgress::NotSwitched(t)) if t.contains("確認した")));
    assert_eq!((pc.device().as_str(), pc.results.rejected_changes().count(), pc.log().len()), ("PC-A", 1, 0));
}
#[test]
fn ac_0004_28_change_rejected_after_stopping() {
    let mut pc = Pc::with_a();
    pc.agree(KEY_B);
    assert!(matches!(pc.step(), Some(SwitchProgress::SendingLast { .. })));
    rejected_change(&mut pc);
    assert!(matches!(pc.step(), Some(SwitchProgress::NotSwitched(t)) if t.contains("確認した")));
    println!("実際: 操作={:?}、鍵={}", pc.log(), pc.device());
    assert_eq!((pc.log(), pc.device().as_str()), (vec!["停止", "再開"], "PC-A"));
}

/// 今の鍵で送れないときは、確認しても切り替えられないので、鍵の再発行を案内する
#[test]
fn ac_0004_29_unsendable_is_told_first() {
    let mut pc = Pc::with_a();
    rejected_change(&mut pc);
    pc.connection.key_rejected();
    pc.fake.world().sources_holding = true;
    let Registration::Refused(reason) = pc.register(KEY_B) else { panic!("断りません") };
    println!("実際: {reason}、残っている変更={}", pc.results.rejected_changes().count());
    assert!(reason.contains("再発行") && !reason.contains("確認した"), "{reason}");
    pc.connection.unregister(true).unwrap();
    let Registration::Refused(reason) = pc.register(KEY_B) else { panic!("断りません") };
    assert!(reason.contains("PC-A の鍵を登録") && !reason.contains("確認した"), "{reason}");
    pc.fake.world().sources_holding = false;
    let Registration::Refused(reason) = pc.register(KEY_B) else { panic!("断りません") };
    assert!(reason.contains("確認した"), "{reason}");
}
