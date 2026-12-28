//! 録画の画像の取り出しと、録音の再生。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Variant::VT_I8;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Error, GUID, Result as WinResult};

use crate::platform::log;
use crate::platform::windows::init_media;
use crate::retrospect::domain::carried_values::{RecordedSegment, SegmentKind};
use crate::retrospect::domain::ports::{AudioPlayer, DecodedPicture, PictureDecoder, SoundState};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const SAMPLE_RATE: i64 = 48_000;
const CHANNELS: usize = 2;
/// 全チャンネルのサンプル 1 つずつのバイト数
const FRAME_BYTES: usize = CHANNELS * 2;

/// ファイルを開いたままにすると、7 日を過ぎた記録を削除できない。先にすべて読んでおく
fn open_reader(path: &Path) -> Result<IMFSourceReader, String> {
    init_media()?;
    let content = std::fs::read(path).map_err(|e| e.to_string())?;
    let open = || unsafe {
        let stream = SHCreateMemStream(Some(&content)).ok_or_else(Error::from_thread)?;
        let bytes = MFCreateMFByteStreamOnStream(&stream)?;
        let mut settings = None;
        MFCreateAttributes(&mut settings, 1)?;
        let settings = settings.ok_or_else(Error::empty)?;
        settings.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        MFCreateSourceReaderFromByteStream(&bytes, &settings)
    };
    open().map_err(|e: Error| e.to_string())
}

fn seek(reader: &IMFSourceReader, offset_ms: i64) -> WinResult<()> {
    let mut position = PROPVARIANT::default();
    unsafe {
        let value = &mut *position.Anonymous.Anonymous;
        value.vt = VT_I8;
        value.Anonymous.hVal = offset_ms * 10_000;
        reader.SetCurrentPosition(&GUID::zeroed(), &position)
    }
}

/// 展開したデータと、その時点（ミリ秒）。
struct Piece {
    at: i64,
    sample: IMFSample,
    /// このデータから、形式が変わった
    format_changed: bool,
}

/// 次のデータ。終わりなら None
fn next_piece(reader: &IMFSourceReader, stream: u32) -> WinResult<Option<Piece>> {
    let mut format_changed = false;
    loop {
        let (mut flags, mut at, mut sample) = (0, 0, None);
        unsafe { reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut at), Some(&mut sample))? };
        format_changed |= flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0;
        if let Some(sample) = sample {
            return Ok(Some(Piece { at: at / 10_000, sample, format_changed }));
        }
        if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 | MF_SOURCE_READERF_ERROR.0) as u32 != 0 {
            return Ok(None);
        }
    }
}

fn read_bytes(sample: &IMFSample) -> WinResult<Vec<u8>> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut data, mut length) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut data, None, Some(&mut length))?;
        // SAFETY: Lock が返した length バイト。Unlock まで有効
        let bytes = std::slice::from_raw_parts(data, length as usize).to_vec();
        buffer.Unlock()?;
        Ok(bytes)
    }
}

// ---- 画像

/// 続けて同じファイルを見ることが多いので、開いたファイルと読んだ位置を覚えておく。
#[derive(Default)]
pub struct WindowsPictureDecoder {
    open: Option<OpenVideo>,
}

struct OpenVideo {
    path: PathBuf,
    reader: IMFSourceReader,
    layout: PixelLayout,
    /// 最後に取り出した画像
    last: Option<Picture>,
    /// その次の画像
    next: Option<Picture>,
}

struct Picture {
    at: i64,
    sample: IMFSample,
    layout: PixelLayout,
}

/// 画素の並び方。圧縮の都合で、表示する範囲より大きいことがある
#[derive(Debug, Clone, Copy)]
struct PixelLayout {
    left: usize,
    top: usize,
    width: usize,
    height: usize,
    /// 表示しない行も含めた高さ
    rows: usize,
    /// 1 行のバイト数。負の値は、下の行から並んでいることを表す
    stride: i32,
}

