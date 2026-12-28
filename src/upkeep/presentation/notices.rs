use crate::upkeep::domain::ports::UpkeepNotice;

pub fn text(notice: &UpkeepNotice) -> (String, String) {
    match notice {
        UpkeepNotice::NotGenuine { version } => (
            "更新を取りやめました".into(),
            format!("{version} のファイルが、配布元の作ったものと確認できなかったため、削除しました。"),
        ),
        UpkeepNotice::UpdatingSoon { version, minutes } => {
            (format!("{minutes} 分後に更新します"), format!("{version} に更新します。記録は、更新の間だけ停止します。"))
        }
        UpkeepNotice::UpdateFailed { version } => {
            ("更新できませんでした".into(), format!("{version} への更新に失敗しました。前のバージョンで動いています。"))
        }
        UpkeepNotice::Updated { version } => ("更新しました".into(), format!("{version} になりました。")),
    }
}
