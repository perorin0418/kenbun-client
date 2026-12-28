use crate::gathering::domain::ports::CollectionNotice;

pub fn text(notice: &CollectionNotice) -> (String, String) {
    match notice {
        CollectionNotice::FolderNotFound { path } => {
            ("フォルダーが見つかりません".into(), format!("{path}\n設定で、移動した先を選ぶか、削除したことを教えてください。"))
        }
        CollectionNotice::TooLarge { path } => {
            ("大きすぎる資料を送りませんでした".into(), format!("{path}\n送れるのは 5,000,000,000 バイトまでです。"))
        }
    }
}
