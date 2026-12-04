//! 截图主流程：截取所有显示器 → 显示遮罩窗口 → 前端选区和批注
use std::sync::atomic::Ordering;

use serde::Serialize;
use tauri::{
    AppHandle, Emitter, EventTarget, Manager, PhysicalPosition, PhysicalSize, WebviewUrl,
    WebviewWindowBuilder,
};
use tokio::sync::oneshot;

use crate::cli::CaptureReply;
use crate::state::AppState;
use crate::win32::{self, Rect};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WinRect {
    pub rect: Rect,
    pub children: Vec<Rect>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// shot:// 协议里的原始 RGBA 数据
    pub key: String,
    /// 窗口矩形，相对本显示器左上角的物理像素
    pub windows: Vec<WinRect>,
}

pub struct CaptureSession {
    pub id: u64,
    pub monitors: Vec<MonitorInfo>,
    /// 光标所在的显示器
    pub focus: usize,
    /// 光标位置（相对 focus 显示器，物理像素）
    pub cursor: (i32, i32),
    /// shot（截图）| record（选择录屏区域）| cli（命令行截图）
    pub mode: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureView {
    session: u64,
    mode: String,
    monitor: MonitorInfo,
    focus: bool,
    cursor: Option<(i32, i32)>,
}

impl CaptureSession {
    pub fn for_overlay(&self, index: usize) -> Option<CaptureView> {
        Some(CaptureView {
            session: self.id,
            mode: self.mode.clone(),
            monitor: self.monitors.get(index)?.clone(),
            focus: self.focus == index,
            cursor: (self.focus == index).then_some(self.cursor),
        })
    }
}

pub struct ActiveCapture {
    pub view: CaptureSession,
    pub ending: bool,
    cli_reply: Option<oneshot::Sender<CaptureReply>>,
}

pub fn overlay_label(i: usize) -> String {
    format!("overlay-{i}")
}

pub fn is_active(app: &AppHandle) -> bool {
    let st = app.state::<AppState>();
    let active = st.capture.lock().unwrap().is_some()
        || st.scroll.lock().unwrap().is_some()
        || st.record.lock().unwrap().is_some()
        || st.record_transition.try_lock().is_err();
    active
}

/// 从快捷键或托盘触发；在后台线程执行，避免阻塞事件循环
pub fn start(app: &AppHandle, delay_ms: u64) {
    start_with_mode(app, delay_ms, "shot");
}

pub fn start_with_mode(app: &AppHandle, delay_ms: u64, mode: &'static str) {
    start_capture(app, delay_ms, mode, None);
}

pub fn start_cli(app: &AppHandle, reply: oneshot::Sender<CaptureReply>) -> Option<u64> {
    start_capture(app, 0, "cli", Some(reply))
}

fn start_capture(
    app: &AppHandle,
    delay_ms: u64,
    mode: &'static str,
    mut reply: Option<oneshot::Sender<CaptureReply>>,
) -> Option<u64> {
    let st = app.state::<AppState>();
    let already_starting = st.capture_starting.swap(true, Ordering::AcqRel);
    if already_starting || is_active(app) {
        if !already_starting {
            st.capture_starting.store(false, Ordering::Release);
        }
        if let Some(reply) = reply {
            let _ = reply.send(CaptureReply::Failed("正在截图、长截图或录屏，请先结束当前操作".into()));
        }
        return None;
    }
    let id = st.next_id();
    let app = app.clone();
    std::thread::spawn(move || {
        if delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        }
        if let Err(e) = start_inner(&app, id, mode, &mut reply) {
            eprintln!("capture failed: {e:?}");
            let message = format!("无法开始截图: {e}");
            if let Some(reply) = reply {
                let _ = reply.send(CaptureReply::Failed(message));
            } else {
                end_session(&app, id, CaptureReply::Failed(message));
            }
        }
        app.state::<AppState>().capture_starting.store(false, Ordering::Release);
    });
    Some(id)
}

struct Geo {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
}

