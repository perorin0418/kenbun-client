//! 画面と音の取り込み。画面は GDI、音は WASAPI を使う。

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use windows::Win32::Foundation::{ERROR_NOT_FOUND, ERROR_SUCCESS, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDCW, CreateDIBSection,
    DIB_RGB_COLORS, DISPLAY_DEVICEW, DeleteDC, DeleteObject, EnumDisplayDevicesW, EnumDisplayMonitors, GdiFlush,
    GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFOEXW, SRCCOPY, SelectObject,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    EDataFlow, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM,
    WAVEFORMATEX, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::{BOOL, HSTRING, PCWSTR, w};

use super::monitor_id::MonitorIds;
use crate::platform::windows::{counter_ms, init_com, take_text};
use crate::recording::domain::ports::{
    AudioCapture, AudioChunk, CaptureDevices, CaptureError, DeviceList, Frame, FrameUpdate, MonitorDevice,
    ScreenCapture,
};

/// EnumDisplayDevicesW に、接続し直しても変わらない ID を求める
const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 1;
const SAMPLE_RATE: u32 = 48_000;
/// 音をためておく長さ。読むのが遅れても、この長さまでは失われない（100 ナノ秒単位）
const AUDIO_BUFFER: i64 = 20_000_000;

fn failed(what: &str) -> impl Fn(windows::core::Error) -> CaptureError {
    let what = what.to_string();
    move |e| CaptureError(format!("{what}：{}（0x{:08X}）", e.message(), e.code().0))
}

/// この PC の機器。
pub struct WindowsDevices;

impl CaptureDevices for WindowsDevices {
    fn list(&self) -> DeviceList {
        init_com();
        let (monitors, monitors_error) = monitors();
        let (speaker, speaker_error) = split(default_endpoint(eRender));
        let microphone = if is_microphone_denied() { Ok(None) } else { default_endpoint(eCapture) };
        let (microphone, microphone_error) = split(microphone);
        DeviceList {
            monitors: monitors.into_iter().map(|m| m.device).collect(),
            monitors_error,
            speaker,
            microphone,
            speaker_error,
            microphone_error,
        }
    }

    fn open_screen(&self, monitor: &MonitorDevice) -> Result<Box<dyn ScreenCapture>, CaptureError> {
        let found = monitors().0.into_iter().find(|m| m.device == *monitor);
        let found = found.ok_or_else(|| CaptureError("モニターが見つかりません".into()))?;
        Ok(Box::new(GdiScreen::open(&found)?))
    }

    fn open_speaker(&self, id: &str) -> Result<Box<dyn AudioCapture>, CaptureError> {
        Ok(Box::new(WasapiCapture::open(id, 2, AUDCLNT_STREAMFLAGS_LOOPBACK)?))
    }

    fn open_microphone(&self, id: &str) -> Result<Box<dyn AudioCapture>, CaptureError> {
        Ok(Box::new(WasapiCapture::open(id, 1, 0)?))
    }
}

// ---- 画面

struct Monitor {
    device: MonitorDevice,
    /// `\\.\DISPLAY1` のような、いまの接続での名前
    name: [u16; 32],
}

/// 調べられたモニターと、一部でも調べられなかったときの理由
fn monitors() -> (Vec<Monitor>, Option<String>) {
    unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: monitors() が渡した、呼び出しの間だけ有効な一覧
        let list = unsafe { &mut *(list.0 as *mut Vec<HMONITOR>) };
        list.push(monitor);
        true.into()
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    let list = LPARAM(&raw mut handles as isize);
    let is_whole = unsafe { EnumDisplayMonitors(None, None, Some(collect), list) }.as_bool();
    let count = handles.len();
    let found: Vec<Monitor> = handles.into_iter().filter_map(monitor_of).collect();
    let error = (!is_whole || found.len() < count).then(|| "モニターを調べられません".to_string());
    (found, error)
}

static MONITOR_IDS: Mutex<MonitorIds> = Mutex::new(MonitorIds::new());

fn monitor_of(handle: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    unsafe { GetMonitorInfoW(handle, (&raw mut info).cast()) }.ok().ok()?;
    let mut display = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
    let name = PCWSTR(info.szDevice.as_ptr());
    let found = unsafe { EnumDisplayDevicesW(name, 0, &mut display, EDD_GET_DEVICE_INTERFACE_NAME) };
    let text = |chars: &[u16]| String::from_utf16_lossy(chars).trim_end_matches('\0').to_string();
    let id = if found.as_bool() { text(&display.DeviceID) } else { String::new() };
    let area = info.monitorInfo.rcMonitor;
    Some(Monitor {
        device: MonitorDevice {
            id: MONITOR_IDS.lock().unwrap_or_else(PoisonError::into_inner).identify(
                id,
                &text(&info.szDevice),
                Instant::now(),
            )?,
            name: text(&info.szDevice),
            width: (area.right - area.left).unsigned_abs(),
            height: (area.bottom - area.top).unsigned_abs(),
        },
        name: info.szDevice,
    })
}

struct GdiScreen {
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    bits: *const u8,
    width: u32,
    height: u32,
    last: Option<Arc<Vec<u8>>>,
}

// SAFETY: 同時に 1 つのスレッドからしか使わない。GDI のオブジェクトは、スレッドに結び付かない
unsafe impl Send for GdiScreen {}

impl GdiScreen {
    fn open(monitor: &Monitor) -> Result<Self, CaptureError> {
        let (width, height) = (monitor.device.width, monitor.device.height);
        let error = || CaptureError("画面を取り込む準備ができません".into());
        unsafe {
            let screen = CreateDCW(PCWSTR(monitor.name.as_ptr()), PCWSTR(monitor.name.as_ptr()), None, None);
            if screen.is_invalid() {
                return Err(error());
            }
            let memory = CreateCompatibleDC(Some(screen));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    // 負の値は、上の行から並べる指定
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0 as _,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0);
            let Ok(bitmap) = bitmap else {
                let _ = DeleteDC(memory);
                let _ = DeleteDC(screen);
                return Err(error());
            };
            let before = SelectObject(memory, bitmap.into());
            Ok(Self { screen, memory, bitmap, before, bits: bits.cast(), width, height, last: None })
        }
    }
}

