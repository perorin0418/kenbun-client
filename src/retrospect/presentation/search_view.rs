use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use chrono::{DateTime, Utc};
use egui::{Align, Layout, Ui, vec2};

use crate::retrospect::domain::carried_values::SearchHit;
use super::day_pane::play_button;
use crate::platform::look::{Tone, card, chip, empty, highlighted, strong_font, weak};
use crate::retrospect::application::player_service::PlayStart;
use crate::retrospect::application::search_service::{SearchOutcome, search};
use crate::platform::japan_time::{clock_on, date_text, japan_date};
use crate::retrospect::domain::ports::ResultDesk;

/// 検索の結果から選ばれた操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchAction {
    Play(PlayStart),
    /// この資料を選んだ状態で、フォルダーを開く
    Reveal(String),
}

#[derive(Default)]
pub struct SearchView {
    searched: String,
    waiting: Option<Receiver<SearchOutcome>>,
    outcome: Option<SearchOutcome>,
}

impl SearchView {
    /// 答えを待つ間も画面が動くように、別のスレッドで検索する。
    pub fn start(&mut self, desk: Arc<dyn ResultDesk>, input: &str, ctx: &egui::Context) {
        let (sender, receiver) = channel();
        self.searched = input.trim().to_string();
        self.waiting = Some(receiver);
        let (input, ctx) = (input.to_string(), ctx.clone());
        std::thread::spawn(move || {
            let _ = sender.send(search(&*desk, &input));
            ctx.request_repaint();
        });
    }

    pub fn is_searching(&self) -> bool {
        self.waiting.is_some()
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        is_playable: &dyn Fn(DateTime<Utc>, DateTime<Utc>) -> Option<PlayStart>,
    ) -> Option<SearchAction> {
        if let Some(outcome) = self.waiting.as_ref().and_then(|w| w.try_recv().ok()) {
            self.outcome = Some(outcome);
            self.waiting = None;
        }
        let mut action = None;
        if self.is_searching() {
            card(ui, |ui| empty(ui, "検索しています", "作業と資料の中を探しています。"));
            return None;
        }
        match &self.outcome {
            None => card(ui, |ui| {
                empty(ui, "作業と資料を探せます", "上の欄に、覚えている言葉や、やっていたことを入力してください。");
            }),
            Some(SearchOutcome::Message(text)) => card(ui, |ui| empty(ui, text, "")),
            Some(SearchOutcome::Found(hits)) => {
                weak(ui, format!("「{}」に関係のあるもの {} 件", self.searched, hits.len()));
                egui::ScrollArea::vertical().id_salt("hits").auto_shrink([false, false]).show(ui, |ui| {
                    card(ui, |ui| {
                        for (i, hit) in hits.iter().enumerate() {
                            if i > 0 {
                                ui.separator();
                            }
                            ui.push_id(i, |ui| action = show_hit(ui, hit, &self.searched, is_playable).or(action.take()));
                        }
                    });
                });
            }
        }
        action
    }
}

fn show_hit(
    ui: &mut Ui,
    hit: &SearchHit,
    word: &str,
    is_playable: &dyn Fn(DateTime<Utc>, DateTime<Utc>) -> Option<PlayStart>,
) -> Option<SearchAction> {
    let mut action = None;
    ui.horizontal_top(|ui| {
        let width = ui.available_width() - 150.0;
        ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::LEFT), |ui| {
            ui.set_width(width);
            let (kind, tone, title, excerpt, place) = match hit {
                SearchHit::Activity { title, excerpt, started_at, ended_at } => {
                    let date = japan_date(*started_at);
                    let range = format!("{} 〜 {}", clock_on(date, *started_at), clock_on(date, *ended_at));
                    ("作業", Tone::Accent, title, excerpt, format!("{} {range}", date_text(date)))
                }
                SearchHit::Document { title, excerpt, source_path, .. } => {
                    ("資料", Tone::Plain, title, excerpt, source_path.clone())
                }
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = 20.0;
                chip(ui, kind, tone);
                highlighted(ui, title, word, strong_font(15.0));
                if matches!(hit, SearchHit::Document { at_source: false, .. }) {
                    chip(ui, "元の場所に無い", Tone::Warn);
                }
            });
            highlighted(ui, excerpt, word, egui::FontId::proportional(14.0));
            weak(ui, place);
        });
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| match hit {
            SearchHit::Activity { title, started_at, ended_at, .. } => {
                action = play_button(ui, title, is_playable(*started_at, *ended_at)).map(SearchAction::Play);
            }
            SearchHit::Document { source_path, at_source, .. } => {
                if ui.add_enabled(*at_source, egui::Button::new("フォルダーを開く")).clicked() {
                    action = Some(SearchAction::Reveal(source_path.clone()));
                }
            }
        });
    });
    action
}
