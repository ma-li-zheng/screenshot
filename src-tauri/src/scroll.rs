//! 长截图：在用户滚动（或自动滚动）时持续截取选区，交给 Stitcher 拼接
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder,
};

use crate::state::AppState;
use crate::cli::CaptureReply;
use crate::stitch::{Push, Stitcher};
use crate::{capture, clipboard, win32, windows_mgr};

const MAX_HEIGHT: usize = 30000;
const CAPTURE_INTERVAL: Duration = Duration::from_millis(50);
const AUTO_SCROLL_INTERVAL: Duration = Duration::from_millis(220);
const AUTO_IDLE_TIMEOUT: Duration = Duration::from_millis(1320);
const LOST_FRAMES: u32 = 3;
const RUN: u8 = 0;
const FINISH: u8 = 1;
const CANCEL: u8 = 2;

pub struct ScrollHandle {
    stop: Arc<AtomicU8>,
    auto: Arc<AtomicBool>,
    /// 选区中心（屏幕物理坐标），自动滚动时光标移到这里
    center: (i32, i32),
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    height: usize,
    width: u32,
    preview: Option<String>,
    lost: bool,
    auto: bool,
}

/// rect 为屏幕物理坐标
pub fn start(app: &AppHandle, x: i32, y: i32, w: u32, h: u32, session: u64) -> anyhow::Result<()> {
    let st = app.state::<AppState>();

    let mon = xcap::Monitor::from_point(x + w as i32 / 2, y + h as i32 / 2)?;
    let (mx, my) = (mon.x()?, mon.y()?);
    let (mw, mh) = (mon.width()?, mon.height()?);
    let scale = mon.scale_factor()? as f64;
    // 选区限制在显示器内
    let rx = (x - mx).clamp(0, mw as i32 - 1) as u32;
    let ry = (y - my).clamp(0, mh as i32 - 1) as u32;
    let rw = w.min(mw - rx).max(1);
    let rh = h.min(mh - ry).max(1);

    let stop = Arc::new(AtomicU8::new(RUN));
    let auto = Arc::new(AtomicBool::new(false));
    let probe = (mx + (rx + rw / 2) as i32, my + (ry + rh / 2) as i32);
    {
        let mut active = st.scroll.lock().unwrap();
        if active.is_some() {
            return Ok(());
        }
        *active = Some(ScrollHandle { stop: stop.clone(), auto: auto.clone(), center: probe });
    }
    if !capture::end_session(app, session, CaptureReply::Cancelled) {
        st.scroll.lock().unwrap().take();
        return Ok(());
    }
    let monitor = win32::Rect { x: mx, y: my, w: mw as i32, h: mh as i32 };
    let selection = win32::Rect { x: mx + rx as i32, y: my + ry as i32, w: rw as i32, h: rh as i32 };
    if let Err(e) = show_controls(app, monitor, selection, scale) {
        close_controls(app);
        return Err(e);
    }
    win32::activate_window_at(probe.0, probe.1);

    let app2 = app.clone();
    std::thread::spawn(move || {
        // Monitor 不能跨线程传递，在采集线程里重新获取。
        let result = match xcap::Monitor::from_point(probe.0, probe.1) {
            Ok(mon) => run_loop(&app2, &mon, (rx, ry, rw, rh), &stop, &auto),
            Err(_) => None,
        };
        finish(&app2, result);
    });
    Ok(())
}

fn show_controls(app: &AppHandle, monitor: win32::Rect, selection: win32::Rect, scale: f64) -> anyhow::Result<()> {
    // 选区边框：透明、鼠标穿透、不出现在截图中
    let b = (3.0 * scale).round() as i32;
    let frame = WebviewWindowBuilder::new(app, "scroll-frame", WebviewUrl::App("index.html#scroll-frame".into()))
        .title("ScrollFrame")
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

    // 控制条 + 实时预览：优先放在选区右侧，其次左侧，最后放在选区内
    let cw = (230.0 * scale) as i32;
    let ch = ((selection.h as f64).min(560.0 * scale)).max(300.0 * scale) as i32;
    let gap = (10.0 * scale) as i32;
    let right_x = selection.x + selection.w + gap;
    let left_x = selection.x - gap - cw;
    let cx = if right_x + cw <= monitor.x + monitor.w {
        right_x
    } else if left_x >= monitor.x {
        left_x
    } else {
        selection.x + selection.w - cw - gap
    }.clamp(monitor.x, monitor.x + (monitor.w - cw).max(0));
    let cy = selection.y.min(monitor.y + monitor.h - ch).max(monitor.y);
    let ctrl = WebviewWindowBuilder::new(app, "scroll-ctrl", WebviewUrl::App("index.html#scroll-ctrl".into()))
        .title("长截图")
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .visible(false)
        .build()?;
    ctrl.set_position(PhysicalPosition::new(cx, cy))?;
    ctrl.set_size(PhysicalSize::new(cw as u32, ch as u32))?;
    win32::exclude_from_capture(ctrl.hwnd()?.0 as isize);
    let app = app.clone();
    ctrl.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            stop(&app, true);
        }
    });
    ctrl.show()?;
    Ok(())
}

