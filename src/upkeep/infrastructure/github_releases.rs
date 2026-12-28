use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};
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
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    /// GitHub が計算したハッシュ値（`sha256:<16 進>`）
    digest: Option<String>,
}

impl LatestRelease {
    fn version(&self) -> Result<AppVersion, String> {
        AppVersion::parse(&self.tag_name).ok_or_else(|| format!("タグの形が違います（{}）", self.tag_name))
    }

    fn installer_hash(&self) -> Result<String, String> {
        let asset = self.assets.iter().find(|a| a.name == INSTALLER).ok_or("インストーラーがありません")?;
        let digest = asset.digest.as_deref().ok_or("インストーラーのハッシュ値がありません")?;
        digest
            .strip_prefix("sha256:")
            .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| format!("ハッシュ値の形が違います（{digest}）"))
    }
}

/// GitHub のリリースから、インストーラーとハッシュ値を取得する。
pub struct GithubReleases {
    agent: Agent,
    site: ReleaseSite,
    folder: PathBuf,
}

impl GithubReleases {
    pub fn new(trust: &Trust, site: ReleaseSite, folder: &Path) -> Self {
        // リリースのファイルは、別のホストに転送される
        let agent = web::agent(trust, 5);
        Self { agent, site, folder: folder.to_path_buf() }
    }

    fn latest_release(&self) -> Result<LatestRelease, String> {
        let mut response = self.agent.get(&self.site.latest_url).call().map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("{} が返りました", response.status()));
        }
        response.body_mut().read_json().map_err(|e| e.to_string())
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
        let expected = fs::read_to_string(hash_path(installer)).map_err(|e| e.to_string())?;
        let actual = hash(installer).map_err(|e| e.to_string())?;
        if actual == expected { Ok(()) } else { Err(format!("配布元は {expected}、ファイルは {actual} です")) }
    }
}

impl ReleaseSource for GithubReleases {
    fn latest(&self) -> Result<AppVersion, String> {
        self.latest_release()?.version()
    }

    fn download(&self, version: AppVersion) -> Result<PathBuf, String> {
        // 調べた後に公開し直されていることがあるので、ハッシュ値は取得する直前に問い合わせる
        let release = self.latest_release()?;
        let latest = release.version()?;
        if latest != version {
            return Err(format!("最新のリリースが {latest} に変わっています"));
        }
        let expected = release.installer_hash()?;
        // 前に取得したものは、使い終わっているので消す
        let _ = fs::remove_dir_all(&self.folder);
        let folder = self.folder.join(version.to_string());
        fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let installer = folder.join(INSTALLER);
        // インストーラーだけが残ることの無いように、ハッシュ値を先に保存する
        fs::write(hash_path(&installer), expected).map_err(|e| e.to_string())?;
        self.save(&format!("{}/{version}/{INSTALLER}", self.site.download_url), &installer)?;
        Ok(installer)
    }

    fn is_genuine(&self, installer: &Path) -> bool {
        self.verify(installer)
            .inspect_err(|e| log::write(&format!("インストーラーのハッシュ値が一致しませんでした。{e}")))
            .is_ok()
    }

    fn delete(&self, installer: &Path) {
        for file in [installer.to_path_buf(), hash_path(installer)] {
            match fs::remove_file(&file) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    log::write(&format!("一致しなかったファイルを削除できませんでした。{e}"));
                }
                _ => {}
            }
        }
    }
}

fn hash(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            read => hasher.update(&buffer[..read]),
        }
    }
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

fn hash_path(installer: &Path) -> PathBuf {
    installer.with_extension("sha256")
}