impl ScreenCapture for GdiScreen {
    fn grab(&mut self) -> Result<FrameUpdate, CaptureError> {
        let (width, height) = (self.width as i32, self.height as i32);
        let copied = unsafe {
            // CAPTUREBLT は、半透明のウィンドウも含める指定
            let copied = BitBlt(self.memory, 0, 0, width, height, Some(self.screen), 0, 0, SRCCOPY | CAPTUREBLT);
            let _ = GdiFlush();
            copied
        };
        copied.map_err(failed("画面を取り込めません"))?;
        // SAFETY: CreateDIBSection が確保した、幅 × 高さ × 4 バイトの領域。self が残っている間は有効
        let pixels =
            unsafe { std::slice::from_raw_parts(self.bits, self.width as usize * self.height as usize * 4) };
        if self.last.as_ref().is_some_and(|last| last.as_slice() == pixels) {
            return Ok(FrameUpdate::Unchanged);
        }
        let pixels = Arc::new(pixels.to_vec());
        self.last = Some(pixels.clone());
        Ok(FrameUpdate::New(Frame { width: self.width, height: self.height, pixels }))
    }
}

impl Drop for GdiScreen {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.memory, self.before);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.memory);
            let _ = DeleteDC(self.screen);
        }
    }
}

// ---- 音

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    init_com();
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// 機器が無いときだけ None。音のサービスの停止など、調べられなかったときはエラーにする
fn default_endpoint(flow: EDataFlow) -> Result<Option<String>, CaptureError> {
    let find = || unsafe { enumerator()?.GetDefaultAudioEndpoint(flow, eConsole)?.GetId() };
    match find() {
        Ok(id) => Ok(Some(take_text(id))),
        Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
        Err(e) => Err(failed("音の機器を調べられません")(e)),
    }
}

fn split(found: Result<Option<String>, CaptureError>) -> (Option<String>, Option<String>) {
    match found {
        Ok(id) => (id, None),
        Err(e) => (None, Some(e.0)),
    }
}

/// Windows の設定で、デスクトップアプリのマイクの使用が許可されていないか。PC 全体の設定も見る。
fn is_microphone_denied() -> bool {
    let root = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
    let keys = [root.to_string(), format!(r"{root}\NonPackaged")];
    let places = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().flat_map(|hive| keys.iter().map(move |k| (hive, k)));
    places.into_iter().any(|(hive, key)| {
        let mut value = [0u16; 16];
        let mut size = size_of_val(&value) as u32;
        let result = unsafe {
            RegGetValueW(
                hive,
                &HSTRING::from(key.as_str()),
                w!("Value"),
                RRF_RT_REG_SZ,
                None,
                Some(value.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        result == ERROR_SUCCESS && String::from_utf16_lossy(&value).starts_with("Deny")
    })
}

/// 48 kHz、16 ビットの形。
pub fn pcm_format(channels: u16) -> WAVEFORMATEX {
    let block = channels * 2;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: channels,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * u32::from(block),
        nBlockAlign: block,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

struct WasapiCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    channels: u16,
}

// SAFETY: 同時に 1 つのスレッドからしか使わない。WASAPI のオブジェクトは、どのスレッドからも呼べる
unsafe impl Send for WasapiCapture {}

impl WasapiCapture {
    fn open(id: &str, channels: u16, flags: u32) -> Result<Self, CaptureError> {
        let open = || unsafe {
            let device = enumerator()?.GetDevice(&HSTRING::from(id))?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            // 機器の形が違っても、48 kHz・16 ビットに変換して受け取る
            let flags = flags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, AUDIO_BUFFER, 0, &pcm_format(channels), None)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self { client, capture, channels })
        };
        open().map_err(failed("録音を始められません"))
    }

    fn read_packets(&mut self) -> windows::core::Result<Vec<AudioChunk>> {
        let mut chunks = Vec::new();
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags, mut position) = (std::ptr::null_mut(), 0, 0, 0);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut position))?;
                let count = frames as usize * usize::from(self.channels);
                let samples = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    vec![0; count]
                } else {
                    // SAFETY: GetBuffer が返した、frames 個ぶんの 16 ビットのサンプル
                    std::slice::from_raw_parts(data.cast::<i16>(), count).to_vec()
                };
                self.capture.ReleaseBuffer(frames)?;
                let length_ms = i64::from(frames) * 1_000 / i64::from(SAMPLE_RATE);
                let at_elapsed_ms = if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
                    counter_ms() - length_ms
                } else {
                    (position / 10_000) as i64
                };
                if count > 0 {
                    chunks.push(AudioChunk { at_elapsed_ms, samples });
                }
            }
        }
        Ok(chunks)
    }
}

impl AudioCapture for WasapiCapture {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn read(&mut self) -> Result<Vec<AudioChunk>, CaptureError> {
        init_com();
        self.read_packets().map_err(failed("録音を続けられません"))
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

