use chrono::{DateTime, Utc};
use egui::{Align, Layout, RichText, Sense, Stroke, Ui, vec2};

use super::date_picker::date_picker;
use crate::platform::look::{Icon, Tone, chip, colors, draw, empty, strong, tall_card, weak};
use crate::retrospect::application::player_service::PlayStart;
use crate::retrospect::application::today_service::{DayView, TodayService};
use crate::retrospect::domain::day_report::{DayReport, Progress};

const TIME_WIDTH: f32 = 104.0;

/// 今日やったこと。再生する日時が選ばれたら返す。
pub fn day_pane(
    ui: &mut Ui,
    today: &mut TodayService,
    registered: bool,
    is_playable: &dyn Fn(DateTime<Utc>, DateTime<Utc>) -> Option<PlayStart>,
) -> Option<PlayStart> {
    ui.horizontal(|ui| {
        ui.label(strong("やったこと", 18.0));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(date) = date_picker(ui, "やったことの日付", today.day(), today.today()) {
                today.select_day(date);
            }
            if ui.button("更新").on_hover_text("やったことと、やるべき作業を受け取り直す").clicked() {
                today.refresh();
            }
            if today.day() != today.today() && ui.button("今日に戻る").clicked() {
                today.select_day(today.today());
            }
        });
    });
    let view = today.day_view();
    // 右の列の入力欄と高さをそろえる
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_height(34.0);
        if !registered {
            weak(ui, "サーバーの登録を待っています");
        }
        if let DayView::Report { report, received } = &view {
            if !report.activities().is_empty() {
                weak(ui, report.progress_text());
            }
            if let Some(text) = received {
                chip(ui, text, Tone::Warn);
            }
        }
    });
    match view {
        DayView::Loading => tall_card(ui, "activities", |ui| empty(ui, "読み込んでいます", "サーバーから結果を受け取っています。")),
        DayView::Unavailable if !registered => tall_card(ui, "activities", |ui| {
            empty(ui, "サーバーを登録すると表示されます", "記録を解析した結果が、時刻の順に並びます。");
        }),
        DayView::Unavailable => tall_card(ui, "activities", |ui| {
            empty(ui, "まだ表示できません", "この日の結果を、まだ受け取れていません。受け取れたら、ここに表示します。");
        }),
        DayView::Report { report, .. } => return show_report(ui, &report, is_playable),
    }
    None
}

fn show_report(
    ui: &mut Ui,
    report: &DayReport,
    is_playable: &dyn Fn(DateTime<Utc>, DateTime<Utc>) -> Option<PlayStart>,
) -> Option<PlayStart> {
    if report.activities().is_empty() {
        let help = match report.progress() {
            Progress::NoRecordings => "記録の送信と解析が終わると、ここに出ます。",
            Progress::Complete => "この日の記録の解析は、すべて済んでいます。",
            _ => "解析が進むと、ここに出ます。",
        };
        tall_card(ui, "activities", |ui| empty(ui, &report.progress_text(), help));
        return None;
    }
    let mut play = None;
    tall_card(ui, "activities", |ui| {
            let count = report.activities().len();
            for (i, activity) in report.activities().iter().enumerate() {
                let p = colors(ui);
                let top = ui.cursor().top();
                let row = ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(vec2(TIME_WIDTH, 20.0), Layout::left_to_right(Align::TOP), |ui| {
                        ui.set_min_width(TIME_WIDTH);
                        ui.label(RichText::new(report.time_range(activity)).size(13.0).color(p.weak));
                    });
                    ui.add_space(18.0);
                    let play_width = 80.0;
                    let width = ui.available_width() - play_width;
                    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::LEFT), |ui| {
                        ui.set_width(width);
                        ui.label(strong(&activity.title, 15.0));
                        if !activity.description.is_empty() {
                            weak(ui, &activity.description);
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                        let start = is_playable(activity.started_at, activity.ended_at);
                        play = play.or(play_button(ui, &activity.title, start));
                    });
                });
                // 時刻の並びを、縦の線と点で示す
                let x = ui.min_rect().left() + TIME_WIDTH + 14.0;
                let bottom = row.response.rect.bottom() + if i + 1 < count { 22.0 } else { 0.0 };
                if i + 1 < count {
                    let stroke = Stroke::new(1.5, p.border);
                    ui.painter().line_segment([egui::pos2(x, top + 16.0), egui::pos2(x, bottom + 2.0)], stroke);
                    ui.add_space(14.0);
                }
                ui.painter().circle_filled(egui::pos2(x, top + 10.0), 4.0, p.accent);
            }
    });
    play
}

/// 録画が残っているときだけ押せる。
pub fn play_button(ui: &mut Ui, title: &str, start: Option<PlayStart>) -> Option<PlayStart> {
    let Some(start) = start else {
        let p = colors(ui);
        ui.label(RichText::new("録画なし").size(12.0).color(p.weak))
            .on_hover_text("録画が残っていません。記録は 7 日間で削除されます");
        return None;
    };
    let p = colors(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(72.0, 28.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("再生：{title}")));
    let on = response.hovered() || response.has_focus();
    ui.painter().rect_filled(rect, 8.0, if on { p.accent } else { p.accent_soft });
    let color = if on { p.on_accent } else { p.accent };
    draw(ui, Icon::Play, rect.left_center() + vec2(17.0, 0.0), color);
    ui.painter().text(
        rect.left_center() + vec2(30.0, 0.0),
        egui::Align2::LEFT_CENTER,
        "再生",
        egui::FontId::proportional(13.0),
        color,
    );
    response.clicked().then_some(start)
}