impl PixelLayout {
    fn of(reader: &IMFSourceReader) -> WinResult<Self> {
        unsafe {
            let current = reader.GetCurrentMediaType(VIDEO)?;
            let size = current.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (columns, rows) = ((size >> 32) as usize, (size & 0xFFFF_FFFF) as usize);
            let stride = current.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(columns as i32 * 4, |s| s as i32);
            let whole = Self { left: 0, top: 0, width: columns, height: rows, rows, stride };
            // MFVideoArea：左と上のずれ（小数部 2 バイト、整数部 2 バイト）、幅、高さ
            let mut area = [0_u8; 16];
            if current.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None).is_err() {
                return Ok(whole);
            }
            let offset = |i: usize| usize::try_from(i16::from_le_bytes([area[i + 2], area[i + 3]])).unwrap_or(0);
            let length = |i: usize| u32::from_le_bytes([area[i], area[i + 1], area[i + 2], area[i + 3]]) as usize;
            let part = Self { left: offset(0), top: offset(4), width: length(8), height: length(12), ..whole };
            let fits = part.width > 0
                && part.height > 0
                && part.left + part.width <= columns
                && part.top + part.height <= rows;
            Ok(if fits { part } else { whole })
        }
    }
}

// SAFETY: 同時に 1 つのスレッドからしか使わない。Media Foundation のオブジェクトは、どのスレッドからも呼べる
unsafe impl Send for WindowsPictureDecoder {}

impl PictureDecoder for WindowsPictureDecoder {
    fn decode(&mut self, path: &Path, offset_ms: i64) -> Option<DecodedPicture> {
        let result = self.picture(path, offset_ms);
        if let Err(e) = &result {
            log::write(&format!("録画の画像を取り出せませんでした。{e}"));
            self.open = None;
        }
        result.ok().flatten()
    }
}

impl WindowsPictureDecoder {
    fn picture(&mut self, path: &Path, offset_ms: i64) -> Result<Option<DecodedPicture>, String> {
        if self.open.as_ref().is_none_or(|o| o.path != path) {
            self.open = Some(OpenVideo::open(path)?);
        }
        let Some(open) = &mut self.open else { return Ok(None) };
        open.move_to(offset_ms).and_then(|()| open.picture()).map_err(|e| e.to_string())
    }
}

impl OpenVideo {
    fn open(path: &Path) -> Result<Self, String> {
        let reader = open_reader(path)?;
        let set = || unsafe {
            let wanted = MFCreateMediaType()?;
            wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(VIDEO, None, &wanted)?;
            PixelLayout::of(&reader)
        };
        let layout = set().map_err(|e| e.to_string())?;
        Ok(Self { path: path.to_path_buf(), reader, layout, last: None, next: None })
    }

    fn read(&mut self) -> WinResult<Option<Picture>> {
        let Some(piece) = next_piece(&self.reader, VIDEO)? else { return Ok(None) };
        if piece.format_changed {
            self.layout = PixelLayout::of(&self.reader)?;
        }
        Ok(Some(Picture { at: piece.at, sample: piece.sample, layout: self.layout }))
    }

    /// `offset_ms` に表示している画像まで進める。
    fn move_to(&mut self, offset_ms: i64) -> WinResult<()> {
        let is_ahead = self.last.as_ref().is_some_and(|p| p.at <= offset_ms && offset_ms - p.at < 10_000);
        if !is_ahead {
            seek(&self.reader, offset_ms)?;
            (self.last, self.next) = (None, self.read()?);
            if self.next.as_ref().is_none_or(|p| p.at > offset_ms) {
                // 行き過ぎたら、最初から数える
                seek(&self.reader, 0)?;
                self.next = self.read()?;
            }
        }
        while self.next.as_ref().is_some_and(|p| p.at <= offset_ms || self.last.is_none()) {
            self.last = self.next.take();
            self.next = self.read()?;
        }
        Ok(())
    }

