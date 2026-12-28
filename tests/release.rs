//! 新しいバージョンの取得と、GitHub が返すハッシュ値との照合。実際の HTTPS で確認する。

mod support;

use std::path::PathBuf;

use kenbun::upkeep::domain::app_version::AppVersion;
use kenbun::upkeep::domain::ports::ReleaseSource;
use kenbun::upkeep::infrastructure::github_releases::{GithubReleases, ReleaseSite};
use sha2::{Digest, Sha256};
use support::server::MockServer;

const CONTENT: &[u8] = b"installer of v1.2.3";

struct Site {
    server: MockServer,
    releases: GithubReleases,
    _folder: tempfile::TempDir,
}

impl Site {
    /// 最新のリリースの応答を決める
    fn new(tag: &str, digest: Option<&str>) -> Self {
        let server = MockServer::start();
        let moved = format!("https://{}/moved/setup", server.host);
        server.world().files = [
            // GitHub と同じように、内容は別の場所へ転送する
            ("/download/v1.2.3/kenbun-setup.exe", (302, Some(moved), Vec::new())),
            ("/moved/setup", (200, None, CONTENT.to_vec())),
        ]
        .map(|(path, file)| (path.to_string(), file))
        .into();
        let folder = tempfile::tempdir().unwrap();
        let site = ReleaseSite {
            latest_url: format!("https://{}/latest", server.host),
            download_url: format!("https://{}/download", server.host),
        };
        let releases = GithubReleases::new(&server.trust, site, folder.path());
        let site = Self { server, releases, _folder: folder };
        site.publish(tag, digest);
        site
    }

    fn publish(&self, tag: &str, digest: Option<&str>) {
        let assets = serde_json::json!([
            { "name": "other.zip", "digest": digest_of(b"other") },
            { "name": "kenbun-setup.exe", "digest": digest },
        ]);
        let body = serde_json::json!({ "tag_name": tag, "assets": assets }).to_string().into_bytes();
        self.server.world().files.insert("/latest".into(), (200, None, body));
    }

    fn download(&self) -> Result<PathBuf, String> {
        self.releases.download(AppVersion::parse("v1.2.3").unwrap())
    }
}

fn digest_of(content: &[u8]) -> String {
    let hex: String = Sha256::digest(content).iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

#[test]
fn downloads_and_checks_the_latest() {
    let lower = digest_of(CONTENT);
    let upper = format!("sha256:{}", lower.trim_start_matches("sha256:").to_uppercase());
    for digest in [lower, upper] {
        let site = Site::new("v1.2.3", Some(&digest));
        let version = site.releases.latest().unwrap();
        let installer = site.download().unwrap();
        let genuine = site.releases.is_genuine(&installer);
        println!("実際: バージョン={version}、{digest} との一致={genuine}");
        assert_eq!(Some(version), AppVersion::parse("v1.2.3"));
        assert_eq!(std::fs::read(&installer).unwrap(), CONTENT);
        assert!(genuine);
        site.releases.delete(&installer);
        let left = std::fs::read_dir(installer.parent().unwrap()).unwrap().count();
        println!("実際: 削除した後に残ったファイル={left}");
        assert_eq!(left, 0);
    }
}

#[test]
fn rejects_what_differs_from_the_hash() {
    let site = Site::new("v1.2.3", Some(&digest_of(b"installer of v1.2.4")));
    let broken = site.releases.is_genuine(&site.download().unwrap());

    let site = Site::new("v1.2.3", Some(&digest_of(CONTENT)));
    let installer = site.download().unwrap();
    std::fs::write(&installer, b"installer of v1.2.4").unwrap();
    let changed = site.releases.is_genuine(&installer);

    let installer = site.download().unwrap();
    std::fs::remove_file(installer.with_extension("sha256")).unwrap();
    let lost = site.releases.is_genuine(&installer);
    println!("実際: 取得したときの違い={broken}、取得した後の変化={changed}、保存したハッシュ値が無い={lost}");
    assert_eq!((broken, changed, lost), (false, false, false));
}

#[test]
fn does_not_download_without_a_usable_hash() {
    let good = digest_of(CONTENT);
    let cases = [
        ("ハッシュ値が無い", "v1.2.3", None),
        ("方式が違う", "v1.2.3", Some(good.replace("sha256", "sha512"))),
        ("短い", "v1.2.3", Some(good[..good.len() - 1].to_string())),
        ("16 進でない", "v1.2.3", Some(format!("{}g", &good[..good.len() - 1]))),
        ("調べた後に新しいリリースが出た", "v1.2.4", Some(good.clone())),
    ];
    for (name, tag, digest) in cases {
        let site = Site::new(tag, digest.as_deref());
        let result = site.download();
        println!("実際: {name}：取得の結果={result:?}");
        assert!(result.is_err(), "{name}");
    }
}

#[test]
fn failed_download_is_an_error() {
    let site = Site::new("v1.2.3", Some(&digest_of(CONTENT)));
    site.server.world().files.remove("/moved/setup");
    let result = site.download();
    println!("実際: 取得の結果={result:?}");
    assert!(result.is_err());
}
