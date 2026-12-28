//! 公開契約どおりに答える、HTTPS の模擬サーバー。

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use chrono::{SecondsFormat, TimeDelta, Utc};
use kenbun::platform::web::Trust;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use ureq::tls::Certificate;

pub const KEY_A: &str = "pc-a-key-0123456789abcdef0123456789abcdef";
pub const KEY_B: &str = "pc-b-key-0123456789abcdef0123456789abcdef";

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

#[derive(Default)]
pub struct World {
    pub requests: Vec<Request>,
    /// 受け付けた送信。upload_id ごとの、始めるときの本文
    pub started: BTreeMap<String, Value>,
    pub contents: BTreeMap<String, Vec<u8>>,
    pub received: Vec<String>,
    pub tasks: BTreeMap<String, Value>,
    pub hits: Value,
    /// getDay の答え。日付は、聞かれた日にする
    pub day: Value,
    /// パスごとの、決まった応答（状態コード・転送先・内容）。GitHub のリリースの代わり
    pub files: BTreeMap<String, (u16, Option<String>, Vec<u8>)>,
    /// 次の呼び出しから順に返す失敗。`始める`・`内容`・`完了` の操作ごとに持つ
    pub failures: BTreeMap<&'static str, VecDeque<(u16, Value)>>,
    /// 鍵を無効にした
    pub is_revoked: bool,
    /// この種類は受け付けない
    pub refused_kind: Option<String>,
    /// やるべき作業の変更を断る
    pub refuses_tasks: bool,
    /// この種類は、混み合っていると答える
    pub busy_kind: Option<String>,
}

pub struct MockServer {
    pub host: String,
    pub trust: Trust,
    world: Arc<Mutex<World>>,
    offline: Arc<AtomicBool>,
    slow: Arc<AtomicBool>,
}

impl MockServer {
    pub fn start() -> Self {
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
        let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .unwrap();
        let config = Arc::new(config);
        let trust = Trust::Only(vec![Certificate::from_pem(made.cert.pem().as_bytes()).unwrap()]);
        // アプリと同じ名前で待つ。Windows は先に ::1 へ接続するので、127.0.0.1 だけで待つと、接続のたびに待たされる
        let listener = TcpListener::bind("localhost:0").unwrap();
        let host = format!("localhost:{}", listener.local_addr().unwrap().port());
        let server = Self {
            host: host.clone(),
            trust,
            world: Arc::default(),
            offline: Arc::default(),
            slow: Arc::default(),
        };
        let (world, offline, slow) = (server.world.clone(), server.offline.clone(), server.slow.clone());
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if offline.load(Ordering::SeqCst) {
                    continue;
                }
                let (config, world, host, slow) = (config.clone(), world.clone(), host.clone(), slow.clone());
                thread::spawn(move || serve(stream, config, &world, &host, &slow));
            }
        });
        server
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }

    pub fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::SeqCst);
    }

    /// 真の間、内容の受け取りを終えない
    pub fn set_slow(&self, slow: bool) {
        self.slow.store(slow, Ordering::SeqCst);
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.set_slow(false);
    }
}

fn serve(stream: TcpStream, config: Arc<ServerConfig>, world: &Mutex<World>, host: &str, slow: &AtomicBool) {
    let Ok(tls) = ServerConnection::new(config) else { return };
    let mut reader = BufReader::new(StreamOwned::new(tls, stream));
    let Some(request) = read_request(&mut reader) else { return };
    while request.method == "PUT" && request.path.starts_with("/storage/") && slow.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(20));
    }
    let (status, location, content) = {
        let mut world = world.lock().unwrap();
        world.requests.push(request.clone());
        world.files.get(&request.path).cloned().unwrap_or_else(|| {
            let (status, body) = answer(&mut world, &request, host);
            (status, None, if body.is_null() { Vec::new() } else { body.to_string().into_bytes() })
        })
    };
    let location = location.map(|l| format!("Location: {l}\r\n")).unwrap_or_default();
    let date = Utc::now().format("%a, %d %b %Y %H:%M:%S GMT");
    let head = format!(
        "HTTP/1.1 {status} X\r\nDate: {date}\r\n{location}Content-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        content.len()
    );
    let mut stream = reader.into_inner();
    let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&content));
    stream.conn.send_close_notify();
    let _ = stream.flush();
}

fn read_request(reader: &mut impl BufRead) -> Option<Request> {
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut words = line.split_whitespace();
    let (method, path) = (words.next()?.to_string(), words.next()?.to_string());
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim_end().split_once(": ") else { break };
        headers.insert(name.to_lowercase(), value.to_string());
    }
    // 公開契約のアップロード先は、長さの分からない送り方を受け付けない
    let length = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Request { method, path, headers, body })
}

