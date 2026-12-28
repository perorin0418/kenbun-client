use chrono::NaiveDate;
use egui::{Align, Key, Layout, RichText, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2};

use crate::retrospect::domain::carried_values::{Task, TaskOrigin, TaskState};
use super::date_picker::date_picker;
use crate::platform::look::{
    Tone, banner, banner_with, chip, colors, empty, primary_button, strong, tall_card, text_button, text_field, weak,
};
use crate::retrospect::application::today_service::TodayService;
use crate::platform::japan_time::date_text;
use crate::retrospect::domain::task_board::BoardItem;
use crate::retrospect::domain::task_change::TaskChange;

struct Editing {
    task_id: String,
    title: String,
    note: String,
    date: NaiveDate,
}

/// やるべき作業の一覧と、追加・修正・完了・不要。
#[derive(Default)]
pub struct TasksPane {
    new_title: String,
    new_note: String,
    editing: Option<Editing>,
    error: Option<String>,
}

enum Action {
    Complete(String),
    Dismiss(String),
    Reopen(String),
    Edit(Editing),
    SaveEdit,
    CancelEdit,
}

impl TasksPane {
    /// 修正の途中で、まだ保存していない
    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    pub fn show(&mut self, ui: &mut Ui, today: &mut TodayService, registered: bool) {
        ui.horizontal(|ui| {
            ui.label(strong("やるべき作業", 18.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(date) = date_picker(ui, "作業の日付", today.tasks_day(), today.today()) {
                    self.editing = None;
                    today.select_tasks_day(date);
                }
                let days = [("明日", today.today() + chrono::Days::new(1)), ("今日", today.today())];
                for (name, date) in days {
                    if ui.selectable_label(today.tasks_day() == date, name).clicked() {
                        self.editing = None;
                        today.select_tasks_day(date);
                    }
                }
            });
        });
        self.show_add(ui, today);
        let view = today.tasks_view();
        if let Some(text) = view.stale.as_ref().filter(|_| registered) {
            chip(ui, text, Tone::Warn);
        }
        for rejected in &view.rejected {
            let text = format!("「{}」の変更は反映されませんでした。{}", rejected.change.title, rejected.reason);
            let details = |ui: &mut Ui| show_rejected_content(ui, &rejected.change);
            if banner_with(ui, Tone::Danger, &text, Some("確認した"), details) {
                today.acknowledge_rejected(&rejected.change.task_id, rejected.change.change_number);
            }
        }
        if let Some(e) = self.editing.take_if(|e| !view.items.iter().any(|i| i.task.task_id == e.task_id)) {
            self.error = Some(format!("修正していた「{}」が一覧から無くなったため、修正をやめました", e.title));
        }
        let mut action = None;
        let undo = today.undo().map(|u| u.message.clone());
        tall_card(ui, "tasks", |ui| {
            if view.items.is_empty() {
                let text = if registered {
                    "上の欄から追加できます。解析で見つかった候補も、ここに出ます。"
                } else {
                    "上の欄から、今すぐ追加できます。\nサーバーを登録すると、解析で見つかった候補も並びます。"
                };
                empty(ui, "やるべき作業はありません", text);
            }
            let (open, closed): (Vec<_>, Vec<_>) =
                view.items.iter().partition(|i| i.task.state == TaskState::Open);
            // 並び順は変えずに、選んだ日の作業がどこから始まるかを示す
            let day = today.tasks_day();
            let has_older = open.iter().any(|i| i.carried_over);
            for (i, item) in open.iter().enumerate() {
                if day > today.today() && has_older {
                    if i == 0 {
                        weak(ui, "それより前の日の残り");
                    } else if open[i - 1].carried_over && !item.carried_over {
                        ui.add_space(14.0);
                        weak(ui, format!("{}の作業", date_text(day)));
                    } else {
                        ui.separator();
                    }
                } else if i > 0 {
                    ui.separator();
                }
                self.show_item(ui, item, today.today(), &mut action);
            }
            if !closed.is_empty() {
                ui.add_space(if open.is_empty() { 0.0 } else { 14.0 });
                weak(ui, format!("終わった作業 {} 件", closed.len()));
                for item in closed {
                    self.show_item(ui, item, today.today(), &mut action);
                }
            }
            ui.add_space(10.0);
            ui.scope(|ui| {
                let p = colors(ui);
                ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.5, p.weak);
                ui.checkbox(&mut today.show_dismissed, " 不要にした作業も表示する");
            });
            // 重ねて出す「元に戻す」に、最後の作業が隠れないようにする
            ui.add_space(if undo.is_some() { 64.0 } else { 0.0 });
        });
        if let Some(message) = undo {
            self.show_undo(ui, today, &message);
        }
        if let Some(action) = action {
            self.apply(action, today);
        }
    }

    /// 一覧を動かさないように、下に重ねて出す。
    fn show_undo(&mut self, ui: &mut Ui, today: &mut TodayService, message: &str) {
        let column = ui.max_rect();
        let width = column.width() - 32.0;
        let area = egui::Area::new(ui.scope_id().with("undo"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(pos2(column.center().x, column.bottom() - 16.0));
        area.show(ui.ctx(), |ui| {
            ui.set_width(width);
            let shadow = ui.visuals().popup_shadow;
            egui::Frame::new().shadow(shadow).corner_radius(8).show(ui, |ui| {
                if banner(ui, Tone::Accent, message, Some("元に戻す")) {
                    self.error = today.undo_last().err();
                }
            });
        });
    }

    fn show_add(&mut self, ui: &mut Ui, today: &mut TodayService) {
        ui.horizontal(|ui| {
            let button_width = 76.0;
            let field = text_field(ui, &mut self.new_title, "作業を追加", ui.available_width() - button_width - 8.0);
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let pressed = primary_button(ui, true, "追加").clicked();
            if pressed || enter {
                match today.add(&self.new_title, &self.new_note, None) {
                    Ok(()) => {
                        self.new_title.clear();
                        self.new_note.clear();
                        self.error = None;
                        field.request_focus();
                    }
                    Err(e) => self.error = Some(e),
                }
            }
        });
        // 書き始めるまでは、一覧を広く見せる
        if !self.new_title.is_empty() || !self.new_note.is_empty() {
            text_field(ui, &mut self.new_note, "補足（任意）", ui.available_width());
        }
        if let Some(error) = &self.error {
            let color = colors(ui).danger;
            ui.label(RichText::new(error).size(13.0).color(color));
        }
    }

    fn show_item(&mut self, ui: &mut Ui, item: &BoardItem, today: NaiveDate, action: &mut Option<Action>) {
        let task = &item.task;
        if let Some(editing) = self.editing.as_mut().filter(|e| e.task_id == task.task_id) {
            *action = show_editing(ui, editing, today).or(action.take());
            return;
        }
        ui.push_id(&task.task_id, |ui| {
            ui.horizontal_top(|ui| {
                if check(ui, task) {
                    let id = task.task_id.clone();
                    *action =
                        Some(if task.state == TaskState::Open { Action::Complete(id) } else { Action::Reopen(id) });
                }
                let buttons = if task.state == TaskState::Open { 100.0 } else { 90.0 };
                let width = ui.available_width() - buttons;
                ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.set_width(width);
                    show_text(ui, item, today);
                });
                ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let id = task.task_id.clone();
                    if task.state == TaskState::Dismissed {
                        if text_button(ui, "未完了に戻す", &format!("未完了に戻す：{}", task.title)).clicked() {
                            *action = Some(Action::Reopen(id));
                        }
                        return;
                    }
                    if text_button(ui, "不要", &format!("不要にする：{}", task.title)).on_hover_text("やらなくてよい作業にして、一覧から隠す").clicked() {
                        *action = Some(Action::Dismiss(id));
                    }
                    if task.state == TaskState::Open
                        && text_button(ui, "修正", &format!("修正する：{}", task.title)).clicked()
                    {
                        *action = Some(Action::Edit(Editing {
                            task_id: task.task_id.clone(),
                            title: task.title.clone(),
                            note: task.note.clone(),
                            date: task.planned_date,
                        }));
                    }
                });
            });
        });
    }

    fn apply(&mut self, action: Action, today: &mut TodayService) {
        let result = match action {
            Action::Complete(id) => today.complete(&id),
            Action::Dismiss(id) => today.dismiss(&id),
            Action::Reopen(id) => today.reopen(&id),
            Action::Edit(editing) => {
                self.editing = Some(editing);
                Ok(())
            }
            Action::CancelEdit => {
                self.editing = None;
                Ok(())
            }
            Action::SaveEdit => {
                let Some(e) = &self.editing else { return };
                let result = today.edit(&e.task_id, &e.title, &e.note, e.date);
                if result.is_ok() {
                    self.editing = None;
                }
                result
            }
        };
        self.error = result.err();
    }
}

