use chrono::{DateTime, Utc};

use crate::platform::japan_time::{clock_on, date_text, japan_date};
use crate::recording::domain::ports::RecordingNotice;

/// 通知に並べる時間帯の数の上限
const SHOWN_RANGES: usize = 3;

/// デスクトップ通知の題名と本文。
pub fn text(notice: &RecordingNotice) -> (String, String) {
    let (title, body) = match notice {
        RecordingNotice::MicrophoneMissing => {
            ("マイクの音を記録できません", "マイクが無いか、使用が許可されていません。画面と PC の音は記録します。".into())
        }
        RecordingNotice::CaptureFailing { name } => {
            ("記録できていないものがあります", format!("{name}を記録できません。自動でやり直しています。"))
        }
        RecordingNotice::StoppedByStorage => (
            "記録を停止しました",
            "空き容量が 5 GB を下回りました。空きが増えたら、自動で再開します。".into(),
        ),
        RecordingNotice::ResumedByStorage => {
            ("記録を再開しました", "空き容量が 5 GB 以上に戻りました。".into())
        }
        RecordingNotice::RecordingLost { ranges } => {
            let shown: Vec<String> = ranges.iter().take(SHOWN_RANGES).map(|(from, to)| range_text(*from, *to)).collect();
            let rest = match ranges.len().saturating_sub(SHOWN_RANGES) {
                0 => String::new(),
                rest => format!("、ほか {rest} つの時間帯"),
            };
            (
                "失われた記録があります",
                format!("{}{rest}の記録のファイルが、送信する前に無くなりました。", shown.join("、")),
            )
        }
    };
    (title.into(), body)
}

fn range_text(from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let date = japan_date(from);
    // 翌日の 0 時ちょうどは、その日の 24:00 と書く
    let end = match clock_on(date, to) {
        end if japan_date(to) == date || end == "24:00" => end,
        _ => format!("{} {}", date_text(japan_date(to)), clock_on(japan_date(to), to)),
    };
    format!("{} {}〜{end}", date_text(date), clock_on(date, from))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_ranges_are_listed_with_their_dates() {
        let at = |text: &str| format!("2026-01-{text}:00+09:00").parse::<DateTime<Utc>>().unwrap();
        let mut ranges = vec![
            (at("05T17:50"), at("05T18:00")),
            (at("05T23:50"), at("06T00:00")),
            (at("06T23:50"), at("07T00:10")),
        ];
        let (_, body) = text(&RecordingNotice::RecordingLost { ranges: ranges.clone() });
        let all = "1 月 5 日（月） 17:50〜18:00、1 月 5 日（月） 23:50〜24:00、1 月 6 日（火） 23:50〜1 月 7 日（水） 0:10";
        assert_eq!(body, format!("{all}の記録のファイルが、送信する前に無くなりました。"));
        ranges.push((at("08T09:00"), at("08T09:10")));
        let (_, body) = text(&RecordingNotice::RecordingLost { ranges });
        assert!(body.starts_with(&format!("{all}、ほか 1 つの時間帯の記録")));
    }
}
