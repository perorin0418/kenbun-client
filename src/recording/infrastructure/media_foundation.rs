//! 録画と録音を、断片化 MP4 に圧縮して書く。途中で電源が切れても、書き終えた断片までは再生できる。

use std::path::Path;

use windows::Win32::Media::MediaFoundation::*;
use windows::core::{HSTRING, Result as WinResult};

use super::picture_size::{encoded_size, resize};
use super::segment_disk::MediaEncoder;
use crate::platform::windows::init_media;
use crate::recording::domain::ports::{CaptureError, Frame, MediaFormat, SegmentWriter};

/// 1 秒（100 ナノ秒単位）
const SECOND: i64 = 10_000_000;
/// 1 つの断片の長さ。電源が切れたときに失う長さの目安になる
const FRAGMENT_SECONDS: u32 = 5;
const SAMPLE_RATE: i64 = 48_000;
/// 音の圧縮後の大きさ（1 秒あたりのバイト数）。圧縮の機能が受け付ける、いちばん小さい値
const AUDIO_BYTES_PER_SECOND: u32 = 12_000;

fn failed(e: windows::core::Error) -> CaptureError {
    CaptureError(format!("ファイルに書けません：{}（0x{:08X}）", e.message(), e.code().0))
}

pub struct MediaFoundationEncoder;

impl MediaEncoder for MediaFoundationEncoder {
    fn open(&self, path: &Path, format: MediaFormat) -> Result<Box<dyn SegmentWriter>, CaptureError> {
        init_media().map_err(CaptureError)?;
        Mp4Writer::open(path, format).map(|w| Box::new(w) as _).map_err(failed)
    }
}

struct Mp4Writer {
    sink: IMFSinkWriter,
    stream: u32,
    format: MediaFormat,
    /// 長さが決まるのは次の画像が来たときなので、最後の 1 枚は書かずに持つ
    waiting: Option<IMFMediaBuffer>,
    /// 書いた画像の枚数か、音のサンプルの数（チャンネルごと）
    written: i64,
}

// SAFETY: 同時に 1 つのスレッドからしか使わない。Media Foundation のオブジェクトは、どのスレッドからも呼べる
unsafe impl Send for Mp4Writer {}

impl Mp4Writer {
    fn open(path: &Path, format: MediaFormat) -> WinResult<Self> {
        unsafe {
            let settings = attributes()?;
            settings.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_FMPEG4)?;
            settings.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            // 圧縮の機能の中に、画像をためさせない
            settings.SetUINT32(&MF_LOW_LATENCY, 1)?;
            let fragment = u64::from(FRAGMENT_SECONDS) * SECOND as u64;
            settings.SetUINT64(&MF_MPEG4SINK_MIN_FRAGMENT_DURATION, fragment)?;
            let sink = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &settings)?;
            let (output, input, options) = match format {
                MediaFormat::Video { width, height } => video_types(width, height)?,
                MediaFormat::Audio { channels } => audio_types(channels)?,
            };
            output.SetUINT64(&MF_MPEG4SINK_MIN_FRAGMENT_DURATION, fragment)?;
            let stream = sink.AddStream(&output)?;
            sink.SetInputMediaType(stream, &input, options.as_ref())?;
            sink.BeginWriting()?;
            Ok(Self { sink, stream, format, waiting: None, written: 0 })
        }
    }

    fn write(&self, buffer: &IMFMediaBuffer, at: i64, length: i64) -> WinResult<()> {
        unsafe {
            let sample = MFCreateSample()?;
            sample.AddBuffer(buffer)?;
            sample.SetSampleTime(at)?;
            sample.SetSampleDuration(length)?;
            self.sink.WriteSample(self.stream, &sample)
        }
    }

    fn write_waiting(&mut self, length: i64) -> WinResult<()> {
        if let Some(buffer) = self.waiting.take() {
            self.write(&buffer, self.written * SECOND, length)?;
            self.written += 1;
        }
        Ok(())
    }
}

