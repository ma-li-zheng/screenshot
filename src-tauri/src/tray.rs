use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

use crate::state::AppState;
use crate::{capture, windows_mgr};

const TRAY_ID: &str = "main";
const IDLE_TOOLTIP: &str = "Screenshot 截图";

fn build_menu(app: &AppHandle, recording: bool) -> tauri::Result<Menu<tauri::Wry>> {
    let (cap, pin, rec, annotation) = {
        let st = app.state::<AppState>();
        let s = st.settings.lock().unwrap();
        (
            s.hotkey_capture.clone(),
            s.hotkey_pin.clone(),
            s.hotkey_record.clone(),
            s.hotkey_record_annotation.clone(),
        )
    };
    let rec_text = if recording {
        format!("停止录屏\t{rec}")
    } else {
        format!("录屏\t{rec}")
    };
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "capture", format!("截图\t{cap}"), true, None::<&str>)?,
            &MenuItem::with_id(app, "pin", format!("贴剪贴板图片\t{pin}"), true, None::<&str>)?,
            &MenuItem::with_id(app, "record", rec_text, true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "settings", "设置", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?,
        ],
    )?;
    if recording {
        let text = if annotation.is_empty() { "录屏批注工具".to_owned() } else { format!("录屏批注工具\t{annotation}") };
        menu.insert(&MenuItem::with_id(app, "record-controls", text, true, None::<&str>)?, 3)?;
    }
    Ok(menu)
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let menu = build_menu(app, false)?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(app.default_window_icon().unwrap().clone())
        .tooltip(IDLE_TOOLTIP)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id.as_ref() {
            // 等托盘菜单完全消失后再截图
            "capture" => capture::start(app, 200),
            "pin" => windows_mgr::pin_from_clipboard(app),
            "record" => crate::record::toggle(app, 200),
            "record-controls" => {
                let app = app.clone();
                std::thread::spawn(move || {
                    if let Err(e) = crate::record::open_controls(&app, false) {
                        eprintln!("[record] open annotation controls failed: {e:?}");
                    }
                });
            }
            "settings" => windows_mgr::open_settings(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                capture::start(tray.app_handle(), 0);
            }
        })
        .build(app)?;
    Ok(())
}

/// 刷新快捷键提示和录制状态
pub fn refresh(app: &AppHandle) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let recording = crate::record::is_recording(app);
        if let Ok(menu) = build_menu(app, recording) {
            let _ = tray.set_menu(Some(menu));
        }
        let tooltip = if recording { "Screenshot 正在录屏" } else { IDLE_TOOLTIP };
        let _ = tray.set_tooltip(Some(tooltip));
    }
}
