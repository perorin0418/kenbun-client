//! 画面の配色・文字・共通の部品。

use std::path::Path;
use std::sync::Arc;

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin, Pos2, Rect,
    Response, RichText, Role, Sense, Stroke, StrokeKind, TextStyle, Theme, Ui, Vec2, WidgetInfo, pos2, vec2,
};

/// 太さの違う文字
const STRONG: &str = "strong";

pub struct Palette {
    pub background: Color32,
    pub surface: Color32,
    pub hover: Color32,
    pub border: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub accent_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
}

static LIGHT: Palette = Palette {
    background: Color32::from_rgb(0xF4, 0xF6, 0xF7),
    surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    hover: Color32::from_rgb(0xEC, 0xF0, 0xF2),
    border: Color32::from_rgb(0xD9, 0xDF, 0xE3),
    text: Color32::from_rgb(0x1B, 0x22, 0x28),
    weak: Color32::from_rgb(0x56, 0x62, 0x6C),
    accent: Color32::from_rgb(0x0B, 0x6E, 0x6A),
    on_accent: Color32::WHITE,
    accent_soft: Color32::from_rgb(0xDF, 0xF0, 0xEE),
    danger: Color32::from_rgb(0xB3, 0x2D, 0x23),
    danger_soft: Color32::from_rgb(0xFB, 0xE9, 0xE7),
    warn: Color32::from_rgb(0x7A, 0x4F, 0x00),
    warn_soft: Color32::from_rgb(0xFD, 0xF1, 0xD6),
};

static DARK: Palette = Palette {
    background: Color32::from_rgb(0x15, 0x19, 0x1C),
    surface: Color32::from_rgb(0x1E, 0x24, 0x28),
    hover: Color32::from_rgb(0x2A, 0x32, 0x37),
    border: Color32::from_rgb(0x36, 0x40, 0x46),
    text: Color32::from_rgb(0xE9, 0xED, 0xEF),
    weak: Color32::from_rgb(0xA6, 0xB1, 0xB8),
    accent: Color32::from_rgb(0x5C, 0xC8, 0xC1),
    on_accent: Color32::from_rgb(0x06, 0x22, 0x20),
    accent_soft: Color32::from_rgb(0x1B, 0x3B, 0x3B),
    danger: Color32::from_rgb(0xFF, 0x9A, 0x8F),
    danger_soft: Color32::from_rgb(0x43, 0x25, 0x22),
    warn: Color32::from_rgb(0xF1, 0xC4, 0x6B),
    warn_soft: Color32::from_rgb(0x3B, 0x30, 0x18),
};

pub fn colors(ui: &Ui) -> &'static Palette {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

/// 配色と文字を決める。ライトとダークは、OS の設定に合わせて切り替わる。
pub fn apply(ctx: &egui::Context, fonts: Option<FontDefinitions>) {
    if let Some(fonts) = fonts {
        ctx.set_fonts(fonts);
    }
    ctx.set_theme(egui::ThemePreference::System);
    for (theme, p) in [(Theme::Light, &LIGHT), (Theme::Dark, &DARK)] {
        ctx.style_mut_of(theme, |style| set_style(style, p));
    }
}

fn set_style(style: &mut egui::Style, p: &Palette) {
    for (name, size) in [
        (TextStyle::Small, 12.0),
        (TextStyle::Body, 14.0),
        (TextStyle::Button, 14.0),
        (TextStyle::Heading, 18.0),
    ] {
        style.text_styles.insert(name, FontId::proportional(size));
    }
    style.spacing.item_spacing = vec2(8.0, 6.0);
    style.spacing.button_padding = vec2(12.0, 6.0);
    style.spacing.interact_size.y = 32.0;
    style.spacing.icon_width = 20.0;
    style.spacing.icon_width_inner = 12.0;
    let v = &mut style.visuals;
    v.panel_fill = p.background;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = p.surface;
    v.faint_bg_color = p.hover;
    v.weak_text_color = Some(p.weak);
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.5, p.accent);
    v.hyperlink_color = p.accent;
    let states = &mut v.widgets;
    for (state, fill, edge) in [
        (&mut states.noninteractive, p.surface, p.border),
        (&mut states.inactive, p.surface, p.border),
        (&mut states.hovered, p.hover, p.weak),
        (&mut states.active, p.accent_soft, p.accent),
        (&mut states.open, p.hover, p.weak),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, edge);
        state.fg_stroke = Stroke::new(1.5, p.text);
        state.corner_radius = CornerRadius::same(8);
        state.expansion = 0.0;
    }
}