pub fn error(status: u16, code: &str) -> (u16, Value) {
    (status, json!({ "code": code, "message": format!("模擬サーバーの答え（{code}）") }))
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn answer(world: &mut World, request: &Request, host: &str) -> (u16, Value) {
    let operation = match request.path.as_str() {
        "/v1/uploads" => "始める",
        path if path.starts_with("/storage/") => "内容",
        path if path.ends_with("/complete") => "完了",
        path if path.starts_with("/v1/tasks/") => "作業の変更",
        _ => "",
    };
    if let Some(failure) = world.failures.get_mut(operation).and_then(VecDeque::pop_front) {
        return failure;
    }
    if let Some(id) = request.path.strip_prefix("/storage/") {
        world.contents.insert(id.to_string(), request.body.clone());
        return (200, Value::Null);
    }
    let bearer = |key: &str| request.headers.get("authorization") == Some(&format!("Bearer {key}"));
    let name = match () {
        () if world.is_revoked => return error(401, "invalid_key"),
        () if bearer(KEY_A) => "PC-A",
        () if bearer(KEY_B) => "PC-B",
        () => return error(401, "invalid_key"),
    };
    let path = request.path.split('?').next().unwrap_or_default();
    match (request.method.as_str(), path) {
        ("GET", "/v1/status") => {
            (200, json!({ "device_id": format!("id-{name}"), "device_name": name, "server_time": now() }))
        }
        ("POST", "/v1/uploads") => start_upload(world, request.json(), host),
        ("POST", "/v1/documents/missing") => (204, Value::Null),
        ("POST", "/v1/search") => (200, json!({ "hits": world.hits })),
        ("POST", path) => {
            let id = path.trim_start_matches("/v1/uploads/").trim_end_matches("/complete").to_string();
            complete_upload(world, &id)
        }
        ("PUT", _) if world.refuses_tasks => error(400, "invalid_request"),
        ("PUT", path) => {
            let id = path.trim_start_matches("/v1/tasks/").to_string();
            let mut task = request.json();
            // 持っている番号より大きいときだけ反映する
            let number = |task: &Value| task["change_number"].as_u64().unwrap_or(0);
            if let Some(held) = world.tasks.get(&id).filter(|held| number(&task) <= number(held)) {
                return (200, held.clone());
            }
            task["task_id"] = json!(id);
            task["origin"] = json!("user");
            world.tasks.insert(id, task.clone());
            (200, task)
        }
        ("GET", path) if path.starts_with("/v1/days/") => {
            let mut day = if world.day.is_null() {
                json!({ "analysis_state": "no_recordings", "analyzed_until": null, "activities": [] })
            } else {
                world.day.clone()
            };
            day["date"] = json!(path.trim_start_matches("/v1/days/"));
            (200, day)
        }
        ("GET", "/v1/tasks") => {
            let tasks: Vec<_> = world.tasks.values().cloned().collect();
            (200, json!({ "analyzed_until": null, "tasks": tasks }))
        }
        _ => error(404, "not_found"),
    }
}

fn start_upload(world: &mut World, body: Value, host: &str) -> (u16, Value) {
    let kind = body["kind"].as_str().map(String::from);
    if world.refused_kind.is_some() && world.refused_kind == kind {
        return error(400, "invalid_request");
    }
    if world.busy_kind.is_some() && world.busy_kind == kind {
        return error(503, "server_error");
    }
    let id = body["upload_id"].as_str().unwrap_or_default().to_string();
    if world.received.contains(&id) {
        return (200, json!({ "state": "received" }));
    }
    if world.started.get(&id).is_some_and(|before| *before != body) {
        return error(409, "upload_conflict");
    }
    // 保存先によっては、内容の長さも署名に含めて指定する
    let mut headers = json!({ "x-test-upload": "1" });
    if body["kind"] == "screen_video" {
        headers["Content-Length"] = json!(body["size_bytes"].to_string());
    }
    world.started.insert(id.clone(), body);
    let expires_at = (Utc::now() + TimeDelta::hours(1)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let url = format!("https://{host}/storage/{id}");
    (200, json!({ "state": "upload_required", "upload_url": url, "upload_headers": headers, "expires_at": expires_at }))
}

fn complete_upload(world: &mut World, id: &str) -> (u16, Value) {
    let Some(started) = world.started.get(id) else { return error(404, "not_found") };
    let Some(content) = world.contents.get(id) else { return error(409, "content_missing") };
    let sha256: String = Sha256::digest(content).iter().map(|byte| format!("{byte:02x}")).collect();
    if started["size_bytes"] != json!(content.len()) || started["sha256"] != json!(sha256) {
        return error(409, "content_mismatch");
    }
    if !world.received.iter().any(|r| r == id) {
        world.received.push(id.to_string());
    }
    (200, json!({ "upload_id": id, "state": "received", "received_at": now() }))
}
