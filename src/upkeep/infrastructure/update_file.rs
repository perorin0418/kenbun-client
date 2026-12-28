use std::path::Path;

use crate::platform::json_store::JsonStore;
use crate::upkeep::domain::app_update::AppUpdate;
use crate::upkeep::domain::ports::UpdateStore;

/// 更新の状態の保存先。
pub struct UpdateFile(JsonStore);

impl UpdateFile {
    pub fn open(path: &Path) -> Result<Self, String> {
        JsonStore::open(path).map(Self)
    }
}

impl UpdateStore for UpdateFile {
    fn update(&self) -> Option<AppUpdate> {
        self.0.get("values", "update")
    }
    fn save_update(&self, update: &AppUpdate) -> Result<(), String> {
        self.0.put("values", "update", update)
    }
    fn clear_update(&self) -> Result<(), String> {
        self.0.delete("values", "update")
    }
}
