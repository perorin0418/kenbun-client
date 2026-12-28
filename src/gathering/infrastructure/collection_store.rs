use std::path::Path;
use std::sync::Arc;

use crate::gathering::domain::collection_settings::CollectionSettings;
use crate::gathering::domain::ports::CollectionStore;
use crate::gathering::domain::source_file::SourceFile;
use crate::gathering::domain::watched_folder::WatchedFolder;
use crate::platform::json_store::JsonStore;

const VALUES: &str = "values";
const SOURCES: &str = "sources";

/// 集める設定と、パスごとの集めた履歴の保存先。
#[derive(Clone)]
pub struct CollectionFile(Arc<JsonStore>);

impl CollectionFile {
    pub fn open(path: &Path) -> Result<Self, String> {
        JsonStore::open(path).map(|store| Self(Arc::new(store)))
    }
}

impl CollectionStore for CollectionFile {
    fn settings(&self) -> CollectionSettings {
        self.0.get(VALUES, "settings").unwrap_or_default()
    }
    fn save_settings(&self, settings: &CollectionSettings) -> Result<(), String> {
        self.0.put(VALUES, "settings", settings)
    }
    fn folders(&self) -> Vec<WatchedFolder> {
        self.0.get(VALUES, "folders").unwrap_or_default()
    }
    fn save_folders(&self, folders: &[WatchedFolder]) -> Result<(), String> {
        self.0.put(VALUES, "folders", &folders)
    }
    fn sources(&self) -> Vec<SourceFile> {
        self.0.all(SOURCES)
    }
    fn save_source(&self, source: &SourceFile) -> Result<(), String> {
        self.0.put(SOURCES, source.path(), source)
    }
    fn clear_sources(&self) -> Result<(), String> {
        self.0.clear(SOURCES)
    }
}
