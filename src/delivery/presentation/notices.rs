use crate::delivery::domain::carried_values::SegmentKind;
use crate::delivery::domain::ports::DeliveryNotice;
use crate::platform::japan_time::{clock_on, date_text, japan_date};

pub fn text(notice: &DeliveryNotice) -> (String, String) {
    let (title, body) = match notice {
        DeliveryNotice::RecordingRejected { kind, started_at, reason } => {
            let date = japan_date(*started_at);
            let what = kind_name(*kind);
            (
                "送信できない記録があります",
                format!("{} {} からの{what}\n{reason}\n設定で、もう一度送るか削除してください。",
                    date_text(date), clock_on(date, *started_at)),
            )
        }
        DeliveryNotice::DocumentRejected { source_path, reason } => {
            ("資料を送信できませんでした", format!("{source_path}\n{reason}"))
        }
        DeliveryNotice::MissingReportRejected { source_path, reason } => {
            ("資料が無くなったことを伝えられませんでした", format!("{source_path}\n{reason}"))
        }
        DeliveryNotice::TaskChangeRejected { title, reason } => {
            ("やるべき作業の変更を反映できませんでした", format!("{title}\n{reason}"))
        }
        DeliveryNotice::LowSpace => (
            "空き容量が少なくなっています",
            "20 GB を下回りました。送信済みの録画と録音を、古いものから削除します。5 GB を下回ると、記録を停止します。".into(),
        ),
        DeliveryNotice::KeyRejected => (
            "鍵が無効になりました",
            "送信を停止しました。設定で、新しい鍵を登録してください。".into(),
        ),
        DeliveryNotice::RegistrationNeeded => (
            "サーバーを登録してください",
            "設定でホスト名と鍵を登録すると、記録の送信と解析が始まります。".into(),
        ),
    };
    (title.into(), body)
}

pub fn kind_name(kind: SegmentKind) -> &'static str {
    match kind {
        SegmentKind::ScreenVideo => "録画",
        SegmentKind::SystemAudio => "PC の音",
        SegmentKind::MicrophoneAudio => "マイクの音",
    }
}
