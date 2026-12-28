use chrono::{Datelike, Days, Months, NaiveDate};
use egui::{Button, Popup, PopupCloseBehavior, RichText, Stroke, Ui, vec2};

use crate::platform::look::{Icon, colors, icon_button, strong};
use crate::platform::japan_time::date_text;

/// 前の日・次の日へ移るボタンと、月の一覧から選べる日付。`what` は読み上げで区別するための名前
pub fn date_picker(ui: &mut Ui, what: &str, date: NaiveDate, today: NaiveDate) -> Option<NaiveDate> {
    let mut chosen = None;
    ui.push_id(what, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        // 右から並べる場所でも、左が前の日になるようにする
        let mut parts = [Part::Previous, Part::Date, Part::Next];
        if ui.layout().prefer_right_to_left() {
            parts.reverse();
        }
        for part in parts {
            let picked = match part {
                Part::Previous => icon_button(ui, Icon::Previous, &format!("{what}：前の日"))
                    .clicked()
                    .then(|| date.checked_sub_days(Days::new(1)))
                    .flatten(),
                Part::Date => date_button(ui, date, today),
                Part::Next => icon_button(ui, Icon::Next, &format!("{what}：次の日"))
                    .clicked()
                    .then(|| date.checked_add_days(Days::new(1)))
                    .flatten(),
            };
            chosen = picked.or(chosen);
        }
    });
    chosen
}

enum Part {
    Previous,
    Date,
    Next,
}

fn date_button(ui: &mut Ui, date: NaiveDate, today: NaiveDate) -> Option<NaiveDate> {
    let mut chosen = None;
    let label = strong(day_label(date, today), 14.0);
    let button = ui.add(Button::new(label).frame_when_inactive(false));
    let month_id = button.id.with("month");
    if button.clicked() {
        ui.data_mut(|d| d.insert_temp(month_id, date.with_day(1).unwrap_or(date)));
    }
    Popup::menu(&button).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let mut month = ui.data(|d| d.get_temp(month_id)).unwrap_or(date);
        if let Some(day) = calendar(ui, &mut month, date, today) {
            chosen = Some(day);
            ui.close();
        }
        ui.data_mut(|d| d.insert_temp(month_id, month));
    });
    chosen
}

fn day_label(date: NaiveDate, today: NaiveDate) -> String {
    let name = match (date - today).num_days() {
        0 => "今日 ",
        1 => "明日 ",
        -1 => "昨日 ",
        _ => "",
    };
    format!("{name}{}", date_text(date))
}

fn calendar(ui: &mut Ui, month: &mut NaiveDate, date: NaiveDate, today: NaiveDate) -> Option<NaiveDate> {
    let mut chosen = None;
    let p = colors(ui);
    ui.horizontal(|ui| {
        if icon_button(ui, Icon::Previous, "前の月").clicked() {
            *month = month.checked_sub_months(Months::new(1)).unwrap_or(*month);
        }
        ui.label(strong(format!("{} 年 {} 月", month.year(), month.month()), 14.0));
        if icon_button(ui, Icon::Next, "次の月").clicked() {
            *month = month.checked_add_months(Months::new(1)).unwrap_or(*month);
        }
        if ui.button("今日").clicked() {
            chosen = Some(today);
        }
    });
    let first = month.with_day(1).unwrap_or(*month);
    let start = first - Days::new(u64::from(first.weekday().num_days_from_sunday()));
    egui::Grid::new("days").spacing(vec2(2.0, 2.0)).show(ui, |ui| {
        for name in ["日", "月", "火", "水", "木", "金", "土"] {
            ui.vertical_centered(|ui| ui.label(RichText::new(name).size(12.0).color(p.weak)));
        }
        ui.end_row();
        for (i, day) in start.iter_days().take(42).enumerate() {
            let color = match () {
                () if day == date => p.on_accent,
                () if day.month() != month.month() => p.weak.gamma_multiply(0.6),
                () => p.text,
            };
            let fill = if day == date { p.accent } else { egui::Color32::TRANSPARENT };
            let edge = if day == today { Stroke::new(1.0, p.accent) } else { Stroke::NONE };
            let text = RichText::new(day.day().to_string()).color(color);
            if ui.add(Button::new(text).fill(fill).stroke(edge).min_size(vec2(36.0, 30.0))).clicked() {
                chosen = Some(day);
            }
            if i % 7 == 6 {
                ui.end_row();
            }
        }
    });
    chosen
}
