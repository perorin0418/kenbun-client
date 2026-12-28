use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// 集めるフォルダーと拡張子。フォルダーの一覧は、この設定だけが決める（INV-0209-SETTINGS-OWN-LIST）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionSettings {
    folders: Vec<String>,
    /// 小文字で、先頭の点は含めない
    extensions: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidSetting {
    AlreadyAdded,
    NotAnExtension,
}

impl Default for CollectionSettings {
    fn default() -> Self {
        let extensions = ["txt", "md", "csv", "xlsx", "xlsm", "docx", "pptx"];
        Self { folders: Vec::new(), extensions: extensions.map(String::from).into() }
    }
}

impl CollectionSettings {
    pub fn folders(&self) -> &[String] {
        &self.folders
    }

    pub fn extensions(&self) -> impl Iterator<Item = &str> {
        self.extensions.iter().map(String::as_str)
    }

    pub fn add_folder(&mut self, folder: &str) -> Result<(), InvalidSetting> {
        let folder = without_trailing_separator(folder);
        if self.folders.iter().any(|f| same_path(f, folder)) {
            return Err(InvalidSetting::AlreadyAdded);
        }
        self.folders.push(folder.to_string());
        Ok(())
    }

    pub fn remove_folder(&mut self, folder: &str) {
        self.folders.retain(|f| !same_path(f, folder));
    }

    pub fn add_extension(&mut self, extension: &str) -> Result<(), InvalidSetting> {
        let extension = extension.trim().trim_start_matches('.').to_lowercase();
        let invalid = |c: char| c.is_whitespace() || r#"\/:*?"<>|."#.contains(c);
        if extension.is_empty() || extension.contains(invalid) {
            return Err(InvalidSetting::NotAnExtension);
        }
        if self.extensions.insert(extension) { Ok(()) } else { Err(InvalidSetting::AlreadyAdded) }
    }

    pub fn remove_extension(&mut self, extension: &str) {
        self.extensions.remove(extension);
    }

    /// 集める種類のファイルか。Office が編集中に作る作業用のファイルは除く（POL-0203-SKIP-TEMP）。
    pub fn is_target(&self, path: &str) -> bool {
        let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
        let extension = name.rsplit_once('.').map(|(_, e)| e.to_lowercase());
        !name.starts_with("~$") && extension.is_some_and(|e| self.extensions.contains(&e))
    }

    /// 設定したフォルダーのどれかの中にあるか。
    pub fn covers(&self, path: &str) -> bool {
        self.folders.iter().any(|f| is_inside(path, f))
    }
}

fn without_trailing_separator(folder: &str) -> &str {
    let trimmed = folder.trim_end_matches(['\\', '/']);
    // ドライブの直下（C:\）は、そのまま残す
    if trimmed.is_empty() || trimmed.ends_with(':') { folder } else { trimmed }
}

/// 同じファイルかを見分けるための値。Windows は、パスの大文字と小文字を区別しない
pub fn path_key(path: &str) -> String {
    path.to_lowercase()
}

pub fn same_path(a: &str, b: &str) -> bool {
    without_trailing_separator(a).to_lowercase() == without_trailing_separator(b).to_lowercase()
}

/// `path` が `folder` の中にあるか。大文字と小文字は区別しない。
pub fn is_inside(path: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches(['\\', '/']).to_lowercase();
    path.to_lowercase().strip_prefix(&folder).is_some_and(|rest| rest.starts_with(['\\', '/']))
}