/// `regular` と `strong` は、フォントのファイルと、その中の番号。読めなければ None
pub fn fonts(regular: (&Path, u32), strong: (&Path, u32)) -> Option<FontDefinitions> {
    let load = |(path, index): (&Path, u32), weight: f32| {
        let mut data = FontData::from_owned(std::fs::read(path).ok()?);
        data.index = index;
        // 太さを変えられるフォントのときだけ効く
        data.tweak.coords = egui::epaint::text::VariationCoords::new([(b"wght", weight)]);
        Some(Arc::new(data))
    };
    let mut fonts = FontDefinitions::default();
    let regular = load(regular, 400.0)?;
    let bold = load(strong, 700.0).unwrap_or_else(|| regular.clone());
    fonts.font_data.insert("regular".into(), regular);
    fonts.font_data.insert(STRONG.into(), bold);
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "regular".into());
    fonts.families.entry(FontFamily::Monospace).or_default().push("regular".into());
    fonts.families.insert(FontFamily::Name(STRONG.into()), vec![STRONG.into(), "regular".into()]);
    Some(fonts)
}

pub fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, FontFamily::Name(STRONG.into())))
}

pub fn weak(ui: &mut Ui, text: impl Into<String>) -> Response {
    let color = colors(ui).weak;
    ui.label(RichText::new(text).size(13.0).color(color))
}

pub fn card<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    let p = colors(ui);
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.take_available_width();
            content(ui)
        })
        .inner
}

/// 残りの高さいっぱいの枠。中身が入りきらなければスクロールする
pub fn tall_card(ui: &mut Ui, id: &str, content: impl FnOnce(&mut Ui)) {
    card(ui, |ui| {
        let height = ui.available_height().max(80.0);
        egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).max_height(height).show(ui, content);
    });
}

/// 枠の無い、文字だけのボタン。`label` は読み上げに使う
pub fn text_button(ui: &mut Ui, text: &str, label: &str) -> Response {
    let color = colors(ui).weak;
    let button = egui::Button::new(RichText::new(text).size(13.0).color(color)).frame_when_inactive(false);
    let response = ui.scope(|ui| {
        ui.spacing_mut().button_padding.x = 8.0;
        ui.add(button)
    });
    response.inner.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    response.inner
}

/// 検索した言葉を目立たせた文
pub fn highlighted(ui: &mut Ui, text: &str, word: &str, font: FontId) -> Response {
    let p = colors(ui);
    let plain = egui::TextFormat::simple(font, p.text);
    let marked = egui::TextFormat { background: p.warn_soft, ..plain.clone() };
    let mut job = egui::text::LayoutJob::default();
    let mut rest = text;
    while let Some(at) = rest.find(word).filter(|_| !word.is_empty()) {
        job.append(&rest[..at], 0.0, plain.clone());
        job.append(word, 0.0, marked.clone());
        rest = &rest[at + word.len()..];
    }
    job.append(rest, 0.0, plain);
    ui.label(job)
}

pub fn strong_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(STRONG.into()))
}

