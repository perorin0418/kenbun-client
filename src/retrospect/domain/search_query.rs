/// 検索の文。前後の空白を除いて 1〜500 字（POL-0401-TRIM-QUERY）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    text: String,
    limit: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidQuery {
    Blank,
    TooLong,
}

impl SearchQuery {
    pub const MAX_CHARS: usize = 500;
    const LIMIT: u32 = 50;

    pub fn parse(input: &str) -> Result<Self, InvalidQuery> {
        let text = input.trim();
        if text.is_empty() {
            Err(InvalidQuery::Blank)
        } else if text.chars().count() > Self::MAX_CHARS {
            Err(InvalidQuery::TooLong)
        } else {
            Ok(Self { text: text.to_string(), limit: Self::LIMIT })
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn limit(&self) -> u32 {
        self.limit
    }
}
