use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use egui::{Align, ColorImage, Layout, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, pos2, vec2};

use crate::platform::look::{Icon, Tone, chip, colors, icon_button, strong, weak};
use super::date_picker::date_picker;
use crate::retrospect::application::player_service::{NoRecording, PlayStart, PlayerService, PlayerView as State};
use crate::retrospect::domain::carried_values::{RecordedSegment, SegmentKind};
use crate::platform::japan_time::{clock_on, date_text, in_japan, japan_date};
use crate::retrospect::domain::playback::{Playback, PlaybackState};
use crate::retrospect::domain::ports::{DecodedPicture, PictureDecoder};

/// 録画と録音の再生の画面。
pub struct PlayerView {
    player: PlayerService,
    loader: PictureLoader,
    /// 最後に取り出した画像の、録画の ID と秒。取り出せなかったときは、画像が無い
    texture: Option<(String, i64, Option<TextureHandle>)>,
    /// 記録の無いところを選んだときの説明
    message: Option<String>,
}

impl PlayerView {
    pub fn new(
        player: PlayerService,
        start: PlayStart,
        decoder: Box<dyn PictureDecoder>,
        ctx: &egui::Context,
    ) -> Self {
        let message = start.missing_from.map(|from| missing_text(from, start.at));
        Self { player, loader: PictureLoader::start(decoder, ctx.clone()), texture: None, message }
    }

