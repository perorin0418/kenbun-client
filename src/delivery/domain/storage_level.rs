/// 空き容量の段階。20 GB と 5 GB を境にする（1 GB は 1,073,741,824 バイト）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageLevel {
    Enough,
    Low,
    Stop,
}

impl StorageLevel {
    pub const GB: u64 = 1_073_741_824;

    pub fn from_free_bytes(free: u64) -> Self {
        if free < 5 * Self::GB {
            Self::Stop
        } else if free < 20 * Self::GB {
            Self::Low
        } else {
            Self::Enough
        }
    }
}
