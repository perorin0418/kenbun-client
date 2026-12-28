use crate::delivery::domain::carried_values::MissingFile;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};


#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingReportState {
    Waiting,
    Reported,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlreadySettled(pub MissingReportState);

/// 資料が元の場所に無いという、サーバーへの通知（INV-0308-REPORT-ALL）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingReport {
    source_path: String,
    observed_at: DateTime<Utc>,
    state: MissingReportState,
}

impl MissingReport {
    pub fn accept(file: &MissingFile) -> Self {
        Self {
            source_path: file.source_path.clone(),
            observed_at: file.observed_at,
            state: MissingReportState::Waiting,
        }
    }

    pub fn source_path(&self) -> &str {
        &self.source_path
    }

    pub fn observed_at(&self) -> DateTime<Utc> {
        self.observed_at
    }

    pub fn state(&self) -> MissingReportState {
        self.state
    }

    pub fn is_same(&self, file: &MissingFile) -> bool {
        self.source_path == file.source_path && self.observed_at == file.observed_at
    }

    pub fn report(&mut self) -> Result<(), AlreadySettled> {
        self.settle(MissingReportState::Reported)
    }

    pub fn reject(&mut self) -> Result<(), AlreadySettled> {
        self.settle(MissingReportState::Rejected)
    }

    fn settle(&mut self, to: MissingReportState) -> Result<(), AlreadySettled> {
        if self.state != MissingReportState::Waiting {
            return Err(AlreadySettled(self.state));
        }
        self.state = to;
        Ok(())
    }
}
