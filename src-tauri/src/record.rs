//! 录屏：Windows Graphics Capture 采集选区画面，WASAPI 采集系统声音和麦克风，
//! 支持使用 Media Foundation 编码 MP4，也可以直接生成 GIF。
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context as _};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, EventTarget, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::encoder::{
    AudioSettingsBuilder, ContainerSettingsBuilder, VideoEncoder, VideoSettingsBuilder, VideoSettingsSubType,
};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings, MinimumUpdateIntervalSettings,
    SecondaryWindowSettings, Settings,
};

use crate::capture;
use crate::cli::CaptureReply;
use crate::record_gif::{self, GifRecording};
use crate::record_readback::Readback;
use crate::state::AppState;
use crate::win32::{self, Rect};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
/// 100 纳秒为单位的时钟
const TICKS: i64 = 10_000_000;

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RecordFormat {
    #[default]
    Mp4,
    Gif,
}

enum RecordingEncoder {
    Mp4(VideoEncoder),
    Gif(GifRecording),
}

fn centiseconds(ticks: i64) -> u64 {
    ((ticks + TICKS / 200) / (TICKS / 100)) as u64
}

/// 录制用的时钟：扣除暂停时间
struct Clock {
    start: Instant,
    paused_total: Duration,
    paused_at: Option<Instant>,
}

impl Clock {
    fn active(&self) -> Duration {
        let now = Instant::now();
        let paused = self.paused_total + self.paused_at.map(|p| now - p).unwrap_or_default();
        (now - self.start).saturating_sub(paused)
    }
    fn ticks(&self) -> i64 {
        (self.active().as_nanos() / 100) as i64
    }
}

#[derive(Default)]
struct FrameQueue {
    readback: Option<Readback>,
    end: Option<i64>,
}

struct Shared {
    stop: AtomicBool,
    paused: AtomicBool,
    mute_sys: AtomicBool,
    mute_mic: AtomicBool,
    clock: Mutex<Clock>,
    encoder: Mutex<Option<RecordingEncoder>>,
    format: RecordFormat,
    frames: Mutex<FrameQueue>,
    frame_ready: Condvar,
    frame_interval: i64,
    /// 选区（相对显示器的物理像素）
    region: (u32, u32, u32, u32),
    error: Mutex<Option<String>>,
}

impl Shared {
    fn encode_frame(&self, pixels: &[u8], ts: i64) -> anyhow::Result<()> {
        let (_, _, width, height) = self.region;
        match self.encoder.lock().unwrap().as_mut() {
            Some(RecordingEncoder::Mp4(enc)) => enc.send_frame_buffer(pixels, ts).context("视频编码失败"),
            Some(RecordingEncoder::Gif(enc)) => enc.add_frame(pixels, width, height, centiseconds(ts)).context("GIF 编码失败"),
            None => Ok(()),
        }
    }

    fn fail(&self, message: String) {
        self.error.lock().unwrap().get_or_insert(message);
        self.stop.store(true, Ordering::Relaxed);
    }

    fn set_paused(&self, paused: bool) {
        let mut clock = self.clock.lock().unwrap();
        match (paused, clock.paused_at) {
            (true, None) => clock.paused_at = Some(Instant::now()),
            (false, Some(p)) => {
                clock.paused_total += p.elapsed();
                clock.paused_at = None;
            }
            _ => {}
        }
        self.paused.store(paused, Ordering::Relaxed);
    }
}

struct Recorder {
    shared: Arc<Shared>,
    last_queued: Option<i64>,
}

