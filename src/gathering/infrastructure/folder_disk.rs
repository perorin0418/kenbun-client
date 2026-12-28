use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};

use uuid::Uuid;
use walkdir::WalkDir;

use crate::gathering::domain::ports::{CopyFailure, FileSystem, FoundFile, Listing};
use crate::gathering::domain::source_file::Fingerprint;
use crate::gathering::domain::watched_folder::AccessProblem;
use crate::platform::log;

/// 設定したフォルダーの走査と、資料のコピー。
pub struct FolderDisk {
    copies: PathBuf,
}

impl FolderDisk {
    /// `copies` は、コピーを置くフォルダー
    pub fn new(copies: &Path) -> io::Result<Self> {
        fs::create_dir_all(copies)?;
        Ok(Self { copies: copies.to_path_buf() })
    }
}

impl FileSystem for FolderDisk {
    fn list(&self, folder: &str) -> Result<Listing, AccessProblem> {
        fs::read_dir(folder).map_err(|e| problem(Path::new(folder), &e))?;
        let mut listing = Listing::default();
        for entry in WalkDir::new(folder) {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    listing.unreadable.extend(e.path().and_then(Path::to_str).map(String::from));
                    continue;
                }
            };
            // リンクの先は集めない。同じパスで開けるので、中のものを無くなったとも判断しない
            if entry.path_is_symlink() && entry.depth() > 0 {
                listing.unreadable.extend(entry.path().to_str().map(String::from));
                continue;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let Some(path) = entry.path().to_str() else {
                log::write("名前を文字として読めないファイルは、集めませんでした");
                continue;
            };
            match fs::symlink_metadata(path).and_then(|m| Ok((fingerprint(&m)?, m))) {
                Ok((fingerprint, metadata)) => listing.files.push(FoundFile {
                    path: path.to_string(),
                    fingerprint,
                    cloud_only: is_cloud_only(&metadata),
                }),
                // 調べている間に消えたか、開けない。無くなったとは判断しない
                Err(_) => listing.unreadable.push(path.to_string()),
            }
        }
        Ok(listing)
    }

    fn copy(&self, path: &str) -> Result<(PathBuf, Fingerprint), CopyFailure> {
        self.copy_with(path, io::copy)
    }

    fn copy_exists(&self, copy: &Path) -> bool {
        copy.exists()
    }

    fn copies(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(&self.copies) else { return Vec::new() };
        entries.flatten().map(|entry| entry.path()).collect()
    }

    fn delete_copy(&self, copy: &Path) {
        if let Err(e) = fs::remove_file(copy) {
            log::write(&format!("資料のコピーを削除できませんでした。{e}"));
        }
    }
}

impl FolderDisk {
    fn copy_with(
        &self,
        path: &str,
        write: impl FnOnce(&mut File, &mut File) -> io::Result<u64>,
    ) -> Result<(PathBuf, Fingerprint), CopyFailure> {
        let failed = |e: io::Error| CopyFailure::CannotOpen(e.to_string());
        let mut source = File::open(path).map_err(failed)?;
        let before = source.metadata().and_then(|m| fingerprint(&m)).map_err(failed)?;
        let copy = self.copies.join(Uuid::new_v4().to_string());
        let result = File::create(&copy).and_then(|mut target| {
            let written = write(&mut source, &mut target)?;
            target.sync_all()?;
            Ok(written)
        });
        // 開いたものではなく、パスで調べ直す。置き換えて保存するアプリもあるため
        let after = fs::metadata(path).and_then(|m| fingerprint(&m));
        match (result, after) {
            (Ok(written), Ok(after)) if after == before && written == before.size_bytes => Ok((copy, before)),
            (Ok(_), Ok(_)) => {
                self.delete_copy(&copy);
                Err(CopyFailure::Changed)
            }
            (Err(e), _) | (_, Err(e)) => {
                self.delete_copy(&copy);
                Err(failed(e))
            }
        }
    }
}

/// フォルダーを開けない理由。開けるなら None。接続できないネットワークのフォルダーでは、答えるまでに時間がかかる
pub fn access_problem(folder: &str) -> Option<AccessProblem> {
    fs::read_dir(folder).err().map(|e| problem(Path::new(folder), &e))
}

fn fingerprint(metadata: &Metadata) -> io::Result<Fingerprint> {
    Ok(Fingerprint { size_bytes: metadata.len(), modified_at: metadata.modified()?.into() })
}

