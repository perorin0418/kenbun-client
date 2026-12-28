use crate::recording::domain::ports::{
    AudioCapture, AudioChunk, CaptureError, Frame, FrameUpdate, MediaFormat, ScreenCapture, SegmentWriter,
};
use crate::recording::domain::segment_file::SegmentFile;

const FRAME_INTERVAL_MS: i64 = 1_000;
/// 画像の取得のエラーを、直前の画像で埋める長さ。超えたら取得の失敗とする
const FRAME_ERROR_LIMIT_MS: i64 = 5_000;
const SAMPLES_PER_MS: i64 = 48;
/// データの届く時点の細かい揺れ。これより小さいずれは、続きのデータとして書く
const AUDIO_JITTER_MS: i64 = 40;
/// 音のデータがこの長さより遅れて届くことは無いとみなし、そこまでは無音で埋める。
/// 異常終了しても、直前までの無音を復旧できるようにするため
const SILENCE_DELAY_MS: i64 = 2_000;

/// 書いている 1 つの区切り。
pub struct OpenSegment {
    pub file: SegmentFile,
    pub writer: Box<dyn SegmentWriter>,
    pub started_ms: i64,
}

/// 取得を続けられなくなった。`ended_ms` は、区切りの終わりとする時点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackFailure {
    pub ended_ms: i64,
    pub reason: String,
}

pub enum Source {
    Screen(ScreenSource),
    Audio(AudioSource),
}

pub struct ScreenSource {
    capture: Box<dyn ScreenCapture>,
    last: Frame,
    last_ok_ms: i64,
    written: i64,
}

pub struct AudioSource {
    capture: Box<dyn AudioCapture>,
    channels: u16,
    /// 次の区切りに入れる、先に届いたデータ
    waiting: Vec<AudioChunk>,
    /// 1 チャンネルあたりの、書いたサンプルの数
    written: i64,
}

impl Source {
    /// 最初の画像を取得できたときだけ開く。
    pub fn screen(mut capture: Box<dyn ScreenCapture>, now: i64) -> Result<Self, CaptureError> {
        match capture.grab()? {
            FrameUpdate::New(last) => {
                Ok(Self::Screen(ScreenSource { capture, last, last_ok_ms: now, written: 0 }))
            }
            FrameUpdate::Unchanged => Err(CaptureError("最初の画像がありません".into())),
        }
    }

    pub fn audio(capture: Box<dyn AudioCapture>) -> Self {
        let channels = capture.channels();
        Self::Audio(AudioSource { capture, channels, waiting: Vec::new(), written: 0 })
    }

    pub fn format(&self) -> MediaFormat {
        match self {
            Self::Screen(s) => MediaFormat::Video { width: s.last.width, height: s.last.height },
            Self::Audio(a) => MediaFormat::Audio { channels: a.channels },
        }
    }

    /// 新しい区切りに移る。取得は続けたままにする。
    pub fn begin_segment(&mut self) {
        match self {
            Self::Screen(s) => s.written = 0,
            Self::Audio(a) => a.written = 0,
        }
    }

    /// `now` までに届いた内容を書く。`cut` より後の内容は、次の区切りに残す。
    pub fn advance(&mut self, segment: &mut OpenSegment, now: i64, cut: i64) -> Result<(), TrackFailure> {
        match self {
            Self::Screen(s) => s.advance(segment, now, cut),
            Self::Audio(a) => a.advance(segment, now, cut),
        }
    }

    /// 区切りの終わりまでを、新しく取得せずに埋める。停止した後の内容は書かない（INV-0103-NO-CAPTURE）。
    pub fn fill_to(&mut self, segment: &mut OpenSegment, end: i64) -> Result<(), CaptureError> {
        match self {
            Self::Screen(s) => s.repeat_last(segment, end),
            Self::Audio(a) => {
                a.write_waiting(segment, end)?;
                a.silence_to(segment, end)
            }
        }
    }
}

impl ScreenSource {
    fn next_due(&self, segment: &OpenSegment) -> i64 {
        segment.started_ms + self.written * FRAME_INTERVAL_MS
    }