pub fn primary_button(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    let p = colors(ui);
    if !enabled {
        // 既定の薄め方では、ダークで文字が読めない
        let button = egui::Button::new(RichText::new(text).color(p.weak)).fill(p.hover).sense(Sense::hover());
        let response = ui.add(button.min_size(vec2(76.0, 32.0)));
        response.widget_info(|| WidgetInfo::labeled(Role::Button, false, text));
        return response;
    }
    let label = strong(text, 14.0).color(p.on_accent);
    ui.add(egui::Button::new(label).fill(p.accent).stroke(Stroke::NONE).min_size(vec2(76.0, 32.0)))
}

pub fn danger_button(ui: &mut Ui, text: &str) -> Response {
    let p = colors(ui);
    ui.add(egui::Button::new(RichText::new(text).color(p.danger)).stroke(Stroke::new(1.0, p.danger)))
}

/// 短い目印。色を付けた背景に、小さな文字を置く
pub fn chip(ui: &mut Ui, text: &str, tone: Tone) {
    let (fg, bg) = tone.colors(ui);
    let room = vec2(7.0, 3.0);
    let width = (ui.available_width() - room.x * 2.0).max(40.0);
    let galley = ui.painter().layout(text.to_string(), FontId::proportional(12.0), fg, width);
    let (rect, response) = ui.allocate_exact_size(galley.size() + room * 2.0, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().rect_filled(rect, 6.0, bg);
    ui.painter().galley(rect.min + room, galley, fg);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Accent,
    Warn,
    Danger,
}

impl Tone {
    pub fn colors(self, ui: &Ui) -> (Color32, Color32) {
        let p = colors(ui);
        match self {
            Self::Plain => (p.weak, p.hover),
            Self::Accent => (p.accent, p.accent_soft),
            Self::Warn => (p.warn, p.warn_soft),
            Self::Danger => (p.danger, p.danger_soft),
        }
    }
}

/// 画面の上に出す知らせ。`action` を押したら真を返す
pub fn banner(ui: &mut Ui, tone: Tone, text: &str, action: Option<&str>) -> bool {
    banner_with(ui, tone, text, action, |_| {})
}

/// 帯の中の、文とボタンの下に、詳しい内容も示す。
pub fn banner_with(
    ui: &mut Ui,
    tone: Tone,
    text: &str,
    action: Option<&str>,
    show_details: impl FnOnce(&mut Ui),
) -> bool {
    let (fg, bg) = tone.colors(ui);
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 8))
        .show(ui, |ui| {
            // 高さを決めておかないと、画面の残りをすべて使ってしまう
            let row = vec2(ui.available_width(), 32.0);
            let layout = egui::Layout::right_to_left(egui::Align::Center);
            let pressed = ui.allocate_ui_with_layout(row, layout, |ui| {
                let pressed = action.is_some_and(|a| {
                    if tone == Tone::Accent {
                        return primary_button(ui, true, a).clicked();
                    }
                    ui.add(egui::Button::new(RichText::new(a).color(fg)).fill(bg).stroke(Stroke::new(1.0, fg)))
                        .clicked()
                });
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true), |ui| {
                    ui.take_available_width();
                    ui.label(RichText::new(text).color(fg));
                });
                pressed
            });
            ui.visuals_mut().override_text_color = Some(fg);
            show_details(ui);
            pressed.inner
        })
        .inner
}

/// 線で描く記号。フォントに無い記号が四角にならないようにする
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Previous,
    Next,
    Play,
    Pause,
    Search,
    Settings,
    Close,
    Edit,
    Remove,
    Restore,
    Back,
    Sound,
    Muted,
}

/// 記号のボタン。`label` は、マウスを置いたときと読み上げに使う
pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let p = colors(ui);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 8.0, p.hover);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect, 8.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
    }
    draw(ui, icon, rect.center(), if response.hovered() { p.text } else { p.weak });
    response.on_hover_text(label)
}