/// ドライブや共有には接続できるのに、フォルダーそのものが無いときだけ「見つからない」とする。
fn problem(folder: &Path, error: &io::Error) -> AccessProblem {
    let root: PathBuf =
        folder.components().take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir)).collect();
    if error.kind() == io::ErrorKind::NotFound && fs::read_dir(root).is_ok() {
        AccessProblem::NotFound
    } else {
        AccessProblem::Disconnected
    }
}

/// OneDrive などで、PC に内容が無いファイルか。
#[cfg(windows)]
fn is_cloud_only(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    metadata.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(not(windows))]
fn is_cloud_only(_metadata: &Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn disk() -> (tempfile::TempDir, FolderDisk, String) {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        fs::create_dir_all(work.join("sub")).unwrap();
        fs::write(work.join("a.txt"), "a").unwrap();
        fs::write(work.join("sub").join("b.txt"), "bb").unwrap();
        let disk = FolderDisk::new(&root.path().join("copies")).unwrap();
        (root, disk, work.to_str().unwrap().to_string())
    }

    fn sizes(listing: &Listing) -> Vec<u64> {
        let mut sizes: Vec<u64> = listing.files.iter().map(|f| f.fingerprint.size_bytes).collect();
        sizes.sort();
        sizes
    }

    #[test]
    fn lists_and_copies_files_in_subfolders() {
        let (_root, disk, work) = disk();
        let listing = disk.list(&work).unwrap();
        assert_eq!((sizes(&listing), listing.unreadable.len()), (vec![1, 2], 0));
        for file in &listing.files {
            let (copy, fingerprint) = disk.copy(&file.path).unwrap();
            assert_eq!(fingerprint, file.fingerprint);
            assert_eq!(fs::read(&copy).unwrap(), fs::read(&file.path).unwrap());
        }
        assert_eq!(disk.copies().len(), 2);
    }

    /// コピーの途中で、追記されたときと、別のファイルに置き換えられたとき（AC-0003-06-BUSY）
    #[test]
    fn change_while_copying_is_noticed() {
        let (_root, disk, work) = disk();
        let path = format!("{work}/a.txt");
        let appended = disk.copy_with(&path, |source, target| {
            let written = io::copy(source, target)?;
            File::options().append(true).open(&path)?.write_all(b"more")?;
            Ok(written)
        });
        let replaced = disk.copy_with(&path, |source, target| {
            let written = io::copy(source, target)?;
            fs::remove_file(&path)?;
            fs::write(&path, "another")?;
            Ok(written)
        });
        println!("実際: 追記={appended:?}、置き換え={replaced:?}、残ったコピー={}", disk.copies().len());
        assert_eq!((appended, replaced), (Err(CopyFailure::Changed), Err(CopyFailure::Changed)));
        assert!(disk.copies().is_empty());
    }

    #[test]
    fn missing_folder_is_told_apart_from_an_unreadable_one() {
        let (_root, disk, work) = disk();
        assert_eq!(disk.list(&format!("{work}/none")), Err(AccessProblem::NotFound));
        assert_eq!(access_problem(&work), None);
        assert_eq!(access_problem(&format!("{work}/none")), Some(AccessProblem::NotFound));
    }

    #[cfg(unix)]
    #[test]
    fn ac_0003_41_links_are_neither_collected_nor_missing() {
        let (root, disk, work) = disk();
        let moved = root.path().join("moved");
        fs::rename(format!("{work}/sub"), &moved).unwrap();
        std::os::unix::fs::symlink(&moved, format!("{work}/sub")).unwrap();
        let listing = disk.list(&work).unwrap();
        println!("実際: 集める資料={}、調べられない={:?}", listing.files.len(), listing.unreadable);
        assert_eq!((sizes(&listing), listing.unreadable), (vec![1], vec![format!("{work}/sub")]));
        // 設定したフォルダー自体がリンクなら、その先を集める
        let linked = root.path().join("linked");
        std::os::unix::fs::symlink(&moved, &linked).unwrap();
        assert!(!disk.list(linked.to_str().unwrap()).unwrap().files.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subfolder_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let (_root, disk, work) = disk();
        let sub = format!("{work}/sub");
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
        let blocked = fs::read_dir(&sub).is_err();
        let listing = disk.list(&work);
        let denied = disk.list(&sub);
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
        // 管理者で実行すると、権限に関係なく開ける
        if blocked {
            let listing = listing.unwrap();
            assert_eq!((sizes(&listing), listing.unreadable), (vec![1], vec![sub]));
            assert_eq!(denied, Err(AccessProblem::Disconnected));
        }
    }
}