    /// `segments` は、下の帯に示す、残っている記録。
    pub fn show(&mut self, ui: &mut Ui, segments: &[RecordedSegment], today: NaiveDate) {
        self.player.tick();
        let state = self.player.view();
        let controls = 172.0;
        let size = vec2(ui.available_width(), (ui.available_height() - controls).max(120.0));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        self.show_picture(ui, rect, &state);
        self.show_controls(ui, &state, segments, today);
        self.show_bars(ui, &state, segments);
        if state.state == PlaybackState::Playing {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn show_picture(&mut self, ui: &mut Ui, rect: Rect, state: &State) {
        ui.painter().rect_filled(rect, 10.0, egui::Color32::from_rgb(0x0E, 0x11, 0x13));
        if let Some(picture) = &state.picture {
            let second = picture.offset_ms / 1_000;
            let id = &picture.segment.segment_id;
            if self.texture.as_ref().is_none_or(|(i, s, _)| i != id || *s != second) {
                self.loader.request(id, second, picture.segment.path.clone());
            }
            if let Some((id, second, image)) = self.loader.take() {
                let texture = image.map(|image| {
                    let image = ColorImage::from_rgba_unmultiplied([image.width, image.height], &image.rgba);
                    ui.ctx().load_texture("screen", image, TextureOptions::LINEAR)
                });
                self.texture = Some((id, second, texture));
            }
            match self.texture.as_ref().filter(|(i, _, _)| i == id) {
                Some((_, _, Some(texture))) => {
                    let size = texture.resolution_vec2();
                    let scale = (rect.width() / size.x).min(rect.height() / size.y);
                    let place = Rect::from_center_size(rect.center(), size * scale);
                    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    ui.painter().image(texture.id(), place, whole, egui::Color32::WHITE);
                }
                Some((_, _, None)) => show_instead(ui, rect, "この時刻の画像を取り出せません"),
                None => {}
            }
        } else {
            show_instead(ui, rect, "この時刻の画面の録画はありません");
        }
    }

    fn show_controls(&mut self, ui: &mut Ui, state: &State, segments: &[RecordedSegment], today: NaiveDate) {
        ui.horizontal(|ui| {
            let playing = state.state == PlaybackState::Playing;
            let (icon, label) = if playing { (Icon::Pause, "一時停止") } else { (Icon::Play, "再生") };
            if icon_button(ui, icon, label).clicked() {
                self.message = None;
                if playing { self.player.pause() } else { self.player.play() }
            }
            for (seconds, label) in [(-10, "10 秒戻る"), (10, "10 秒進む")] {
                if ui.button(label).clicked() {
                    self.seek(state.position + Duration::seconds(seconds));
                }
            }
            let time = in_japan(state.position).format("%-H:%M:%S");
            ui.label(strong(time.to_string(), 18.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for speed in Playback::SPEEDS.into_iter().rev() {
                    if ui.selectable_label(state.speed == speed, format!("{speed} 倍")).clicked() {
                        self.player.set_speed(speed);
                    }
                }
            });
        });
        ui.horizontal(|ui| {
            if let Some(day) = date_picker(ui, "録画の日付", japan_date(state.position), today) {
                self.open_day(day, segments);
            }
            if let Some(text) = &self.message {
                chip(ui, text, Tone::Warn);
            }
            if let Some(minutes) = state.skipped_minutes {
                chip(ui, &format!("記録の無い {minutes} 分を飛ばしました"), Tone::Warn);
            }
            if state.speed != 1 {
                chip(ui, "1 倍より速い再生では、音は出ません", Tone::Plain);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for (kind, name) in [(SegmentKind::MicrophoneAudio, "マイク"), (SegmentKind::SystemAudio, "PC の音")] {
                    if state.missing.contains(&kind) {
                        weak(ui, format!("{name}：録音なし"));
                        ui.add_space(8.0);
                        continue;
                    }
                    if state.failed.contains(&kind) {
                        chip(ui, &format!("{name}を鳴らせません。スピーカーを確認してください"), Tone::Warn);
                        ui.add_space(8.0);
                        continue;
                    }
                    let muted = self.player.is_muted(kind);
                    let icon = if muted { Icon::Muted } else { Icon::Sound };
                    let label = if muted { format!("{name}の消音を解除する") } else { format!("{name}を消音する") };
                    ui.label(RichText::new(name).size(13.0));
                    if icon_button(ui, icon, &label).clicked() {
                        self.player.set_muted(kind, !muted);
                    }
                }
                if state.monitors.len() > 1 {
                    for monitor in state.monitors.iter().rev() {
                        let label = format!("モニター {monitor}");
                        if ui.selectable_label(state.monitor == *monitor, label).clicked() {
                            self.player.select_monitor(*monitor);
                        }
                    }
                }
            });
        });
    }

    /// 上は今の 1 時間、下はその日の 24 時間。記録のあるところに色を付け、押したところへ移る
    fn show_bars(&mut self, ui: &mut Ui, state: &State, segments: &[RecordedSegment]) {
        let day = day_start(japan_date(state.position));
        let hour = day + Duration::hours((state.position - day).num_hours());
        let hour_name = (hour - day).num_hours();
        let minutes = |i: i32| match i {
            6 => format!("{}:00", hour_name + 1),
            _ => format!("{hour_name}:{:02}", i * 10),
        };
        let bars = [
            show_bar(ui, "再生する時刻（1 時間）", (hour, Duration::hours(1)), state.position, segments, None, 6, &minutes),
            show_bar(ui, "再生する時刻（1 日）", (day, Duration::days(1)), state.position, segments, Some((hour, Duration::hours(1))), 8, &|i| {
                format!("{}:00", i * 3)
            }),
        ];
        if let Some(at) = bars.into_iter().flatten().next() {
            self.seek(at);
        }
    }

    /// その日の、いちばん早い記録へ移る。
    fn open_day(&mut self, day: NaiveDate, segments: &[RecordedSegment]) {
        let start = day_start(day);
        let end = start + Duration::days(1);
        let first = segments.iter().filter(|s| s.ended_at > start && s.started_at < end).map(|s| s.started_at.max(start));
        match first.min() {
            Some(at) => self.seek(at),
            None => self.message = Some(format!("{}の記録は残っていません", date_text(day))),
        }
    }

    fn seek(&mut self, at: DateTime<Utc>) {
        self.message = self.player.seek(at).err().map(no_recording_text);
    }
}

pub fn no_recording_text(e: NoRecording) -> String {
    match e.nearest {
        Some(at) => {
            let date = japan_date(at);
            format!("この時刻の記録は残っていません。いちばん近い記録は {} {} です", date_text(date), clock_on(date, at))
        }
        None => "記録は 1 件も残っていません".into(),
    }
}

/// 画像の代わりに示す文
fn show_instead(ui: &mut Ui, rect: Rect, text: &str) {
    let label = RichText::new(text).size(14.0).color(egui::Color32::from_rgb(0xC8, 0xD0, 0xD5));
    ui.put(rect, egui::Label::new(label));
}

/// `range` は、始まりと長さ。`ticks` は目盛りの間の数
#[allow(clippy::too_many_arguments)]
fn show_bar(
    ui: &mut Ui,
    name: &str,
    range: (DateTime<Utc>, Duration),
    position: DateTime<Utc>,
    segments: &[RecordedSegment],
    marked: Option<(DateTime<Utc>, Duration)>,
    ticks: i32,
    tick_text: &dyn Fn(i32) -> String,
) -> Option<DateTime<Utc>> {
    let (start, length) = range;
    let p = colors(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, name));
    let length_ms = length.num_milliseconds() as f32;
    let x = |at: DateTime<Utc>| {
        rect.left() + rect.width() * ((at - start).num_milliseconds() as f32 / length_ms).clamp(0.0, 1.0)
    };
    ui.painter().rect_filled(rect, 4.0, p.border);
    for s in segments.iter().filter(|s| s.ended_at > start && s.started_at < start + length) {
        let left = x(s.started_at);
        // 短い記録も、再生位置の線に隠れずに見えるようにする
        let right = x(s.ended_at).max(left + 6.0);
        let span = Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
        ui.painter().rect_filled(span, 0.0, p.accent);
    }
    if let Some((from, length)) = marked {
        // 上の帯が示す範囲
        let range = Rect::from_min_max(pos2(x(from), rect.top() - 3.0), pos2(x(from + length), rect.bottom() + 3.0));
        ui.painter().rect_stroke(range, 3.0, Stroke::new(1.5, p.text), StrokeKind::Outside);
    }
    let line = Rect::from_center_size(pos2(x(position), rect.center().y), vec2(5.0, 24.0));
    ui.painter().rect_filled(line, 3.0, p.background);
    ui.painter().rect_filled(line.shrink(1.5), 2.0, p.text);
    let (scale, _) = ui.allocate_exact_size(vec2(rect.width(), 16.0), Sense::hover());
    for i in 0..=ticks {
        let align = match i {
            0 => egui::Align2::LEFT_CENTER,
            _ if i == ticks => egui::Align2::RIGHT_CENTER,
            _ => egui::Align2::CENTER_CENTER,
        };
        let place = pos2(scale.left() + scale.width() * i as f32 / ticks as f32, scale.center().y);
        ui.painter().text(place, align, tick_text(i), egui::FontId::proportional(12.0), p.weak);
    }
    let pointer = response.interact_pointer_pos().filter(|_| response.clicked())?;
    let ratio = f64::from((pointer.x - rect.left()) / rect.width());
    Some(start + Duration::milliseconds((length.num_milliseconds() as f64 * ratio) as i64))
}

