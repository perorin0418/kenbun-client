//! 画面のテストの道具。GPU の無いところでも画像にできるように、三角形を自分で塗る。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use egui::epaint::{ImageData, Primitive};
use egui::{Color32, ColorImage, TextureId, TexturesDelta, Theme, Vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::{Harness, TestRenderer};
use image::{Rgba, RgbaImage};
use kenbun::app::parts::Desktop;
use kenbun::app::runtime::App;
use kenbun::app::window::MainWindow;
use kenbun::platform::look;
use kenbun::retrospect::domain::carried_values::{RecordedSegment, SegmentKind};
use kenbun::retrospect::domain::ports::{AudioPlayer, DecodedPicture, PictureDecoder, SoundState};

type Textures = Rc<RefCell<HashMap<TextureId, ColorImage>>>;

pub struct Screen {
    pub harness: Harness<'static, MainWindow>,
    pub desktop: Arc<TestDesktop>,
    /// 終了に同意した
    pub agreed_to_quit: Rc<Cell<bool>>,
    textures: Textures,
    size: Vec2,
}

impl Screen {
    pub fn open(app: &Arc<App>, theme: Theme, size: Vec2) -> Self {
        let desktop = Arc::new(TestDesktop::default());
        let textures = Textures::default();
        let window = MainWindow::new(app.clone(), desktop.clone());
        let fonts = test_fonts();
        let mut builder = Harness::builder()
            .with_size(size)
            .with_theme(theme)
            .renderer(Collect(textures.clone()))
            .with_context_setup(move |ctx| look::apply(ctx, test_fonts()));
        if fonts.is_none() {
            builder = builder.allow_missing_glyphs();
        }
        let agreed_to_quit = Rc::new(Cell::new(false));
        let agreed = agreed_to_quit.clone();
        let mut harness = builder.build_ui_state(
            move |ui, window: &mut MainWindow| {
                if window.show(ui) {
                    agreed.set(true);
                }
            },
            window,
        );
        // 道具が固定した配色を、OS の設定に合わせる形に戻す
        harness.ctx.set_theme(egui::ThemePreference::System);
        harness.input_mut().system_theme = Some(theme);
        harness.run_steps(4);
        Self { harness, desktop, agreed_to_quit, textures, size }
    }

    /// 通信の答えを受け取りながら、条件がそろうまで画面を動かす。
    #[track_caller]
    pub fn run_until(&mut self, app: &Arc<App>, what: &str, done: impl Fn(&Harness<'static, MainWindow>) -> bool) {
        let started = std::time::Instant::now();
        while !done(&self.harness) {
            if started.elapsed().as_secs() >= 10 {
                self.save("timeout");
                panic!("時間内に表示されませんでした：{what}（target/screens/timeout.png）");
            }
            app.run_recording();
            app.run_delivery();
            app.run_collection();
            self.harness.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        self.harness.run_steps(6);
    }

    /// 画面の画像を target/screens/ に書く。
    pub fn save(&mut self, name: &str) {
        self.harness.run_steps(12);
        write(name, &paint(&self.harness, &self.textures, self.size));
    }
}

/// 1 つだけの画面を画像にする。`expected` の文字があることも確認する。
#[track_caller]
pub fn save_page(name: &str, size: Vec2, expected: &str, page: impl Fn(&mut egui::Ui) + 'static) {
    let textures = Textures::default();
    let mut builder = Harness::builder()
        .with_size(size)
        .renderer(Collect(textures.clone()))
        .with_context_setup(|ctx| look::apply(ctx, test_fonts()));
    if test_fonts().is_none() {
        builder = builder.allow_missing_glyphs();
    }
    let mut harness = builder.build_ui_state(move |ui, (): &mut ()| page(ui), ());
    harness.run_steps(8);
    assert!(harness.query_by_label(expected).is_some(), "「{expected}」がありません");
    write(name, &paint(&harness, &textures, size));
}

fn write(name: &str, image: &RgbaImage) {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("screens");
    std::fs::create_dir_all(&folder).unwrap();
    image.save(folder.join(format!("{name}.png"))).unwrap();
}

fn paint<S>(harness: &Harness<'static, S>, textures: &Textures, size: Vec2) -> RgbaImage {
    let output = harness.output();
    let scale = output.pixels_per_point;
    let size = size * scale;
    let mut image = RgbaImage::from_pixel(size.x as u32, size.y as u32, Rgba([0, 0, 0, 255]));
    let background = harness.ctx.global_style().visuals.panel_fill;
    image.pixels_mut().for_each(|p| *p = Rgba(background.to_array()));
    let textures = textures.borrow();
    for clipped in harness.ctx.tessellate(output.shapes.clone(), scale) {
        let Primitive::Mesh(mesh) = clipped.primitive else { continue };
        let Some(texture) = textures.get(&mesh.texture_id) else { continue };
        let clip = clipped.clip_rect * scale;
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let corners = [0, 1, 2].map(|i| mesh.vertices[triangle[i] as usize]);
            fill(&mut image, texture, clip, corners, scale);
        }
    }
    image
}

fn fill(
    image: &mut RgbaImage,
    texture: &ColorImage,
    clip: egui::Rect,
    v: [egui::epaint::Vertex; 3],
    scale: f32,
) {
    let p = v.map(|v| v.pos * scale);
    let area = (p[1] - p[0]).x * (p[2] - p[0]).y - (p[1] - p[0]).y * (p[2] - p[0]).x;
    if area == 0.0 {
        return;
    }
    let bounds = egui::Rect::from_points(&p).intersect(clip);
    let (width, height) = image.dimensions();
    for y in bounds.top().max(0.0) as u32..(bounds.bottom().ceil().max(0.0) as u32).min(height) {
        for x in bounds.left().max(0.0) as u32..(bounds.right().ceil().max(0.0) as u32).min(width) {
            let at = egui::pos2(x as f32 + 0.5, y as f32 + 0.5);
            if !clip.contains(at) {
                continue;
            }
            let edge = |a: egui::Pos2, b: egui::Pos2| (b - a).x * (at - a).y - (b - a).y * (at - a).x;
            let w = [edge(p[1], p[2]) / area, edge(p[2], p[0]) / area, edge(p[0], p[1]) / area];
            // 隣り合う三角形の境目を 2 回塗らないように、片側だけを含める
            if w.iter().any(|w| *w < 0.0) || w.iter().zip([(1, 2), (2, 0), (0, 1)]).any(|(w, (a, b))| *w == 0.0 && !owns(p[a], p[b], area)) {
                continue;
            }
            let mixed = |f: &dyn Fn(usize) -> f32| w[0] * f(0) + w[1] * f(1) + w[2] * f(2);
            let sampled = sample(texture, mixed(&|i| v[i].uv.x), mixed(&|i| v[i].uv.y));
            let source: [f32; 4] =
                std::array::from_fn(|c| mixed(&|i| f32::from(v[i].color.to_array()[c])) * sampled[c] / 255.0);
            let pixel = image.get_pixel_mut(x, y);
            for c in 0..3 {
                let under = f32::from(pixel[c]) * (1.0 - source[3] / 255.0);
                pixel[c] = (source[c] + under).round().min(255.0) as u8;
            }
        }
    }
}

fn owns(a: egui::Pos2, b: egui::Pos2, area: f32) -> bool {
    let d = if area > 0.0 { b - a } else { a - b };
    d.y < 0.0 || (d.y == 0.0 && d.x > 0.0)
}

/// 間の画素を混ぜて読む
fn sample(texture: &ColorImage, u: f32, v: f32) -> [f32; 4] {
    let [width, height] = texture.resolution();
    let (x, y) = (u * width as f32 - 0.5, v * height as f32 - 0.5);
    let (fx, fy) = (x - x.floor(), y - y.floor());
    let read = |dx: i64, dy: i64| -> [u8; 4] {
        let cx = (x.floor() as i64 + dx).clamp(0, width as i64 - 1) as usize;
        let cy = (y.floor() as i64 + dy).clamp(0, height as i64 - 1) as usize;
        texture.pixels()[cy * width + cx].to_array()
    };
    let (a, b, c, d) = (read(0, 0), read(1, 0), read(0, 1), read(1, 1));
    std::array::from_fn(|i| {
        let top = f32::from(a[i]) * (1.0 - fx) + f32::from(b[i]) * fx;
        let bottom = f32::from(c[i]) * (1.0 - fx) + f32::from(d[i]) * fx;
        top * (1.0 - fy) + bottom * fy
    })
}

/// 文字と画像のテクスチャを覚えておく。
struct Collect(Textures);

impl TestRenderer for Collect {
    fn handle_delta(&mut self, delta: &mut TexturesDelta) {
        let mut textures = self.0.borrow_mut();
        for (id, changes) in delta.set.drain() {
            for change in changes {
                let ImageData::Color(image) = &change.image;
                let Some([left, top]) = change.pos else {
                    textures.insert(id, (**image).clone());
                    continue;
                };
                let Some(texture) = textures.get_mut(&id) else { continue };
                let width = texture.resolution()[0];
                let [columns, rows] = image.resolution();
                for y in 0..rows {
                    let from = y * columns;
                    let to = (top + y) * width + left;
                    texture.pixels_mut()[to..to + columns].copy_from_slice(&image.pixels()[from..from + columns]);
                }
            }
        }
        for id in delta.free.drain() {
            textures.remove(&id);
        }
    }
}

fn test_fonts() -> Option<egui::FontDefinitions> {
    let home = std::env::var("HOME").unwrap_or_default();
    let places = [
        (PathBuf::from(r"C:\Windows\Fonts\YuGothM.ttc"), 1, PathBuf::from(r"C:\Windows\Fonts\YuGothB.ttc"), 1),
        (Path::new(&home).join(".local/share/fonts/NotoSansJP.ttf"), 0, Path::new(&home).join(".local/share/fonts/NotoSansJP.ttf"), 0),
    ];
    places.iter().find_map(|(regular, i, strong, j)| look::fonts((regular, *i), (strong, *j)))
}

#[derive(Default)]
pub struct TestDesktop {
    pub revealed: Mutex<Vec<String>>,
    pub picked: Mutex<Option<String>>,
    /// 録画の画像を取り出せない
    pub is_broken: Arc<AtomicBool>,
}

impl Desktop for TestDesktop {
    fn pick_folder(&self) -> Option<String> {
        self.picked.lock().unwrap().clone()
    }
    fn reveal(&self, path: &str) {
        self.revealed.lock().unwrap().push(path.to_string());
    }
    fn audio_player(&self) -> Box<dyn AudioPlayer> {
        Box::new(Silent)
    }
    fn picture_decoder(&self) -> Box<dyn PictureDecoder> {
        Box::new(Drawn(self.is_broken.clone()))
    }
}

struct Silent;

impl AudioPlayer for Silent {
    fn prepare(&mut self, _segment: &RecordedSegment) {}
    fn play(&mut self, _kind: SegmentKind, _offset_ms: i64) {}
    fn stop(&mut self, _kind: SegmentKind) {}
    fn set_muted(&mut self, _kind: SegmentKind, _muted: bool) {}
    fn state(&self, _kind: SegmentKind) -> SoundState {
        SoundState::Finished
    }
}

/// 録画の代わりの絵。表計算の画面に似せる
struct Drawn(Arc<AtomicBool>);

impl PictureDecoder for Drawn {
    fn decode(&mut self, _path: &Path, _offset_ms: i64) -> Option<DecodedPicture> {
        if self.0.load(Ordering::SeqCst) {
            return None;
        }
        let (width, height) = (960, 540);
        let color = |x: usize, y: usize| match () {
            () if y < 36 => Color32::from_rgb(0x21, 0x73, 0x46),
            () if y < 90 => Color32::from_rgb(0xF0, 0xF0, 0xF0),
            () if x.is_multiple_of(120) || y.is_multiple_of(24) => Color32::from_rgb(0xD0, 0xD4, 0xD8),
            () if (120..600).contains(&x) && y % 24 > 8 && y % 24 < 16 && x % 120 > 12 && x % 120 < 80 => {
                Color32::from_rgb(0x50, 0x58, 0x60)
            }
            () => Color32::WHITE,
        };
        let rgba = (0..height).flat_map(|y| (0..width).flat_map(move |x| color(x, y).to_array())).collect();
        Some(DecodedPicture { width, height, rgba })
    }
}
