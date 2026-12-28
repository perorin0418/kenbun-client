//! タスクトレイのアイコンとメニューの内容。表示は OS ごとの部分が行う。

use crate::recording::domain::recording_state::{Indicator, RecordingState, StopReason};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayContent {
    pub indicator: Indicator,
    /// アイコンにマウスを置いたときの説明
    pub tooltip: String,
    /// 一時停止か再開
    pub toggle: &'static str,
}

/// メニューで選ばれた操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    Open,
    TogglePause,
    Quit,
}

pub fn indicator_text(indicator: Indicator) -> &'static str {
    match indicator {
        Indicator::Recording => "記録中",
        Indicator::PartiallyRecording => "一部だけ記録中",
        Indicator::Stopped => "停止中",
    }
}

pub fn content(state: &RecordingState) -> TrayContent {
    let indicator = state.indicator();
    let mut lines = vec![format!("Kenbun：{}", indicator_text(indicator))];
    lines.extend(state.explanations());
    let paused = state.stop_reasons.contains(&StopReason::PausedByUser);
    TrayContent { indicator, tooltip: lines.join("\n"), toggle: if paused { "記録を再開する" } else { "記録を一時停止する" } }
}

/// アイコンの画像（RGBA）。色だけでなく形でも、3 つの状態を見分けられるようにする
pub fn icon(indicator: Indicator, size: u32) -> Vec<u8> {
    let half = size as f32 / 2.0;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = ((x as f32 + 0.5 - half) / half, (y as f32 + 0.5 - half) / half);
            let (color, alpha) = pixel(indicator, dx, dy, half);
            rgba.extend([color[0], color[1], color[2], (alpha * 255.0) as u8]);
        }
    }
    rgba
}

const TEAL: [u8; 3] = [0x12, 0x8F, 0x89];
const RED: [u8; 3] = [0xE5, 0x48, 0x3A];
const AMBER: [u8; 3] = [0xE8, 0xA3, 0x17];
const GRAY: [u8; 3] = [0x7C, 0x87, 0x8F];
const WHITE: [u8; 3] = [0xFF, 0xFF, 0xFF];

fn pixel(indicator: Indicator, x: f32, y: f32, half: f32) -> ([u8; 3], f32) {
    let edge = |distance: f32| (0.5 - distance * half).clamp(0.0, 1.0);
    let distance = x.hypot(y);
    let base = edge(distance - 0.96);
    let (ground, mark, inside) = match indicator {
        // 赤い点
        Indicator::Recording => (TEAL, WHITE, edge(distance - 0.56)),
        // 半分だけの点
        Indicator::PartiallyRecording => (AMBER, WHITE, edge(distance - 0.56).min(edge(x))),
        // 2 本の縦線
        Indicator::Stopped => (GRAY, WHITE, edge((x.abs() - 0.28).abs() - 0.13).min(edge(y.abs() - 0.46))),
    };
    let mut color = mix(ground, mark, inside);
    if indicator == Indicator::Recording {
        color = mix(color, RED, edge(distance - 0.38));
    }
    (color, base)
}

fn mix(from: [u8; 3], to: [u8; 3], ratio: f32) -> [u8; 3] {
    std::array::from_fn(|i| (f32::from(from[i]) * (1.0 - ratio) + f32::from(to[i]) * ratio) as u8)
}
