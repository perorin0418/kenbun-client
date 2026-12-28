use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, Utc};

/// 日付は日本時間で切り替わる。PC のタイムゾーンの設定には従わない。
pub fn in_japan(at: DateTime<Utc>) -> DateTime<FixedOffset> {
    const NINE_HOURS: i32 = 9 * 3_600;
    at.with_timezone(&FixedOffset::east_opt(NINE_HOURS).expect("9 時間は正しい時差"))
}

pub fn japan_date(at: DateTime<Utc>) -> NaiveDate {
    in_japan(at).date_naive()
}

/// 24 時間表記の時刻。その日の終わり（翌日の 0 時）は 24:00 と書く。
pub fn clock_on(date: NaiveDate, at: DateTime<Utc>) -> String {
    let local = in_japan(at);
    if local.date_naive() > date && local.time() == NaiveTime::MIN {
        "24:00".to_string()
    } else {
        local.format("%-H:%M").to_string()
    }
}

/// 例：1 月 6 日（火）
pub fn date_text(date: NaiveDate) -> String {
    const DAYS: [&str; 7] = ["月", "火", "水", "木", "金", "土", "日"];
    let day = DAYS[date.weekday().num_days_from_monday() as usize];
    format!("{} 月 {} 日（{day}）", date.month(), date.day())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_changes_at_midnight_in_japan() {
        let at = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
        let (before, midnight) = (at("2026-01-05T14:59:59.999Z"), at("2026-01-05T15:00:00Z"));
        let (fifth, sixth) = (japan_date(before), japan_date(midnight));
        assert_eq!((date_text(fifth), date_text(sixth)), ("1 月 5 日（月）".into(), "1 月 6 日（火）".into()));
        let clocks = [clock_on(fifth, before), clock_on(fifth, midnight), clock_on(sixth, midnight)];
        assert_eq!(clocks, ["23:59", "24:00", "0:00"]);
    }
}
