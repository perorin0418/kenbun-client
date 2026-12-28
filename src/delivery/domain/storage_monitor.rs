use super::storage_level::StorageLevel;

/// 空き容量の段階が変わった。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageLevelChanged {
    pub from: StorageLevel,
    pub to: StorageLevel,
}

impl StorageLevelChanged {
    /// 下がったときだけ、利用者に通知する（POL-0307-LOW-NOTICE）
    pub fn dropped(self) -> bool {
        rank(self.to) < rank(self.from)
    }
}

/// 録画と録音の保存先の空き容量を見張る（INV-0315-LEVEL）。
#[derive(Debug)]
pub struct StorageMonitor {
    level: StorageLevel,
}

impl Default for StorageMonitor {
    fn default() -> Self {
        Self { level: StorageLevel::Enough }
    }
}

impl StorageMonitor {
    pub fn level(&self) -> StorageLevel {
        self.level
    }

    pub fn measured(&mut self, free_bytes: u64) -> Option<StorageLevelChanged> {
        let to = StorageLevel::from_free_bytes(free_bytes);
        let from = std::mem::replace(&mut self.level, to);
        (from != to).then_some(StorageLevelChanged { from, to })
    }
}

fn rank(level: StorageLevel) -> u8 {
    match level {
        StorageLevel::Stop => 0,
        StorageLevel::Low => 1,
        StorageLevel::Enough => 2,
    }
}