    fn advance(&mut self, segment: &mut OpenSegment, now: i64, cut: i64) -> Result<(), TrackFailure> {
        let due = self.next_due(segment);
        if due > now || due >= cut {
            return Ok(());
        }
        match self.capture.grab() {
            Ok(update) => {
                let write_error = |e: CaptureError| TrackFailure { ended_ms: now.min(cut), reason: e.0 };
                // 遅れた分は直前の画像で埋め、最後の 1 枚に新しい画像を使う
                let latest_due = due + (now - due) / FRAME_INTERVAL_MS * FRAME_INTERVAL_MS;
                self.repeat_last(segment, latest_due.min(cut)).map_err(write_error)?;
                if let FrameUpdate::New(frame) = update {
                    self.last = frame;
                }
                self.last_ok_ms = now;
                if latest_due < cut {
                    self.write(segment).map_err(write_error)?;
                }
                Ok(())
            }
            Err(e) if now - self.last_ok_ms > FRAME_ERROR_LIMIT_MS => {
                let ended_ms = (self.last_ok_ms + FRAME_ERROR_LIMIT_MS).min(cut).max(segment.started_ms);
                Err(TrackFailure { ended_ms, reason: e.0 })
            }
            // まだ失敗とはしない。取得できるようになったときに、直前の画像で埋める
            Err(_) => Ok(()),
        }
    }

    fn write(&mut self, segment: &mut OpenSegment) -> Result<(), CaptureError> {
        segment.writer.write_frame(&self.last)?;
        self.written += 1;
        Ok(())
    }

    fn repeat_last(&mut self, segment: &mut OpenSegment, end: i64) -> Result<(), CaptureError> {
        while self.next_due(segment) < end {
            self.write(segment)?;
        }
        Ok(())
    }
}

impl AudioSource {
    fn advance(&mut self, segment: &mut OpenSegment, now: i64, cut: i64) -> Result<(), TrackFailure> {
        let failure = |e: CaptureError| TrackFailure { ended_ms: now.min(cut), reason: e.0 };
        let chunks = self.capture.read().map_err(failure)?;
        self.waiting.extend(chunks);
        self.write_waiting(segment, cut).map_err(failure)?;
        self.silence_to(segment, (now - SILENCE_DELAY_MS).min(cut)).map_err(failure)
    }

    fn position(&self, segment: &OpenSegment) -> i64 {
        segment.started_ms + self.written / SAMPLES_PER_MS
    }

    fn write_waiting(&mut self, segment: &mut OpenSegment, end: i64) -> Result<(), CaptureError> {
        let channels = usize::from(self.channels);
        let mut rest = Vec::new();
        for mut chunk in std::mem::take(&mut self.waiting) {
            if chunk.at_elapsed_ms >= end {
                rest.push(chunk);
                continue;
            }
            let position = self.position(segment);
            if chunk.at_elapsed_ms > position + AUDIO_JITTER_MS {
                // 音が出ていない間はデータが来ない。詰めずに無音で埋める（INV-0110-REAL-ELAPSED）
                self.silence_to(segment, chunk.at_elapsed_ms)?;
            } else if chunk.at_elapsed_ms < position - AUDIO_JITTER_MS {
                let overlap = ((position - chunk.at_elapsed_ms) * SAMPLES_PER_MS) as usize * channels;
                chunk.samples.drain(..overlap.min(chunk.samples.len()));
            }
            let room = ((end - segment.started_ms) * SAMPLES_PER_MS - self.written).max(0) as usize * channels;
            if chunk.samples.len() > room {
                let samples = chunk.samples.split_off(room);
                rest.push(AudioChunk { at_elapsed_ms: end, samples });
            }
            self.write(segment, &chunk.samples)?;
        }
        self.waiting = rest;
        Ok(())
    }

    fn silence_to(&mut self, segment: &mut OpenSegment, end: i64) -> Result<(), CaptureError> {
        const ONE_SECOND: i64 = 1_000 * SAMPLES_PER_MS;
        let mut missing = (end - segment.started_ms) * SAMPLES_PER_MS - self.written;
        while missing > 0 {
            let count = missing.min(ONE_SECOND);
            self.write(segment, &vec![0; count as usize * usize::from(self.channels)])?;
            missing -= count;
        }
        Ok(())
    }

    fn write(&mut self, segment: &mut OpenSegment, samples: &[i16]) -> Result<(), CaptureError> {
        if !samples.is_empty() {
            segment.writer.write_audio(samples)?;
            self.written += (samples.len() / usize::from(self.channels)) as i64;
        }
        Ok(())
    }
}