/// 断られた変更で入力していた内容。もう一度入力できるように、題名のほかも示す
fn show_rejected_content(ui: &mut Ui, change: &TaskChange) {
    let state = match change.state {
        TaskState::Open => "未完了",
        TaskState::Done => "完了",
        TaskState::Dismissed => "不要",
    };
    ui.label(format!("行う日：{}　状態：{state}", date_text(change.planned_date)));
    if !change.note.is_empty() {
        let id = ("rejected", &change.task_id, change.change_number);
        egui::ScrollArea::vertical().id_salt(id).max_height(60.0).show(ui, |ui| {
            ui.label(format!("補足：{}", change.note));
        });
    }
}

fn show_text(ui: &mut Ui, item: &BoardItem, today: NaiveDate) {
    let (task, p) = (&item.task, colors(ui));
    ui.add_space(3.0);
    if task.state == TaskState::Open {
        ui.label(strong(&task.title, 15.0));
    } else {
        ui.label(RichText::new(&task.title).size(15.0).color(p.weak).strikethrough());
    }
    if !task.note.is_empty() {
        weak(ui, &task.note);
    }
    let dismissed = task.state == TaskState::Dismissed;
    let suggested = task.origin == TaskOrigin::Analysis;
    if item.carried_over || dismissed || suggested {
        ui.horizontal_wrapped(|ui| {
            if suggested {
                chip(ui, "解析の候補", Tone::Accent);
            }
            if item.carried_over {
                if task.planned_date == today {
                    chip(ui, "今日の作業", Tone::Plain);
                } else {
                    chip(ui, &format!("{}から残っています", date_text(task.planned_date)), Tone::Warn);
                }
            }
            if dismissed {
                chip(ui, "不要", Tone::Plain);
            }
        });
    }
}

