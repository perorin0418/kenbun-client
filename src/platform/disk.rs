//! ドライブとファイルの、共通の操作。

use std::io;
use std::path::Path;

pub fn free_bytes(folder: &Path) -> io::Result<u64> {
    fs4::available_space(folder)
}

/// 途中で終了しても、古い内容か新しい内容のどちらかが残るように置き換える。
pub fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    let temporary = to.with_extension("new");
    std::fs::copy(from, &temporary)?;
    std::fs::rename(&temporary, to)
}
