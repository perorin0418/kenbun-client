//! コンテキストの間の受け渡し。相手のインターフェースに合わせて呼び出すだけにする。

use std::sync::Arc;

use crate::app::parts::Toaster;
use crate::app::runtime::{CollectionCommand, Shared, locked};
use crate::app::stop_requests::StopRequests;
use crate::delivery::application::shipping_service::ShippingService;
use crate::delivery::domain::ports::{DeliveryNotice, DeliveryNotifier};
use crate::delivery::infrastructure::shipment_disk::ShipmentDisk;
use crate::delivery::presentation::notices as delivery_notices;
use crate::gathering::domain::collected_file::CollectedFile;
use crate::gathering::domain::missing_file::MissingFile;
use crate::gathering::domain::ports::{CollectionNotice, CollectionNotifier, DocumentReceiver};
use crate::gathering::presentation::notices as gathering_notices;
use crate::platform::log;
use crate::recording::domain::ports::{RecordingNotice, RecordingNotifier, SegmentReceiver};
use crate::recording::domain::recorded_segment::RecordedSegment;
use crate::recording::presentation::notices as recording_notices;
use crate::retrospect::domain::ports::RecordingLibrary;
use crate::upkeep::domain::ports::{UpkeepNotice, UpkeepNotifier};
use crate::upkeep::presentation::notices as upkeep_notices;

/// 通知とログ。
#[derive(Clone)]
pub struct Notices(pub Arc<dyn Toaster>);

impl Notices {
    fn show(&self, (title, body): (String, String)) {
        log::write(&format!("通知：{title}"));
        self.0.show(&title, &body);
    }
}

macro_rules! notifier {
    ($port:ty, $notice:ty, $texts:ident) => {
        impl $port for Notices {
            fn notify(&self, notice: $notice) {
                self.show($texts::text(&notice));
            }
            fn log(&self, message: &str) {
                log::write(message);
            }
        }
    };
}
notifier!(RecordingNotifier, RecordingNotice, recording_notices);
notifier!(DeliveryNotifier, DeliveryNotice, delivery_notices);
notifier!(CollectionNotifier, CollectionNotice, gathering_notices);
notifier!(UpkeepNotifier, UpkeepNotice, upkeep_notices);

/// 記録と資料の収集から、送信と保管への受け渡し。
#[derive(Clone)]
pub struct Handover {
    pub shipping: Shared<ShippingService>,
    pub files: Arc<ShipmentDisk>,
    pub stops: Arc<StopRequests>,
    /// まだ反映していない、集める設定の変更
    pub commands: Shared<Vec<CollectionCommand>>,
}

impl SegmentReceiver for Handover {
    fn receive(&self, segment: &RecordedSegment) -> Result<(), String> {
        if locked(&self.shipping).has_recording(&segment.segment_id) {
            return Ok(());
        }
        self.files.measure_ahead(&segment.path)?;
        locked(&self.shipping).accept_recording(segment)
    }
}

impl DocumentReceiver for Handover {
    fn wants_pause(&self) -> bool {
        self.stops.wants_collection_stopped() || !locked(&self.commands).is_empty()
    }
    fn can_accept(&self, size_bytes: u64) -> bool {
        locked(&self.shipping).can_accept_document(size_bytes)
    }
    fn receive_file(&self, file: &CollectedFile) -> Result<(), String> {
        self.files.measure_ahead(&file.copy)?;
        locked(&self.shipping).accept_document(file)
    }
    fn receive_missing(&self, file: &MissingFile) -> Result<(), String> {
        locked(&self.shipping).accept_missing(file)
    }
}

/// 再生に使う、残っている録画と録音。
pub struct Library(pub Shared<ShippingService>);

impl RecordingLibrary for Library {
    fn segments(&self) -> Vec<RecordedSegment> {
        locked(&self.0).playable()
    }
    fn borrow(&self, segment_id: &str) -> bool {
        locked(&self.0).lend(segment_id).is_some()
    }
    fn give_back(&self, segment_id: &str) {
        locked(&self.0).give_back(segment_id);
    }
}