/// 完了の印。押したら真を返す
fn check(ui: &mut Ui, task: &Task) -> bool {
    let done = task.state == TaskState::Done;
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    let label = if task.state == TaskState::Open { "完了にする" } else { "未完了に戻す（印）" };
    response.widget_info(|| {
        WidgetInfo::selected(Role::CheckBox, true, done, format!("{label}：{}", task.title))
    });
    let (p, painter) = (colors(ui), ui.painter());
    let square = egui::Rect::from_center_size(rect.center(), Vec2::splat(20.0));
    let edge = if response.hovered() || response.has_focus() || done { p.accent } else { p.weak };
    let fill = if done { p.accent } else { p.surface };
    painter.rect(square, 6.0, fill, Stroke::new(1.5, edge), StrokeKind::Inside);
    if done || response.hovered() {
        let c = rect.center();
        let points = vec![pos2(c.x - 4.5, c.y), pos2(c.x - 1.2, c.y + 3.5), pos2(c.x + 4.8, c.y - 3.5)];
        painter.line(points, Stroke::new(2.0, if done { p.on_accent } else { p.accent }));
    }
    response.on_hover_text(label.trim_end_matches("（印）")).clicked()
}

/// 入力欄の名前。上限に近づいたら、残りの字数も示す
fn field_name(ui: &mut Ui, name: &str, value: &str, limit: usize) {
    let count = value.chars().count();
    match limit.checked_sub(count) {
        Some(left) if left * 5 > limit => weak(ui, name),
        Some(left) => weak(ui, format!("{name}　あと {left} 字")),
        None => {
            let text = format!("{name}　{} 字多い", count - limit);
            let color = colors(ui).danger;
            ui.label(RichText::new(text).size(13.0).color(color))
        }
    };
}

fn show_editing(ui: &mut Ui, editing: &mut Editing, today: NaiveDate) -> Option<Action> {
    let mut action = None;
    ui.push_id("editing", |ui| {
        field_name(ui, "題名（必須）", &editing.title, 200);
        text_field(ui, &mut editing.title, "題名", f32::INFINITY);
        field_name(ui, "補足（任意）", &editing.note, 4_000);
        let note = egui::TextEdit::multiline(&mut editing.note)
            .hint_text("補足")
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(10, 7));
        ui.add(note).widget_info(|| WidgetInfo::labeled(Role::MultilineTextInput, true, "補足"));
        ui.horizontal(|ui| {
            weak(ui, "行う日");
            if let Some(date) = date_picker(ui, "行う日", editing.date, today) {
                editing.date = date;
            }
        });
        ui.horizontal(|ui| {
            if primary_button(ui, true, "保存").clicked() {
                action = Some(Action::SaveEdit);
            }
            if ui.button("やめる").clicked() {
                action = Some(Action::CancelEdit);
            }
        });
    });
    action
}