    fn picture(&self) -> WinResult<Option<DecodedPicture>> {
        let Some(Picture { sample, layout, .. }) = &self.last else { return Ok(None) };
        let bytes = read_bytes(sample)?;
        let stride = layout.stride.unsigned_abs() as usize;
        let mut rgba = Vec::with_capacity(layout.width * layout.height * 4);
        for y in layout.top..layout.top + layout.height {
            let row = if layout.stride < 0 { layout.rows - 1 - y } else { y };
            let start = row * stride + layout.left * 4;
            let Some(line) = bytes.get(start..start + layout.width * 4) else { return Ok(None) };
            for pixel in line.as_chunks::<4>().0 {
                rgba.extend([pixel[2], pixel[1], pixel[0], 255]);
            }
        }
        Ok(Some(DecodedPicture { width: layout.width, height: layout.height, rgba }))
    }
}

// ---- 音

/// 録音を、48 kHz・2 チャンネル・16 ビットのデータにして読む。
pub struct AudioReader {
    reader: IMFSourceReader,
    /// 頭出しした位置。最初のデータを、この位置に合わせる
    seeking: Option<i64>,
}

impl AudioReader {
    pub fn open(path: &Path) -> Result<Self, String> {
        let reader = open_reader(path)?;
        let set = || unsafe {
            let wanted = MFCreateMediaType()?;
            wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            wanted.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            wanted.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            wanted.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE as u32)?;
            wanted.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
            reader.SetCurrentMediaType(AUDIO, None, &wanted)
        };
        set().map_err(|e: Error| e.to_string())?;
        Ok(Self { reader, seeking: None })
    }

    /// 開いた直後に、1 回だけ呼ぶ。
    pub fn seek(&mut self, offset_ms: i64) {
        // 頭出しできなければ、始めから読んで、その位置まで捨てる
        if let Err(e) = seek(&self.reader, offset_ms) {
            log::write(&format!("録音の途中へ移れないので、始めから読みます。{e}"));
        }
        self.seeking = Some(offset_ms);
    }

    /// 次のデータ。終わりなら None
    pub fn read(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.read_aligned().map_err(|e| e.to_string())
    }

    fn read_aligned(&mut self) -> WinResult<Option<Vec<u8>>> {
        while let Some(piece) = next_piece(&self.reader, AUDIO)? {
            let mut bytes = read_bytes(&piece.sample)?;
            let Some(offset_ms) = self.seeking else { return Ok(Some(bytes)) };
            let early = (offset_ms - piece.at) * SAMPLE_RATE / 1_000 * FRAME_BYTES as i64;
            if early >= bytes.len() as i64 {
                continue;
            }
            self.seeking = None;
            if early >= 0 {
                bytes.drain(..early as usize);
            } else {
                // 行き過ぎた分は、画面とずれないように無音で埋める
                bytes.splice(..0, std::iter::repeat_n(0, early.unsigned_abs() as usize));
            }
            return Ok(Some(bytes));
        }
        Ok(None)
    }
}

/// PC の音とマイクの音を、それぞれのスレッドで鳴らす。
#[derive(Default)]
pub struct WindowsAudioPlayer {
    sounds: [Option<Sound>; 2],
    muted: [Arc<AtomicBool>; 2],
}

struct Sound {
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<SoundState>>,
    /// 鳴らし始める位置を送る。捨てると、待っているスレッドが終わる
    begin: Sender<i64>,
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn place(kind: SegmentKind) -> usize {
    usize::from(kind == SegmentKind::MicrophoneAudio)
}

fn set(state: &Mutex<SoundState>, value: SoundState) {
    *state.lock().unwrap_or_else(PoisonError::into_inner) = value;
}

impl AudioPlayer for WindowsAudioPlayer {
    fn prepare(&mut self, segment: &RecordedSegment) {
        let place = place(segment.kind);
        let (begin, wait) = channel();
        let sound = Sound { stop: Arc::default(), state: Arc::new(Mutex::new(SoundState::Preparing)), begin };
        let (stop, state) = (sound.stop.clone(), sound.state.clone());
        let (path, muted) = (segment.path.clone(), self.muted[place].clone());
        self.sounds[place] = Some(sound);
        thread::spawn(move || {
            let result = play(&path, &wait, &stop, &state, &muted);
            if let Err(e) = &result {
                log::write(&format!("録音を再生できませんでした。{e}"));
            }
            set(&state, if result.is_ok() { SoundState::Finished } else { SoundState::Failed });
        });
    }

