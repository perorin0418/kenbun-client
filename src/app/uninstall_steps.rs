use std::fs;
use std::sync::Arc;

use super::runtime::{App, locked};
use crate::delivery::application::shipping_service::LinkState;
use crate::upkeep::domain::installation::Remaining;
use crate::upkeep::domain::ports::{SourceStop, UninstallSteps};

/// アンインストールの手順の中で、それぞれのコンテキストを呼び出す。
pub struct AppUninstall(pub Arc<App>);

impl UninstallSteps for AppUninstall {
    fn stop_sources(&self) {
        SourceStop::stop(&*self.0.stops);
    }

    fn is_handed_over(&self) -> bool {
        SourceStop::is_handed_over(&*self.0.stops)
    }

    fn resume_sources(&self) {
        SourceStop::resume(&*self.0.stops);
    }

    fn advance(&self) {
        self.0.run_recording();
        self.0.run_collection();
        self.0.run_delivery();
    }

    fn is_communicating(&self) -> bool {
        self.0.is_communicating()
    }

    fn is_online(&self) -> bool {
        locked(&self.0.shipping).link() == LinkState::Online
    }

    fn waiting_to_send(&self) -> usize {
        let shipments = locked(&self.0.shipping).unsent();
        shipments + locked(&self.0.results).unsent()
    }

    fn remaining(&self) -> Remaining {
        let left = locked(&self.0.shipping).left_behind();
        let not_handed_over = locked(&self.0.recording).not_handed_over();
        let (task_changes, rejected_changes) = {
            let results = locked(&self.0.results);
            (results.unsent(), results.rejected_changes().count())
        };
        Remaining {
            videos: left.videos + not_handed_over.videos,
            audios: left.audios + not_handed_over.audios,
            task_changes,
            rejected_changes,
        }
    }

    fn delete_shipments(&self, keep_unsent: bool) -> Result<(), String> {
        locked(&self.0.shipping).clear_for_uninstall(keep_unsent)
    }

    fn delete_results(&self, keep_changes: bool) -> Result<(), String> {
        locked(&self.0.results).clear_for_uninstall(keep_changes)
    }

    fn delete_collection(&self) -> Result<(), String> {
        locked(&self.0.collection).clear_all()
    }

    fn delete_recording_settings(&self) -> Result<(), String> {
        self.0.segments.clear_settings()
    }

    fn delete_connection(&self, keep_device_id: bool) -> Result<(), String> {
        self.0.forget_connection(keep_device_id)
    }

    fn delete_work_folders(&self) -> Result<(), String> {
        for folder in [self.0.folder.copies(), self.0.folder.updates()] {
            if folder.exists() {
                fs::remove_dir_all(folder).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn delete_update(&self) -> Result<(), String> {
        locked(&self.0.update).forget()
    }

    fn wait(&self, ms: i64) {
        self.0.parts.clock.0.sleep(ms);
    }
}
