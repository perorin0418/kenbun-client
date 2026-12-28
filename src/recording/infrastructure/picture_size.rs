//! 録画の画像の大きさ。圧縮できる大きさに収める。

/// 圧縮できる大きさの上限
const LARGEST: (u32, u32) = (4_096, 2_304);

/// 縦横の比を変えずに上限に収め、偶数にする。
pub fn encoded_size(width: u32, height: u32) -> (u32, u32) {
    let ratio = (f64::from(LARGEST.0) / f64::from(width)).min(f64::from(LARGEST.1) / f64::from(height)).min(1.0);
    let even = |length: u32| ((f64::from(length) * ratio) as u32 & !1).max(2);
    (even(width), even(height))
}

/// 1 画素 4 バイトの画像を、`to` の大きさにする。同じ大きさなら、そのまま写す。
pub fn resize(pixels: &[u8], from: (u32, u32), to: (u32, u32), output: &mut [u8]) {
    let (from_width, to_width) = (from.0 as usize, to.0 as usize);
    if to.0 == from.0 & !1 && to.1 == from.1 & !1 {
        for (row, line) in output.chunks_exact_mut(to_width * 4).enumerate() {
            let start = row * from_width * 4;
            line.copy_from_slice(&pixels[start..start + to_width * 4]);
        }
        return;
    }
    // 周りの 4 画素を混ぜる
    let place = |i: usize, from: u32, to: u32| {
        let at = ((i as f32 + 0.5) * from as f32 / to as f32 - 0.5).clamp(0.0, from as f32 - 1.0);
        let low = at as usize;
        (low, (low + 1).min(from as usize - 1), at - low as f32)
    };
    let columns: Vec<_> = (0..to_width).map(|x| place(x, from.0, to.0)).collect();
    for (y, line) in output.chunks_exact_mut(to_width * 4).enumerate() {
        let (top, bottom, down) = place(y, from.1, to.1);
        for (pixel, (left, right, across)) in line.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            for (channel, value) in pixel.iter_mut().enumerate() {
                let read = |row: usize, column: usize| f32::from(pixels[(row * from_width + column) * 4 + channel]);
                let upper = read(top, *left) * (1.0 - across) + read(top, *right) * across;
                let lower = read(bottom, *left) * (1.0 - across) + read(bottom, *right) * across;
                *value = (upper * (1.0 - down) + lower * down).round() as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_ordinary_monitors_and_shrinks_large_ones() {
        assert_eq!(encoded_size(1_920, 1_080), (1_920, 1_080));
        assert_eq!(encoded_size(3_840, 2_160), (3_840, 2_160));
        assert_eq!(encoded_size(1_367, 769), (1_366, 768));
        assert_eq!(encoded_size(5_120, 1_440), (4_096, 1_152));
        assert_eq!(encoded_size(2_160, 3_840), (1_296, 2_304));
    }

    #[test]
    fn resizes() {
        // 左が 0、右が 200 の、2×2 の画像
        let pixels = [[0; 4], [200; 4], [0; 4], [200; 4]].concat();
        let mut same = vec![0; 16];
        resize(&pixels, (2, 2), (2, 2), &mut same);
        assert_eq!(same, pixels);
        let mut wide = vec![0; 4 * 2 * 4];
        resize(&pixels, (2, 2), (4, 2), &mut wide);
        assert_eq!([wide[0], wide[4], wide[8], wide[12]], [0, 50, 150, 200]);
    }
}