impl GraphicsCaptureApiHandler for Recorder {
    type Flags = Arc<Shared>;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        let buffer = Readback::new(&ctx.device, ctx.device_context, ctx.flags.region)?;
        ctx.flags.frames.lock().unwrap().readback = Some(buffer);
        Ok(Self {
            shared: ctx.flags,
            last_queued: None,
        })
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, control: InternalCaptureControl) -> Result<(), Self::Error> {
        let sh = &self.shared;
        if sh.stop.load(Ordering::Relaxed) {
            control.stop();
            return Ok(());
        }
        if sh.paused.load(Ordering::Relaxed) {
            return Ok(());
        }
        let ts = sh.clock.lock().unwrap().ticks();
        if self.last_queued.is_some_and(|last| ts - last < sh.frame_interval * 9 / 10) {
            return Ok(());
        }
        // Windows 只有一个待归还的采集帧。读回线程正忙时直接跳帧。
        let Ok(mut queue) = sh.frames.try_lock() else { return Ok(()) };
        if queue.readback.as_mut().is_some_and(|buffer| buffer.queue(frame, ts)) {
            self.last_queued = Some(ts);
            sh.frame_ready.notify_one();
        }
        Ok(())
    }
}

fn write_frames(sh: &Shared) -> anyhow::Result<()> {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};

    // Give the annotation window and input handling priority when encoding falls behind.
    unsafe { let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL); }
    let mp4 = sh.format == RecordFormat::Mp4;
    let mut pixels = Vec::new();
    let mut last_pixels = Vec::new();
    let mut last_ts = None;
    let mut draining_since = None;
    loop {
        let mut queue = sh.frames.lock().unwrap();
        // 只有 MP4 的 BGRA 缓冲区要求从下往上排列。
        if let Some(buffer) = &mut queue.readback {
            if let Some(ts) = buffer.read_ready(&mut pixels, mp4)? {
                drop(queue);
                if last_ts.is_none_or(|last| ts > last) {
                    sh.encode_frame(&pixels, ts)?;
                    if mp4 {
                        std::mem::swap(&mut pixels, &mut last_pixels);
                    }
                    last_ts = Some(ts);
                }
                continue;
            }
        }

        let pending = queue.readback.as_ref().is_some_and(Readback::has_pending);
        if let Some(end) = queue.end {
            if !pending {
                drop(queue);
                if mp4 && last_ts.is_some_and(|ts| end - ts >= sh.frame_interval) {
                    sh.encode_frame(&last_pixels, end)?;
                }
                return Ok(());
            }
            if draining_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2) {
                return Err(anyhow!("等待显存中的最后几帧超时"));
            }
        }

        // 静止画面没有新帧时，MP4 沿用上一帧，GIF 通过帧延时保持画面。
        if mp4 && !pending && !sh.paused.load(Ordering::Relaxed) && !sh.stop.load(Ordering::Relaxed) {
            let ts = sh.clock.lock().unwrap().ticks();
            if last_ts.is_some_and(|last| ts - last > TICKS / 2) {
                drop(queue);
                sh.encode_frame(&last_pixels, ts)?;
                last_ts = Some(ts);
                continue;
            }
        }
        let delay = if pending { Duration::from_millis(2) } else { Duration::from_millis(100) };
        drop(sh.frame_ready.wait_timeout(queue, delay).unwrap());
    }
}

/// 一路音频输入：独立线程采集，写入共享缓冲（48kHz 立体声 f32）
fn spawn_audio(shared: Arc<Shared>, loopback: bool, buf: Arc<Mutex<VecDeque<f32>>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        if let Err(e) = audio_loop(&shared, loopback, &buf) {
            eprintln!("[record] audio ({}) failed: {e:?}", if loopback { "system" } else { "mic" });
        }
    })
}

