//! 新しいバージョンの取得と、配布元の署名の検証。実際の HTTPS で確認する。

mod support;

use std::io::Cursor;

use kenbun::upkeep::domain::app_version::AppVersion;
use kenbun::upkeep::domain::ports::ReleaseSource;
use kenbun::upkeep::infrastructure::github_releases::{GithubReleases, ReleaseSite};
use minisign::{KeyAlgorithm, KeyPair};
use support::server::MockServer;

const CONTENT: &[u8] = b"installer of v1.2.3";

struct Site {
    server: MockServer,
    keys: KeyPair,
    folder: tempfile::TempDir,
}

impl Site {
    /// `signed` は署名した内容、`comment` は署名に含めるバージョン
    fn new(signed: &[u8], comment: &str) -> Self {
        Self::with(KeyAlgorithm::Ed25519, signed, comment)
    }

    fn with(algorithm: KeyAlgorithm, signed: &[u8], comment: &str) -> Self {
        let server = MockServer::start();
        let keys = KeyPair::generate_unencrypted_keypair(algorithm).unwrap();
        let signature = minisign::sign(Some(&keys.pk), &keys.sk, Cursor::new(signed), Some(comment), None).unwrap();
        let moved = format!("https://{}/moved/setup", server.host);
        let files = [
            ("/latest", (200, None, br#"{"tag_name":"v1.2.3"}"#.to_vec())),
            // GitHub と同じように、内容は別の場所へ転送する
            ("/download/v1.2.3/kenbun-setup.exe", (302, Some(moved), Vec::new())),
            ("/moved/setup", (200, None, CONTENT.to_vec())),
            ("/download/v1.2.3/kenbun-setup.exe.minisig", (200, None, signature.to_string().into_bytes())),
        ];
        server.world().files = files.into_iter().map(|(path, file)| (path.to_string(), file)).collect();
        Self { server, keys, folder: tempfile::tempdir().unwrap() }
    }

    fn releases(&self, public_key: &str) -> GithubReleases {
        let site = ReleaseSite {
            latest_url: format!("https://{}/latest", self.server.host),
            download_url: format!("https://{}/download", self.server.host),
        };
        GithubReleases::new(&self.server.trust, site, self.folder.path(), public_key)
    }

    fn public_key(&self) -> String {
        self.keys.pk.to_box().unwrap().to_string()
    }
}

#[test]
fn downloads_and_verifies_the_latest() {
    // minisign の、前からある方式と、新しい既定の方式
    for algorithm in [KeyAlgorithm::Ed25519, KeyAlgorithm::SlhDsa] {
        let site = Site::with(algorithm, CONTENT, "kenbun v1.2.3");
        let releases = site.releases(&site.public_key());
        let version = releases.latest().unwrap();
        let installer = releases.download(version).unwrap();
        let genuine = releases.is_genuine(&installer);
        println!("実際: {algorithm}：バージョン={version}、署名の検証={genuine}");
        assert_eq!(Some(version), AppVersion::parse("v1.2.3"));
        assert_eq!(std::fs::read(&installer).unwrap(), CONTENT);
        assert!(genuine);
        releases.delete(&installer);
        assert!(!installer.exists());
    }
}

#[test]
fn rejects_what_the_publisher_did_not_sign() {
    let other = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap().pk.to_box().unwrap().to_string();
    let cases = [
        ("内容が違う", Site::new(b"something else", "kenbun v1.2.3"), None),
        ("前のバージョンの署名", Site::new(CONTENT, "kenbun v1.2.2"), None),
        ("別の鍵", Site::new(CONTENT, "kenbun v1.2.3"), Some(other)),
        ("鍵が無い", Site::new(CONTENT, "kenbun v1.2.3"), Some(String::new())),
    ];
    for (name, site, key) in cases {
        let releases = site.releases(&key.unwrap_or_else(|| site.public_key()));
        let installer = releases.download(releases.latest().unwrap()).unwrap();
        let genuine = releases.is_genuine(&installer);
        println!("実際: {name}：署名の検証={genuine}");
        assert!(!genuine, "{name}");
    }
}

#[test]
fn failed_download_is_an_error() {
    let site = Site::new(CONTENT, "kenbun v1.2.3");
    site.server.world().files.remove("/moved/setup");
    let releases = site.releases(&site.public_key());
    let result = releases.download(releases.latest().unwrap());
    println!("実際: 取得の結果={result:?}");
    assert!(result.is_err());
}