fn run_loop(
    app: &AppHandle,
    mon: &xcap::Monitor,
    (rx, ry, rw, rh): (u32, u32, u32, u32),
    stop: &AtomicU8,
    auto: &AtomicBool,
) -> Option<image::RgbaImage> {
    let st = app.state::<AppState>();
    let mut stitcher = Stitcher::new();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut dirty = true;
    let mut lost_streak = 0;
    let mut unchanged_since = Instant::now();
    let mut next_wheel = unchanged_since;
    let mut was_auto = false;
    let mut recovering = false;
    let mut preview_seq = 0u64;
    let mut preview_height = 0;

    loop {
        match stop.load(Ordering::Relaxed) {
            FINISH => break,
            CANCEL => return None,
            _ => {}
        }
        let capture_started = Instant::now();
        let sample = mon
            .capture_region(rx, ry, rw, rh)
            .ok()
            .map(|frame| stitcher.push(frame));
        let now = Instant::now();
        let was_lost = lost_streak >= LOST_FRAMES;
        match sample {
            Some(Push::Moved | Push::Earlier) => {
                lost_streak = 0;
                unchanged_since = now;
            }
            Some(Push::Same) => lost_streak = 0,
            Some(Push::Lost) => {
                lost_streak = (lost_streak + 1).min(LOST_FRAMES);
                unchanged_since = now;
            }
            None => unchanged_since = now,
        }
        let lost = lost_streak >= LOST_FRAMES;
        let height = stitcher.height();
        if height >= MAX_HEIGHT {
            break;
        }
        dirty |= lost != was_lost || height != preview_height;

        let mut is_auto = auto.load(Ordering::Relaxed);
        if is_auto != was_auto {
            next_wheel = now;
            unchanged_since = now;
            recovering = false;
            dirty = true;
        }
        if is_auto && now >= next_wheel {
            if recovering {
                auto.store(false, Ordering::Relaxed);
                is_auto = false;
                dirty = true;
            } else if matches!(sample, Some(Push::Moved | Push::Earlier | Push::Same)) {
                if now.duration_since(unchanged_since) >= AUTO_IDLE_TIMEOUT {
                    break;
                }
                win32::wheel(-120);
                next_wheel = Instant::now() + AUTO_SCROLL_INTERVAL;
            } else if lost && matches!(sample, Some(Push::Lost)) {
                // 先等滚动动画结束。持续失配时只回滚一格，避免反复来回滚动。
                win32::wheel(120);
                next_wheel = Instant::now() + AUTO_SCROLL_INTERVAL;
                recovering = true;
            }
        }
        was_auto = is_auto;

        if dirty && last_emit.elapsed() >= Duration::from_millis(300) {
            dirty = false;
            last_emit = Instant::now();
            // 只在高度变化时编码预览，并且只取最近约 3 屏。
            let tail = if height != preview_height {
                stitcher.tail(rh as usize * 3)
            } else {
                None
            };
            let preview = tail.and_then(|img| {
                let tw = 200u32.min(img.width());
                let th = ((img.height() as u64 * tw as u64) / img.width() as u64).max(1) as u32;
                let thumb = image::imageops::thumbnail(&img, tw, th);
                let png = clipboard::encode_png(&thumb).ok()?;
                preview_seq += 1;
                let key = format!("scroll/preview/{preview_seq}");
                st.remove_blobs_with_prefix("scroll/preview/");
                st.put_blob(&key, "image/png", png);
                preview_height = height;
                Some(key)
            });
            let _ = app.emit(
                "scroll:progress",
                Progress {
                    height,
                    width: rw,
                    preview,
                    lost,
                    auto: is_auto,
                },
            );
        }
        std::thread::sleep(CAPTURE_INTERVAL.saturating_sub(capture_started.elapsed()));
    }
    eprintln!("[scroll] finished, height = {}", stitcher.height());
    stitcher.result()
}

fn close_controls(app: &AppHandle) {
    let st = app.state::<AppState>();
    st.remove_blobs_with_prefix("scroll/preview/");
    for label in ["scroll-frame", "scroll-ctrl"] {
        if let Some(w) = app.get_webview_window(label) {
            let _ = w.destroy();
        }
    }
    st.scroll.lock().unwrap().take();
}

fn finish(app: &AppHandle, result: Option<image::RgbaImage>) {
    close_controls(app);
    if let Some(img) = result {
        if let Ok(png) = clipboard::encode_png(&img) {
            if let Err(e) = windows_mgr::open_image_window(app, png, "image") {
                eprintln!("open long image failed: {e:?}");
            }
        }
    }
}

pub fn set_auto(app: &AppHandle, on: bool) {
    let st = app.state::<AppState>();
    let guard = st.scroll.lock().unwrap();
    eprintln!("[scroll] auto = {on}");
    if let Some(h) = guard.as_ref() {
        if on {
            win32::set_cursor_pos(h.center.0, h.center.1);
            win32::activate_window_at(h.center.0, h.center.1);
        }
        h.auto.store(on, Ordering::Relaxed);
    }
}

pub fn stop(app: &AppHandle, cancel: bool) {
    let st = app.state::<AppState>();
    let guard = st.scroll.lock().unwrap();
    eprintln!("[scroll] stop cancel = {cancel}");
    if let Some(h) = guard.as_ref() {
        let _ = h.stop.compare_exchange(RUN, if cancel { CANCEL } else { FINISH }, Ordering::Relaxed, Ordering::Relaxed);
    }
}