fn audio_loop(shared: &Shared, loopback: bool, buf: &Mutex<VecDeque<f32>>) -> anyhow::Result<()> {
    use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};
    let _ = wasapi::initialize_mta();
    let e = |e: wasapi::WasapiError| anyhow!("{e}");
    let enumerator = DeviceEnumerator::new().map_err(e)?;
    // 系统声音 = 对默认播放设备做回环采集
    let device = enumerator
        .get_default_device(if loopback { &Direction::Render } else { &Direction::Capture })
        .map_err(e)?;
    let mut client = device.get_iaudioclient().map_err(e)?;
    let format = WaveFormat::new(32, 32, &SampleType::Float, SAMPLE_RATE as usize, CHANNELS, None);
    let mode = StreamMode::PollingShared {
        autoconvert: true,
        buffer_duration_hns: 2_000_000,
    };
    client.initialize_client(&format, &Direction::Capture, &mode).map_err(e)?;
    let capture = client.get_audiocaptureclient().map_err(e)?;
    client.start_stream().map_err(e)?;
    let mut raw: VecDeque<u8> = VecDeque::new();
    while !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(10));
        while let Some(n) = capture.get_next_packet_size().map_err(e)? {
            if n == 0 {
                break;
            }
            capture.read_from_device_to_deque(&mut raw).map_err(e)?;
        }
        let mut out = buf.lock().unwrap();
        while raw.len() >= 4 {
            let b = [raw[0], raw[1], raw[2], raw[3]];
            raw.drain(..4);
            out.push_back(f32::from_le_bytes(b));
        }
        // 最多积压 1 秒
        let max = SAMPLE_RATE as usize * CHANNELS;
        if out.len() > max {
            let extra = out.len() - max;
            out.drain(..extra);
        }
    }
    let _ = client.stop_stream();
    Ok(())
}

type AudioBuf = Arc<Mutex<VecDeque<f32>>>;

/// 按录制时钟持续输出混音后的 16 位 PCM；没有声音时补静音，保证音画同步
fn spawn_mixer(shared: Arc<Shared>, sys: Option<AudioBuf>, mic: Option<AudioBuf>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let take = |src: &Option<AudioBuf>, n: usize, mute: bool| -> Vec<f32> {
            let mut v = vec![0f32; n];
            if let Some(b) = src {
                let mut b = b.lock().unwrap();
                let k = n.min(b.len());
                for (i, s) in b.drain(..k).enumerate() {
                    if !mute {
                        v[i] = s;
                    }
                }
            }
            v
        };
        let mut sent: u64 = 0;
        while !shared.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            if shared.paused.load(Ordering::Relaxed) {
                // 暂停期间的声音丢弃
                for b in [&sys, &mic].into_iter().flatten() {
                    b.lock().unwrap().clear();
                }
                continue;
            }
            let target = (shared.clock.lock().unwrap().active().as_secs_f64() * SAMPLE_RATE as f64) as u64;
            if target <= sent {
                continue;
            }
            let n = (target - sent) as usize * CHANNELS;
            let a = take(&sys, n, shared.mute_sys.load(Ordering::Relaxed));
            let b = take(&mic, n, shared.mute_mic.load(Ordering::Relaxed));
            let mut pcm = Vec::with_capacity(n * 2);
            for i in 0..n {
                let s = ((a[i] + b[i]).clamp(-1.0, 1.0) * 32767.0) as i16;
                pcm.extend_from_slice(&s.to_le_bytes());
            }
            if let Some(RecordingEncoder::Mp4(enc)) = shared.encoder.lock().unwrap().as_mut() {
                let _ = enc.send_audio_buffer(&pcm, 0);
            }
            sent = target;
        }
    })
}

fn hmonitor_at(x: i32, y: i32) -> *mut std::ffi::c_void {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST).0 }
}

/// 录制参数
struct PipelineConfig {
    /// 选区中心（屏幕物理坐标），用来确定显示器
    center: (i32, i32),
    /// 选区（相对显示器的物理像素）
    region: (u32, u32, u32, u32),
    fps: u32,
    bitrate: u32,
    cursor: bool,
    has_sys: bool,
    has_mic: bool,
    format: RecordFormat,
    path: PathBuf,
}

/// 采集 + 编码 + 音频线程，不涉及界面窗口
struct Pipeline {
    shared: Arc<Shared>,
    control: Option<CaptureControl<Recorder, Box<dyn std::error::Error + Send + Sync>>>,
    threads: Vec<JoinHandle<()>>,
}

