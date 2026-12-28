use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderState {
    Reachable,
    Unreachable,
    Removed,
}

/// フォルダーを開けない理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessProblem {
    /// ドライブや共有につながらないか、開く権限が無い
    Disconnected,
    /// ドライブや共有にはつながるのに、フォルダーそのものが無い
    NotFound,
}

/// 設定したフォルダー 1 つの状態（INV-0203-REACHABLE）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedFolder {
    path: String,
    state: FolderState,
    problem: Option<AccessProblem>,
}

impl WatchedFolder {
    pub fn new(path: &str) -> Self {
        Self { path: path.to_string(), state: FolderState::Reachable, problem: None }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn state(&self) -> FolderState {
        self.state
    }

    pub fn problem(&self) -> Option<AccessProblem> {
        self.problem
    }

    /// 開けなくなった。フォルダーが見つからないと新しく分かったときに真を返す
    pub fn lose_access(&mut self, problem: AccessProblem) -> bool {
        if self.state == FolderState::Removed {
            return false;
        }
        self.state = FolderState::Unreachable;
        let before = self.problem.replace(problem);
        problem == AccessProblem::NotFound && before != Some(AccessProblem::NotFound)
    }

    pub fn regain_access(&mut self) {
        if self.state == FolderState::Unreachable {
            self.state = FolderState::Reachable;
            self.problem = None;
        }
    }

    /// 利用者が「削除・移動した」と答えた。見つからないフォルダーのときだけ受け付ける
    pub fn confirm_gone(&mut self) -> bool {
        let accepted =
            self.state == FolderState::Unreachable && self.problem == Some(AccessProblem::NotFound);
        if accepted {
            self.state = FolderState::Removed;
        }
        accepted
    }

    pub fn remove(&mut self) {
        self.state = FolderState::Removed;
    }
}