pub fn draw(ui: &Ui, icon: Icon, c: Pos2, color: Color32) {
    let painter = ui.painter();
    let stroke = Stroke::new(1.7, color);
    let at = |x: f32, y: f32| pos2(c.x + x, c.y + y);
    let line = |points: &[(f32, f32)]| {
        painter.line(points.iter().map(|(x, y)| at(*x, *y)).collect(), stroke);
    };
    match icon {
        Icon::Previous => line(&[(2.5, -5.0), (-2.5, 0.0), (2.5, 5.0)]),
        Icon::Next => line(&[(-2.5, -5.0), (2.5, 0.0), (-2.5, 5.0)]),
        Icon::Back => {
            line(&[(-1.0, -5.0), (-6.0, 0.0), (-1.0, 5.0)]);
            line(&[(-6.0, 0.0), (6.0, 0.0)]);
        }
        Icon::Play => {
            let points = vec![at(-4.0, -6.0), at(6.0, 0.0), at(-4.0, 6.0)];
            painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
        }
        Icon::Pause => {
            for x in [-3.5, 3.5] {
                painter.rect_filled(Rect::from_center_size(at(x, 0.0), vec2(3.5, 12.0)), 1.0, color);
            }
        }
        Icon::Search => {
            painter.circle_stroke(at(-1.5, -1.5), 4.8, stroke);
            line(&[(2.0, 2.0), (6.0, 6.0)]);
        }
        Icon::Settings => {
            for (y, x) in [(-4.5, 2.5), (0.0, -2.5), (4.5, 1.0)] {
                line(&[(-6.5, y), (6.5, y)]);
                painter.circle_filled(at(x, y), 2.4, color);
            }
        }
        Icon::Close => {
            line(&[(-4.5, -4.5), (4.5, 4.5)]);
            line(&[(4.5, -4.5), (-4.5, 4.5)]);
        }
        Icon::Edit => {
            line(&[(-5.5, 5.5), (-4.5, 2.0), (3.0, -5.5), (5.5, -3.0), (-2.0, 4.5), (-5.5, 5.5)]);
        }
        Icon::Remove => {
            painter.circle_stroke(c, 6.2, stroke);
            line(&[(-4.2, -4.2), (4.2, 4.2)]);
        }
        Icon::Restore => {
            line(&[(-3.0, -6.0), (-6.0, -3.0), (-3.0, 0.0)]);
            line(&[(-6.0, -3.0), (2.5, -3.0), (5.5, -0.5), (5.5, 2.5), (2.5, 5.0), (-2.0, 5.0)]);
        }
        Icon::Sound | Icon::Muted => {
            line(&[(-6.0, -2.0), (-3.5, -2.0), (0.0, -5.0), (0.0, 5.0), (-3.5, 2.0), (-6.0, 2.0), (-6.0, -2.0)]);
            if icon == Icon::Sound {
                line(&[(3.0, -2.5), (4.2, 0.0), (3.0, 2.5)]);
                line(&[(5.2, -4.5), (7.0, 0.0), (5.2, 4.5)]);
            } else {
                line(&[(3.0, -2.5), (7.0, 2.5)]);
                line(&[(7.0, -2.5), (3.0, 2.5)]);
            }
        }
    }
}

/// 中央に、見出しと説明を示す。表示するものが無いときに使う
pub fn empty(ui: &mut Ui, title: &str, text: &str) {
    ui.add_space(36.0);
    ui.vertical_centered(|ui| {
        let p = colors(ui);
        ui.label(strong(title, 15.0).color(p.text));
        ui.label(RichText::new(text).size(13.0).color(p.weak));
    });
    ui.add_space(36.0);
}

pub fn text_field(ui: &mut Ui, value: &mut String, hint: &str, width: f32) -> Response {
    let edit = egui::TextEdit::singleline(value)
        .hint_text(hint)
        .desired_width(width)
        .margin(Margin::symmetric(10, 7));
    let response = ui.add(edit);
    response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, hint));
    response
}

