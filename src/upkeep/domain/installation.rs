use std::path::{Path, PathBuf};

/// アプリの実行ファイルと、データの保存先。どちらも利用者のフォルダーの中（INV-0505-NO-ADMIN）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    program_dir: PathBuf,
    data_dir: PathBuf,
}

impl Installation {
    pub const PROGRAM: &str = "kenbun.exe";
    /// 自動起動とアンインストールの登録に使う名前
    pub const NAME: &str = "Kenbun";

    /// 画面を開かずに、タスクトレイだけで起動する指定
    pub const BACKGROUND: &str = "--background";
    /// 更新の直後の起動の指定。起動できなければ、画面に何も出さずに異常終了する
    pub const AFTER_UPDATE: &str = "--after-update";

    /// `local_app_data` は、利用者ごとのアプリのデータのフォルダー（%LOCALAPPDATA%）
    pub fn under(local_app_data: &Path) -> Self {
        Self {
            program_dir: local_app_data.join("Programs").join(Self::NAME),
            data_dir: local_app_data.join(Self::NAME),
        }
    }

    pub fn program_dir(&self) -> &Path {
        &self.program_dir
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn program(&self) -> PathBuf {
        self.program_dir.join(Self::PROGRAM)
    }

    /// 更新の成功を確認するまで残す、前のバージョン
    pub fn previous_program(&self) -> PathBuf {
        self.program_dir.join("kenbun-previous.exe")
    }

    /// サインインのときに起動するコマンド
    pub fn autostart_command(&self) -> String {
        format!("\"{}\" {}", self.program().display(), Self::BACKGROUND)
    }

    pub fn uninstall_command(&self) -> String {
        format!("\"{}\" --uninstall", self.program().display())
    }
}

/// 送れていないもの。1 件でも残っていれば、残すか削除するかを利用者に確認する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Remaining {
    pub videos: usize,
    pub audios: usize,
    pub task_changes: usize,
    /// サーバーが受け付けず、利用者がまだ確認していない変更。もう送らない
    pub rejected_changes: usize,
}

impl Remaining {
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    /// これから送るものが残っている
    pub fn has_unsent(self) -> bool {
        !Self { rejected_changes: 0, ..self }.is_empty()
    }

    pub fn text(self) -> String {
        [
            ("録画", self.videos),
            ("録音", self.audios),
            ("やるべき作業の変更", self.task_changes),
            ("反映されず、まだ確認していないやるべき作業の変更", self.rejected_changes),
        ]
        .iter()
        .filter(|(_, count)| *count > 0)
        .map(|(name, count)| format!("{name} {count} 件"))
        .collect::<Vec<_>>()
        .join("・")
    }
}
