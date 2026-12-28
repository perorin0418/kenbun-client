use crate::retrospect::domain::carried_values::{SearchError, SearchHit};
use crate::retrospect::domain::ports::ResultDesk;
use crate::retrospect::domain::search_query::{InvalidQuery, SearchQuery};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchOutcome {
    Found(Vec<SearchHit>),
    Message(String),
}

/// 入力した文で検索する。答えるまで待つので、画面とは別のスレッドで呼ぶ。
pub fn search(desk: &dyn ResultDesk, input: &str) -> SearchOutcome {
    let query = match SearchQuery::parse(input) {
        Ok(query) => query,
        Err(InvalidQuery::Blank) => return SearchOutcome::Message("検索する文を入力してください".into()),
        Err(InvalidQuery::TooLong) => {
            return SearchOutcome::Message("検索する文は 500 字までです".into());
        }
    };
    match desk.search(&query) {
        Ok(result) if result.hits.is_empty() => SearchOutcome::Message("見つかりませんでした".into()),
        Ok(result) => SearchOutcome::Found(result.hits),
        Err(SearchError::Unreachable) => {
            SearchOutcome::Message("サーバーに接続できないため、検索できません".into())
        }
        Err(SearchError::NoValidKey) => {
            SearchOutcome::Message("検索するには、設定で鍵を登録してください".into())
        }
        Err(SearchError::Failed(reason)) => SearchOutcome::Message(format!("検索できませんでした。{reason}")),
    }
}