impl Pipeline {
    fn start(cfg: &PipelineConfig) -> anyhow::Result<Self> {
        let (_, _, rw, rh) = cfg.region;
        let encoder = match cfg.format {
            RecordFormat::Gif => RecordingEncoder::Gif(GifRecording::new(&cfg.path, rw, rh)?),
            RecordFormat::Mp4 => RecordingEncoder::Mp4(
                VideoEncoder::new(
                    VideoSettingsBuilder::new(rw, rh)
                        .sub_type(VideoSettingsSubType::H264)
                        .frame_rate(cfg.fps)
                        .bitrate(cfg.bitrate),
                    AudioSettingsBuilder::default()
                        .sample_rate(SAMPLE_RATE)
                        .channel_count(CHANNELS as u32)
                        .bit_per_sample(16)
                        .disabled(!(cfg.has_sys || cfg.has_mic)),
                    ContainerSettingsBuilder::default(),
                    &cfg.path,
                )
                .map_err(|e| anyhow!("无法创建视频文件：{e}"))?,
            ),
        };

        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            mute_sys: AtomicBool::new(false),
            mute_mic: AtomicBool::new(false),
            clock: Mutex::new(Clock {
                start: Instant::now(),
                paused_total: Duration::ZERO,
                paused_at: None,
            }),
            encoder: Mutex::new(Some(encoder)),
            format: cfg.format,
            frames: Mutex::new(FrameQueue::default()),
            frame_ready: Condvar::new(),
            frame_interval: TICKS / cfg.fps as i64,
            region: cfg.region,
            error: Mutex::new(None),
        });

        let monitor = Monitor::from_raw_hmonitor(hmonitor_at(cfg.center.0, cfg.center.1));
        let cursor = if cfg.cursor {
            CursorCaptureSettings::WithCursor
        } else {
            CursorCaptureSettings::WithoutCursor
        };
        let interval = Duration::from_millis(1000 / cfg.fps as u64);
        let make = |border: DrawBorderSettings| {
            Settings::new(
                monitor,
                cursor,
                border,
                SecondaryWindowSettings::Default,
                MinimumUpdateIntervalSettings::Custom(interval),
                DirtyRegionSettings::Default,
                ColorFormat::Bgra8,
                shared.clone(),
            )
        };
        // Win10 不支持去掉系统黄框时退回默认
        let control = match Recorder::start_free_threaded(make(DrawBorderSettings::WithoutBorder)) {
            Ok(c) => c,
            Err(_) => Recorder::start_free_threaded(make(DrawBorderSettings::Default))
                .map_err(|e| anyhow!("无法开始录制：{e}"))?,
        };

        let sh = shared.clone();
        let mut threads = vec![std::thread::spawn(move || {
            if let Err(e) = write_frames(&sh) {
                sh.fail(format!("{e:#}"));
            }
        })];
        let sys_buf = cfg.has_sys.then(|| Arc::new(Mutex::new(VecDeque::new())));
        let mic_buf = cfg.has_mic.then(|| Arc::new(Mutex::new(VecDeque::new())));
        if let Some(b) = &sys_buf {
            threads.push(spawn_audio(shared.clone(), true, b.clone()));
        }
        if let Some(b) = &mic_buf {
            threads.push(spawn_audio(shared.clone(), false, b.clone()));
        }
        if cfg.has_sys || cfg.has_mic {
            threads.push(spawn_mixer(shared.clone(), sys_buf, mic_buf));
        }
        Ok(Self {
            shared,
            control: Some(control),
            threads,
        })
    }

    /// 停止采集并写完文件
    fn finish(mut self, path: &std::path::Path, cancel: bool) -> anyhow::Result<()> {
        self.shared.stop.store(true, Ordering::Relaxed);
        let end = self.shared.clock.lock().unwrap().ticks();
        if let Some(c) = self.control.take() {
            if let Err(e) = c.stop() {
                self.shared.fail(format!("停止采集失败：{e}"));
            }
        }
        self.shared.frames.lock().unwrap().end = Some(end);
        self.shared.frame_ready.notify_one();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        let encoder = self.shared.encoder.lock().unwrap().take();
        match encoder {
            Some(RecordingEncoder::Mp4(enc)) => {
                let result = enc.finish().map_err(|e| anyhow!("视频保存失败：{e}"));
                if cancel {
                    let _ = std::fs::remove_file(path);
                }
                result?;
            }
            Some(RecordingEncoder::Gif(enc)) if !cancel => {
                if let Some(error) = self.shared.error.lock().unwrap().take() {
                    return Err(anyhow!(error));
                }
                enc.finish(path, centiseconds(end)).context("GIF 保存失败")?;
            }
            _ => {}
        }
        if !cancel {
            if let Some(error) = self.shared.error.lock().unwrap().take() {
                return Err(anyhow!(error));
            }
        }
        Ok(())
    }
}