    fn play(&mut self, kind: SegmentKind, offset_ms: i64) {
        let Some(sound) = &self.sounds[place(kind)] else { return };
        // 先に書く。送った後に書くと、鳴らすスレッドが書いた、終わりや失敗を消してしまう
        set(&sound.state, SoundState::Playing(offset_ms));
        if sound.begin.send(offset_ms).is_err() {
            set(&sound.state, SoundState::Failed);
        }
    }

    fn stop(&mut self, kind: SegmentKind) {
        self.sounds[place(kind)] = None;
    }

    fn set_muted(&mut self, kind: SegmentKind, muted: bool) {
        self.muted[place(kind)].store(muted, Ordering::Relaxed);
    }

    fn state(&self, kind: SegmentKind) -> SoundState {
        let sound = self.sounds[place(kind)].as_ref();
        sound.map_or(SoundState::Finished, |s| *s.state.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// 準備が済んだら、`begin` に位置が届くまで待ってから鳴らす。
fn play(
    path: &Path,
    begin: &Receiver<i64>,
    stop: &AtomicBool,
    state: &Mutex<SoundState>,
    muted: &AtomicBool,
) -> Result<(), String> {
    let mut reader = AudioReader::open(path)?;
    let open = || unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let client: IAudioClient = devices.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: SAMPLE_RATE as u32,
            nAvgBytesPerSec: SAMPLE_RATE as u32 * 4,
            nBlockAlign: FRAME_BYTES as u16,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
        let output: IAudioRenderClient = client.GetService()?;
        WinResult::Ok((client, output))
    };
    let (client, output) = open().map_err(|e| e.to_string())?;
    set(state, SoundState::Ready);
    let Ok(offset_ms) = begin.recv() else { return Ok(()) };
    reader.seek(offset_ms);
    let mut run = || unsafe {
        let capacity = client.GetBufferSize()?;
        client.Start()?;

        // 鳴らす前にためたデータと、書いた長さ（チャンネルごとのサンプルの数）
        let (mut waiting, mut written, mut is_over) = (Vec::<u8>::new(), 0_i64, false);
        while !stop.load(Ordering::Relaxed) {
            let queued = client.GetCurrentPadding()?;
            set(state, SoundState::Playing(offset_ms + (written - i64::from(queued)) * 1_000 / SAMPLE_RATE));
            if is_over && waiting.is_empty() && queued == 0 {
                break;
            }
            while !is_over && waiting.len() < capacity as usize * FRAME_BYTES {
                match reader.read_aligned()? {
                    Some(bytes) => waiting.extend(bytes),
                    None => is_over = true,
                }
            }
            let frames = (capacity - queued).min((waiting.len() / FRAME_BYTES) as u32);
            if frames > 0 {
                let length = frames as usize * FRAME_BYTES;
                let target = output.GetBuffer(frames)?;
                // SAFETY: GetBuffer が返した、frames 個ぶんの領域
                std::ptr::copy_nonoverlapping(waiting.as_ptr(), target, length);
                let silent = if muted.load(Ordering::Relaxed) { AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 } else { 0 };
                output.ReleaseBuffer(frames, silent)?;
                waiting.drain(..length);
                written += i64::from(frames);
            } else if is_over && waiting.len() < FRAME_BYTES {
                waiting.clear();
            }
            thread::sleep(Duration::from_millis(20));
        }
        client.Stop()
    };
    run().map_err(|e: Error| e.to_string())
}