fn day_start(date: NaiveDate) -> DateTime<Utc> {
    date.and_time(NaiveTime::MIN).and_utc() - Duration::hours(9)
}

/// 取り出せなかったときは、画像が無い
type Loaded = (String, i64, Option<DecodedPicture>);

/// 画像の展開は時間がかかるので、別のスレッドで行う。
struct PictureLoader {
    wanted: Sender<(String, i64, PathBuf)>,
    ready: Receiver<Loaded>,
    last: Option<(String, i64)>,
}

impl PictureLoader {
    fn start(mut decoder: Box<dyn PictureDecoder>, ctx: egui::Context) -> Self {
        let (wanted, requests) = channel::<(String, i64, PathBuf)>();
        let (sender, ready) = channel();
        std::thread::spawn(move || {
            while let Ok(mut request) = requests.recv() {
                // 追いつかないときは、いちばん新しいものだけを展開する
                while let Ok(newer) = requests.try_recv() {
                    request = newer;
                }
                let (id, second, path) = request;
                let image = decoder.decode(&path, second * 1_000);
                if sender.send((id, second, image)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
        Self { wanted, ready, last: None }
    }

    fn request(&mut self, id: &str, second: i64, path: PathBuf) {
        let key = (id.to_string(), second);
        if self.last.as_ref() != Some(&key) {
            let _ = self.wanted.send((key.0.clone(), second, path));
            self.last = Some(key);
        }
    }

    fn take(&self) -> Option<Loaded> {
        self.ready.try_iter().last()
    }
}
/// 作業の始まりから、残っている記録の始まりまで
fn missing_text(from: DateTime<Utc>, at: DateTime<Utc>) -> String {
    let day = japan_date(from);
    format!("{} から {} までの記録はありません", clock_on(day, from), clock_on(day, at))
}