pub struct RecordHandle {
    pipeline: Pipeline,
    path: PathBuf,
    has_sys: bool,
    has_mic: bool,
    area: RecordingArea,
}

#[derive(Clone, Copy)]
struct RecordingArea {
    monitor: Rect,
    selection: Rect,
    scale: f64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordStatus {
    recording: bool,
    format: Option<RecordFormat>,
    paused: bool,
    seconds: f64,
    has_sys: bool,
    has_mic: bool,
    mute_sys: bool,
    mute_mic: bool,
    error: Option<String>,
}

pub fn is_recording(app: &AppHandle) -> bool {
    app.state::<AppState>().record.lock().unwrap().is_some()
}

/// 开始录制。rect 为屏幕物理坐标
pub fn start(
    app: &AppHandle,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    format: RecordFormat,
    session: Option<u64>,
) -> anyhow::Result<()> {
    let st = app.state::<AppState>();
    let Ok(_transition) = st.record_transition.try_lock() else {
        return Ok(());
    };
    if is_recording(app) {
        return Ok(());
    }
    let ended = match session {
        Some(id) => capture::end_session(app, id, CaptureReply::Cancelled),
        None => capture::end(app),
    };
    if !ended {
        return Ok(());
    }
    let s = st.settings.lock().unwrap().clone();
    let is_video = format == RecordFormat::Mp4;
    let background = is_video && s.record_background;

    let mon = xcap::Monitor::from_point(x + w as i32 / 2, y + h as i32 / 2)?;
    let (mx, my, mw, mh) = (mon.x()?, mon.y()?, mon.width()?, mon.height()?);
    let min_size = if is_video { 2 } else { 1 };
    let rx = (x - mx).clamp(0, (mw as i32 - min_size).max(0)) as u32;
    let ry = (y - my).clamp(0, (mh as i32 - min_size).max(0)) as u32;
    let (rw, rh) = (w.min(mw - rx), h.min(mh - ry));
    let (rw, rh) = if is_video {
        // H.264 要求宽高为偶数
        ((rw & !1).max(2), (rh & !1).max(2))
    } else {
        (rw.max(1), rh.max(1))
    };

    let fps = if is_video { s.record_fps.clamp(5, 60) } else { record_gif::FPS };
    let factor = if s.record_quality == "high" { 0.16 } else { 0.08 };
    let bitrate = ((rw as f64 * rh as f64 * fps as f64 * factor) as u32).clamp(1_500_000, 40_000_000);

    let dir = PathBuf::from(&s.save_dir);
    std::fs::create_dir_all(&dir).with_context(|| format!("无法创建保存目录 {}", dir.display()))?;
    let now = chrono::Local::now();
    let ext = if is_video { "mp4" } else { "gif" };
    let stem = format!("Recording_{}", now.format("%Y%m%d_%H%M%S_%3f"));
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut suffix = 2;
    while path.try_exists()? {
        path = dir.join(format!("{stem}_{suffix}.{ext}"));
        suffix += 1;
    }
    let cfg = PipelineConfig {
        center: (x + w as i32 / 2, y + h as i32 / 2),
        region: (rx, ry, rw, rh),
        fps,
        bitrate,
        cursor: s.record_cursor,
        has_sys: is_video && s.record_system_audio,
        has_mic: is_video && s.record_mic,
        format,
        path: path.clone(),
    };

    let area = RecordingArea {
        monitor: Rect { x: mx, y: my, w: mw as i32, h: mh as i32 },
        selection: Rect { x: mx + rx as i32, y: my + ry as i32, w: rw as i32, h: rh as i32 },
        scale: mon.scale_factor()? as f64,
    };
    if !background {
        show_controls(app, area).inspect_err(|_| close_controls(app))?;
    }
    let pipeline = Pipeline::start(&cfg).inspect_err(|_| close_controls(app))?;
    *st.record.lock().unwrap() = Some(RecordHandle {
        pipeline,
        path,
        has_sys: cfg.has_sys,
        has_mic: cfg.has_mic,
        area,
    });
    crate::tray::refresh(app);
    Ok(())
}

fn show_controls(app: &AppHandle, area: RecordingArea) -> anyhow::Result<()> {
    let RecordingArea { monitor, selection, scale } = area;
    let b = (3.0 * scale).round() as i32;
    let frame = WebviewWindowBuilder::new(app, "record-frame", WebviewUrl::App("index.html#record-frame".into()))
        .title("RecordFrame")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        .focused(false)
        .visible(false)
        .build()?;
    frame.set_position(PhysicalPosition::new(selection.x - b, selection.y - b))?;
    frame.set_size(PhysicalSize::new((selection.w + 2 * b) as u32, (selection.h + 2 * b) as u32))?;
    frame.set_ignore_cursor_events(true)?;
    win32::exclude_from_capture(frame.hwnd()?.0 as isize);
    frame.show()?;

    // 批注窗口由显示器采集，边框与控制条单独排除。
    let annotation = WebviewWindowBuilder::new(app, "record-annotation", WebviewUrl::App("index.html#record-annotation".into()))
        .title("屏幕批注")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        .focused(false)
        .visible(false)
        .disable_drag_drop_handler()
        .build()?;
    annotation.set_position(PhysicalPosition::new(selection.x, selection.y))?;
    annotation.set_size(PhysicalSize::new(selection.w as u32, selection.h as u32))?;
    annotation.set_ignore_cursor_events(true)?;
    annotation.show()?;

    let (cw, ch) = ((420.0 * scale) as i32, (48.0 * scale) as i32);
    let expanded_h = (128.0 * scale) as i32;
    let gap = (8.0 * scale) as i32;
    let cx = (selection.x + selection.w / 2 - cw / 2)
        .clamp(monitor.x, monitor.x + (monitor.w - cw).max(0));
    let below = selection.y + selection.h + gap;
    let above = selection.y - gap - expanded_h;
    let cy = if below + expanded_h <= monitor.y + monitor.h {
        below
    } else if above >= monitor.y {
        above
    } else {
        selection.y + selection.h - expanded_h - gap
    }
    .clamp(monitor.y, monitor.y + (monitor.h - expanded_h).max(0));
    let ctrl = WebviewWindowBuilder::new(app, "record-ctrl", WebviewUrl::App("index.html#record-ctrl".into()))
        .title("录屏")
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .visible(false)
        .owner(&annotation)?
        .build()?;
    ctrl.set_position(PhysicalPosition::new(cx, cy))?;
    ctrl.set_size(PhysicalSize::new(cw as u32, ch as u32))?;
    win32::exclude_from_capture(ctrl.hwnd()?.0 as isize);
    ctrl.show()?;

    Ok(())
}

#[derive(Default)]
pub(crate) enum AnnotationHotkey {
    #[default]
    Loading,
    PendingToggle,
    Ready,
}

impl AnnotationHotkey {
    /// 偶数次按键抵消，奇数次等批注层装好监听再切换。
    fn request_toggle(&mut self) -> bool {
        *self = match self {
            Self::Loading => Self::PendingToggle,
            Self::PendingToggle => Self::Loading,
            Self::Ready => return true,
        };
        false
    }