fn start_inner(
    app: &AppHandle,
    id: u64,
    mode: &str,
    reply: &mut Option<oneshot::Sender<CaptureReply>>,
) -> anyhow::Result<()> {
    let st = app.state::<AppState>();
    let monitors = xcap::Monitor::all()?;
    anyhow::ensure!(!monitors.is_empty(), "找不到可用的显示器");
    let (cx, cy) = win32::cursor_pos();
    let wins = win32::enum_windows();

    let mut infos = Vec::new();
    let mut geos = Vec::new();
    let mut screenshots = Vec::with_capacity(monitors.len());
    let mut focus = 0;
    let mut cursor = (0, 0);
    for (i, m) in monitors.iter().enumerate() {
        let (x, y) = (m.x()?, m.y()?);
        let img = m.capture_image()?;
        // 截图尺寸以实际图像为准
        let (w, h) = (img.width(), img.height());
        let key = format!("cap/{id}/{i}");
        screenshots.push((key.clone(), img.into_raw()));

        let mon = Rect {
            x,
            y,
            w: w as i32,
            h: h as i32,
        };
        if cx >= x && cx < x + w as i32 && cy >= y && cy < y + h as i32 {
            focus = i;
            cursor = (cx - x, cy - y);
        }
        let rel = |r: &Rect| Rect {
            x: r.x - x,
            y: r.y - y,
            w: r.w,
            h: r.h,
        };
        let windows = wins
            .iter()
            .filter(|wi| wi.rect.intersects(&mon))
            .map(|wi| WinRect {
                rect: rel(&wi.rect),
                children: wi
                    .children
                    .iter()
                    .filter(|c| c.intersects(&mon))
                    .map(rel)
                    .collect(),
            })
            .collect();
        infos.push(MonitorInfo {
            x,
            y,
            width: w,
            height: h,
            key,
            windows,
        });
        geos.push(Geo { x, y, w, h });
    }

    // 新遮罩查询会话前，先完成窗口的位置和尺寸设置。
    ensure_overlays(app, &geos)?;
    let mut active = st.capture.lock().unwrap();
    if reply.as_ref().is_some_and(oneshot::Sender::is_closed) {
        return Ok(());
    }
    for (key, pixels) in screenshots {
        st.put_blob(key, "application/octet-stream", pixels);
    }
    let capture = active.insert(ActiveCapture {
        view: CaptureSession {
            id,
            monitors: infos,
            focus,
            cursor,
            mode: mode.to_string(),
        },
        ending: false,
        cli_reply: reply.take(),
    });
    for (index, _) in geos.iter().enumerate() {
        if let Some(view) = capture.view.for_overlay(index) {
            app.emit_to(EventTarget::webview_window(overlay_label(index)), "capture:begin", view)?;
        }
    }
    Ok(())
}

/// 每个显示器一个遮罩窗口，创建后常驻隐藏，下次截图直接复用
fn ensure_overlays(app: &AppHandle, geos: &[Geo]) -> anyhow::Result<()> {
    let st = app.state::<AppState>();
    let _guard = st.capture_overlays.lock().unwrap();
    for (i, g) in geos.iter().enumerate() {
        let label = overlay_label(i);
        let win = match app.get_webview_window(&label) {
            Some(w) => w,
            None => WebviewWindowBuilder::new(app, &label, WebviewUrl::App("index.html#capture".into()))
                .title("ScreenshotOverlay")
                .decorations(false)
                .resizable(false)
                .skip_taskbar(true)
                .always_on_top(true)
                .shadow(false)
                .visible(false)
                .focused(false)
                .build()?,
        };
        win.set_position(PhysicalPosition::new(g.x, g.y))?;
        win.set_size(PhysicalSize::new(g.w, g.h))?;
    }
    // 显示器数量变少时，关掉多余的遮罩窗口
    let mut i = geos.len();
    while let Some(w) = app.get_webview_window(&overlay_label(i)) {
        let _ = w.destroy();
        i += 1;
    }
    Ok(())
}

/// 启动时预先创建遮罩窗口，第一次截图也能很快弹出
pub fn prewarm(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let geos: Vec<Geo> = xcap::Monitor::all()
            .unwrap_or_default()
            .iter()
            .filter_map(|m| {
                Some(Geo {
                    x: m.x().ok()?,
                    y: m.y().ok()?,
                    w: m.width().ok()?,
                    h: m.height().ok()?,
                })
            })
            .collect();
        let _ = ensure_overlays(&app, &geos);
    });
}

/// 结束截图：隐藏所有遮罩、释放截图数据
pub fn end(app: &AppHandle) -> bool {
    finish(app, None, CaptureReply::Cancelled)
}

pub(crate) fn end_session(app: &AppHandle, id: u64, reply: CaptureReply) -> bool {
    finish(app, Some(id), reply)
}

fn finish(app: &AppHandle, expected_id: Option<u64>, reply: CaptureReply) -> bool {
    let st = app.state::<AppState>();
    let (id, sender) = {
        let mut active = st.capture.lock().unwrap();
        let Some(capture) = active.as_mut() else {
            return false;
        };
        if capture.ending
            || expected_id.is_some_and(|id| capture.view.id != id)
            || (matches!(&reply, CaptureReply::Image(_)) && capture.cli_reply.is_none())
        {
            return false;
        }
        capture.ending = true;
        (capture.view.id, capture.cli_reply.take())
    };
    for (label, w) in app.webview_windows() {
        if label.starts_with("overlay-") {
            let _ = w.hide();
            let _ = app.emit_to(EventTarget::webview_window(label), "capture:end", id);
        }
    }
    st.remove_blobs_with_prefix(&format!("cap/{id}/"));
    st.capture.lock().unwrap().take();
    if let Some(sender) = sender {
        let _ = sender.send(reply);
    }
    true
}