impl SegmentWriter for Mp4Writer {
    fn write_frame(&mut self, frame: &Frame) -> Result<(), CaptureError> {
        self.write_waiting(SECOND).map_err(failed)?;
        let size = encoded_size(frame.width, frame.height);
        let buffer = buffer_of(size.0 as usize * size.1 as usize * 4, |output| {
            resize(&frame.pixels, (frame.width, frame.height), size, output);
        });
        self.waiting = Some(buffer.map_err(failed)?);
        Ok(())
    }

    fn write_audio(&mut self, samples: &[i16]) -> Result<(), CaptureError> {
        let MediaFormat::Audio { channels } = self.format else { return Ok(()) };
        // 1 回に渡す長さを 1 秒までにする
        for part in samples.chunks(SAMPLE_RATE as usize * usize::from(channels)) {
            let buffer = buffer_of(part.len() * 2, |output| {
                for (bytes, sample) in output.as_chunks_mut::<2>().0.iter_mut().zip(part) {
                    *bytes = sample.to_le_bytes();
                }
            });
            let count = (part.len() / usize::from(channels)) as i64;
            let at = |samples: i64| samples * SECOND / SAMPLE_RATE;
            let (start, end) = (at(self.written), at(self.written + count));
            buffer.and_then(|b| self.write(&b, start, end - start)).map_err(failed)?;
            self.written += count;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>, duration_ms: i64) -> Result<(), CaptureError> {
        // 最後の画像は、記録の終わりまでの長さにする。長さが無ければ書かない
        let left = duration_ms * SECOND / 1_000 - self.written * SECOND;
        if left > 0 {
            self.write_waiting(left).map_err(failed)?;
        }
        unsafe { self.sink.Finalize() }.map_err(failed)
    }
}

type Types = (IMFMediaType, IMFMediaType, Option<IMFAttributes>);

unsafe fn video_types(width: u32, height: u32) -> WinResult<Types> {
    let (width, height) = encoded_size(width, height);
    let pair = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
    let new = || unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
        kind.SetUINT64(&MF_MT_FRAME_RATE, pair(1, 1))?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        WinResult::Ok(kind)
    };
    let (output, input) = (new()?, new()?);
    unsafe {
        output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        // フル HD で毎秒 300 キロビット。文字が読める大きさを、画素の数に合わせて決める
        let bits = (u64::from(width) * u64::from(height) * 300_000 / (1_920 * 1_080)).max(100_000);
        output.SetUINT32(&MF_MT_AVG_BITRATE, bits as u32)?;
        output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        // 上の行から並んでいる
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)?;
        // 断片ごとに、そこから再生を始められる画像を置く
        let options = attributes()?;
        options.SetUINT32(&CODECAPI_AVEncMPVGOPSize, FRAGMENT_SECONDS)?;
        Ok((output, input, Some(options)))
    }
}

unsafe fn audio_types(channels: u16) -> WinResult<Types> {
    let new = || unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE as u32)?;
        kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels))?;
        WinResult::Ok(kind)
    };
    let (output, input) = (new()?, new()?);
    unsafe {
        output.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
        output.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_BYTES_PER_SECOND)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, u32::from(channels) * 2)?;
        input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SAMPLE_RATE as u32 * u32::from(channels) * 2)?;
        Ok((output, input, None))
    }
}

unsafe fn attributes() -> WinResult<IMFAttributes> {
    let mut made = None;
    unsafe { MFCreateAttributes(&mut made, 4)? };
    made.ok_or_else(windows::core::Error::empty)
}

fn buffer_of(length: usize, fill: impl FnOnce(&mut [u8])) -> WinResult<IMFMediaBuffer> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(length as u32)?;
        let mut data = std::ptr::null_mut();
        buffer.Lock(&mut data, None, None)?;
        // SAFETY: MFCreateMemoryBuffer が確保した length バイト。Unlock まで有効
        fill(std::slice::from_raw_parts_mut(data, length));
        buffer.Unlock()?;
        buffer.SetCurrentLength(length as u32)?;
        Ok(buffer)
    }
}