    pub(crate) fn mark_ready(&mut self) -> bool {
        matches!(std::mem::replace(self, Self::Ready), Self::PendingToggle)
    }
}

/// 从托盘聚焦控制条，或用全局快捷键切换批注。
pub fn open_controls(app: &AppHandle, toggle_annotation: bool) -> anyhow::Result<()> {
    let st = app.state::<AppState>();
    let Ok(_transition) = st.record_transition.try_lock() else {
        return Ok(());
    };
    let area = st.record.lock().unwrap().as_ref().map(|h| h.area);
    if let Some(area) = area {
        if app.get_webview_window("record-ctrl").is_none() || app.get_webview_window("record-annotation").is_none() {
            close_controls(app);
            show_controls(app, area).inspect_err(|_| close_controls(app))?;
        }
        if toggle_annotation {
            if st.record_annotation_hotkey.lock().unwrap().request_toggle() {
                app.emit_to(
                    EventTarget::webview_window("record-annotation"),
                    "record-annotation-action",
                    serde_json::json!({ "kind": "toggle" }),
                )?;
            }
        } else if let Some(ctrl) = app.get_webview_window("record-ctrl") {
            ctrl.set_focus()?;
        }
    }
    Ok(())
}

fn close_controls(app: &AppHandle) {
    for label in ["record-ctrl", "record-annotation", "record-frame"] {
        if let Some(w) = app.get_webview_window(label) {
            let _ = w.destroy();
        }
    }
    *app.state::<AppState>().record_annotation_hotkey.lock().unwrap() = AnnotationHotkey::default();
}

pub fn status(app: &AppHandle) -> RecordStatus {
    let st = app.state::<AppState>();
    let guard = st.record.lock().unwrap();
    match guard.as_ref() {
        Some(h) => {
            let sh = &h.pipeline.shared;
            RecordStatus {
                recording: true,
                format: Some(sh.format),
                paused: sh.paused.load(Ordering::Relaxed),
                seconds: sh.clock.lock().unwrap().active().as_secs_f64(),
                has_sys: h.has_sys,
                has_mic: h.has_mic,
                mute_sys: sh.mute_sys.load(Ordering::Relaxed),
                mute_mic: sh.mute_mic.load(Ordering::Relaxed),
                error: sh.error.lock().unwrap().clone(),
            }
        }
        None => RecordStatus {
            recording: false,
            format: None,
            paused: false,
            seconds: 0.0,
            has_sys: false,
            has_mic: false,
            mute_sys: false,
            mute_mic: false,
            error: None,
        },
    }
}

pub fn set_paused(app: &AppHandle, paused: bool) {
    let st = app.state::<AppState>();
    let guard = st.record.lock().unwrap();
    if let Some(h) = guard.as_ref() {
        h.pipeline.shared.set_paused(paused);
    }
}

pub fn set_mute(app: &AppHandle, source: &str, mute: bool) {
    let st = app.state::<AppState>();
    let guard = st.record.lock().unwrap();
    if let Some(h) = guard.as_ref() {
        let sh = &h.pipeline.shared;
        let flag = if source == "mic" { &sh.mute_mic } else { &sh.mute_sys };
        flag.store(mute, Ordering::Relaxed);
    }
}

/// 停止录制，丢弃文件或完成保存
fn stop(app: &AppHandle, cancel: bool) -> anyhow::Result<()> {
    let st = app.state::<AppState>();
    let Ok(_transition) = st.record_transition.try_lock() else {
        return Ok(());
    };
    let Some(h) = st.record.lock().unwrap().take() else {
        return Ok(());
    };
    let saved = h.pipeline.finish(&h.path, cancel);
    close_controls(app);
    crate::tray::refresh(app);
    saved?;
    if !cancel {
        if let Err(e) = crate::windows_mgr::open_recording_window(app, &h.path) {
            eprintln!("[record] open result failed: {e:?}");
        }
    }
    Ok(())
}

/// 用于托盘和快捷键：正在录制就停止，否则开始选区录制
pub fn toggle(app: &AppHandle, delay_ms: u64) {
    if is_recording(app) {
        let app = app.clone();
        std::thread::spawn(move || finish(&app, false));
    } else {
        capture::start_with_mode(app, delay_ms, "record");
    }
}

pub fn finish(app: &AppHandle, cancel: bool) {
    let result = stop(app, cancel);
    if cancel {
        return;
    }
    if let Err(e) = result {
        use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
        app.dialog()
            .message(format!("{e:#}"))
            .title("录屏")
            .kind(MessageDialogKind::Error)
            .show(|_| {});
    }
    let _ = app.emit("record:stopped", ());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivers_shortcut_once_when_annotation_listener_becomes_ready() {
        let mut hotkey = AnnotationHotkey::default();
        assert!(!hotkey.request_toggle());
        assert!(hotkey.mark_ready());
        assert!(!hotkey.mark_ready());
        assert!(hotkey.request_toggle());

        let mut hotkey = AnnotationHotkey::default();
        assert!(!hotkey.request_toggle());
        assert!(!hotkey.request_toggle());
        assert!(!hotkey.mark_ready());
    }

    /// 在交互式桌面验证 Windows Graphics Capture 的 GIF 输出及暂停计时。
    #[test]
    #[ignore]
    fn records_gif_with_pause() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recording.gif");
        let pipeline = Pipeline::start(&PipelineConfig {
            center: (64, 48),
            region: (0, 0, 129, 97),
            fps: record_gif::FPS,
            bitrate: 0,
            cursor: false,
            has_sys: false,
            has_mic: false,
            format: RecordFormat::Gif,
            path: path.clone(),
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(650));
        pipeline.shared.set_paused(true);
        let paused_at = pipeline.shared.clock.lock().unwrap().ticks();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(pipeline.shared.clock.lock().unwrap().ticks(), paused_at);
        pipeline.shared.set_paused(false);
        std::thread::sleep(Duration::from_millis(450));
        let elapsed = centiseconds(pipeline.shared.clock.lock().unwrap().ticks());
        pipeline.finish(&path, false).unwrap();

        let gif = gif::DecodeOptions::new().read_info(std::fs::File::open(path).unwrap()).unwrap();
        assert_eq!((gif.width(), gif.height()), (129, 97));
        let delay: u64 = gif.into_iter().map(|frame| u64::from(frame.unwrap().delay)).sum();
        assert!(delay.abs_diff(elapsed) <= 2, "GIF {delay} cs, 录制 {elapsed} cs");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// 真实录制主显示器左上角约 3 秒（含系统声音），中间暂停 1 秒：
    /// cargo test --lib record -- --ignored --nocapture
    #[test]
    #[ignore]
    fn records_mp4_with_audio() {
        let path = std::env::temp_dir().join("screenshot_record_test.mp4");
        let _ = std::fs::remove_file(&path);
        let cfg = PipelineConfig {
            center: (100, 100),
            region: (0, 0, 640, 360),
            fps: 30,
            bitrate: 2_000_000,
            cursor: true,
            has_sys: true,
            has_mic: false,
            format: RecordFormat::Mp4,
            path: path.clone(),
        };
        let p = Pipeline::start(&cfg).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        p.shared.set_paused(true);
        std::thread::sleep(Duration::from_millis(1000));
        p.shared.set_paused(false);
        std::thread::sleep(Duration::from_millis(1500));
        let err = p.shared.error.lock().unwrap().clone();
        p.finish(&path, false).unwrap();
        assert!(err.is_none(), "{err:?}");
        let size = std::fs::metadata(&path).unwrap().len();
        println!("saved {} ({} KB)", path.display(), size / 1024);
        assert!(size > 10_000);
    }
}
