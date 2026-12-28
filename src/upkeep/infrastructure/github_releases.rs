use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;
use ureq::Agent;

use crate::platform::log;
use crate::platform::web::{self, Trust};
use crate::upkeep::domain::app_version::AppVersion;
use crate::upkeep::domain::ports::ReleaseSource;

const INSTALLER: &str = "kenbun-setup.exe";
const MAX_INSTALLER_BYTES: u64 = 500_000_000;

/// リリースの場所。
#[derive(Debug, Clone)]
pub struct ReleaseSite {
    pub latest_url: String,
    /// この後に `/<タグ>/<ファイル名>` を付ける
    pub download_url: String,
}

impl Default for ReleaseSite {
    fn default() -> Self {
        let repository = env!("CARGO_PKG_REPOSITORY");
        let name = repository.trim_start_matches("https://github.com/");
        Self {
            latest_url: format!("https://api.github.com/repos/{name}/releases/latest"),
            download_url: format!("{repository}/releases/download"),
        }
    }
}

#[derive(Deserialize)]
struct LatestRelease {
    tag_name: String,
}

/// GitHub のリリースから、インストーラーと署名を取得する。
pub struct GithubReleases {
    agent: Agent,
    site: ReleaseSite,
    folder: PathBuf,
    /// 配布元の公開鍵（minisign の形）
    public_key: String,
}

impl GithubReleases {
    pub fn new(trust: &Trust, site: ReleaseSite, folder: &Path, public_key: &str) -> Self {
        // リリースのファイルは、別のホストに転送される
        let agent = web::agent(trust, 5);
        Self { agent, site, folder: folder.to_path_buf(), public_key: public_key.to_string() }
    }

    fn save(&self, url: &str, to: &Path) -> Result<(), String> {
        let mut response = self.agent.get(url).call().map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("{} が返りました", response.status()));
        }
        let mut content = response.body_mut().with_config().limit(MAX_INSTALLER_BYTES).reader();
        let mut file = File::create(to).map_err(|e| e.to_string())?;
        io::copy(&mut content, &mut file).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())
    }

    fn verify(&self, installer: &Path) -> Result<(), String> {
        let text = |e: minisign_verify::Error| e.to_string();
        let key = PublicKey::decode(&self.public_key).map_err(text)?;
        let signature = Signature::from_file(signature_path(installer)).map_err(text)?;
        // 署名にはバージョンも含める。前のバージョンの正しいファイルを、新しいものとして渡されないようにする
        let version = installer.parent().and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or_default();
        if signature.trusted_comment() != format!("kenbun {version}") {
            return Err("署名のバージョンが違います".into());
        }
        let mut verifier = key.verify_stream(&signature).map_err(text)?;
        let mut file = File::open(installer).map_err(|e| e.to_string())?;
        let mut buffer = vec![0; 1 << 20];
        loop {
            match io::Read::read(&mut file, &mut buffer).map_err(|e| e.to_string())? {
                0 => break,
                read => verifier.update(&buffer[..read]),
            }
        }
        verifier.finalize().map_err(text)
    }
}

impl ReleaseSource for GithubReleases {
    fn latest(&self) -> Result<AppVersion, String> {
        let mut response = self.agent.get(&self.site.latest_url).call().map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("{} が返りました", response.status()));
        }
        let release: LatestRelease = response.body_mut().read_json().map_err(|e| e.to_string())?;
        AppVersion::parse(&release.tag_name).ok_or_else(|| format!("タグの形が違います（{}）", release.tag_name))
    }

    fn download(&self, version: AppVersion) -> Result<PathBuf, String> {
        // 前に取得したものは、使い終わっているので消す
        let _ = fs::remove_dir_all(&self.folder);
        let folder = self.folder.join(version.to_string());
        fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let installer = folder.join(INSTALLER);
        let url = format!("{}/{version}/{INSTALLER}", self.site.download_url);
        self.save(&format!("{url}.minisig"), &signature_path(&installer))?;
        self.save(&url, &installer)?;
        Ok(installer)
    }

    fn is_genuine(&self, installer: &Path) -> bool {
        self.verify(installer)
            .inspect_err(|e| log::write(&format!("インストーラーの署名を検証できませんでした。{e}")))
            .is_ok()
    }

    fn delete(&self, installer: &Path) {
        for file in [installer.to_path_buf(), signature_path(installer)] {
            if let Err(e) = fs::remove_file(&file) {
                log::write(&format!("検証できなかったファイルを削除できませんでした。{e}"));
            }
        }
    }
}

fn signature_path(installer: &Path) -> PathBuf {
    let mut name = installer.as_os_str().to_owned();
    name.push(".minisig");
    name.into()
}
