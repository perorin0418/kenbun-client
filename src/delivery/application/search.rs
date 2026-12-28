use crate::delivery::domain::carried_values::SearchQuery;
use super::result_service::link_after;
use super::server_call::CallFailure;
use super::shipping_service::LinkState;
use crate::delivery::domain::ports::KenbunServer;
use crate::delivery::domain::search_result::{SearchError, SearchResult};

/// サーバーで検索し、接続の状態と結果を返す。答えるまで待つ。
pub fn search(server: &dyn KenbunServer, query: &SearchQuery) -> (LinkState, Result<SearchResult, SearchError>) {
    let failure = match server.search(query) {
        Ok(result) => return (LinkState::Online, Ok(result)),
        Err(failure) => CallFailure::from(failure),
    };
    let link = link_after(&failure);
    let error = match failure {
        CallFailure::KeyRejected => SearchError::NoValidKey,
        CallFailure::Retry { reached: false, .. } => SearchError::Unreachable,
        CallFailure::Retry { .. } => {
            SearchError::Failed("サーバーが混み合っています。少し待ってやり直してください".into())
        }
        CallFailure::BadCertificate => SearchError::Failed("サーバーの証明書を検証できません".into()),
        CallFailure::Rejected { reason } => SearchError::Failed(reason),
    };
    (link, Err(error))
}
