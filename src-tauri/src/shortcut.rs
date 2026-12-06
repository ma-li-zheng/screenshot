use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::state::AppState;
use crate::settings::Settings;
use crate::{capture, windows_mgr};

pub fn plugin() -> TauriPlugin<Wry> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, sc, ev| {
            if ev.state != ShortcutState::Pressed {
                return;
            }
            let (cap, pin, rec, annotation) = {
                let st = app.state::<AppState>();
                let s = st.settings.lock().unwrap();
                (
                    s.hotkey_capture.parse::<Shortcut>().ok(),
                    s.hotkey_pin.parse::<Shortcut>().ok(),
                    s.hotkey_record.parse::<Shortcut>().ok(),
                    s.hotkey_record_annotation.parse::<Shortcut>().ok(),
                )
            };
            if cap.as_ref() == Some(sc) {
                capture::start(app, 0);
            } else if pin.as_ref() == Some(sc) {
                windows_mgr::pin_from_clipboard(app);
            } else if rec.as_ref() == Some(sc) {
                // 再按一次停止录制
                crate::record::toggle(app, 0);
            } else if annotation.as_ref() == Some(sc) {
                let app = app.clone();
                std::thread::spawn(move || {
                    if let Err(e) = crate::record::open_controls(&app, true) {
                        eprintln!("[record] toggle annotation failed: {e:?}");
                    }
                });
            }
        })
        .build()
}

fn hotkeys(s: &Settings) -> [(&'static str, &str); 4] {
    [
        ("截图", &s.hotkey_capture),
        ("贴图", &s.hotkey_pin),
        ("录屏", &s.hotkey_record),
        ("录屏批注", &s.hotkey_record_annotation),
    ]
}

pub fn validate(s: &Settings) -> Result<(), String> {
    let mut used = Vec::new();
    for (label, key) in hotkeys(s) {
        if key.trim().is_empty() {
            continue;
        }
        let shortcut = key.parse::<Shortcut>().map_err(|_| format!("{label}快捷键 {key} 格式不正确"))?;
        if let Some((other, _)) = used.iter().find(|(_, saved)| *saved == shortcut) {
            return Err(format!("{label}和{other}不能使用同一个快捷键 {key}"));
        }
        used.push((label, shortcut));
    }
    Ok(())
}

/// 按当前设置重新注册快捷键，返回失败信息
pub fn apply(app: &AppHandle) -> Vec<String> {
    let registered = {
        let st = app.state::<AppState>();
        let s = st.settings.lock().unwrap();
        hotkeys(&s).map(|(name, key)| (name, key.to_owned()))
    };
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    let mut errors = Vec::new();
    for (name, key) in registered {
        if key.trim().is_empty() {
            continue;
        }
        match key.parse::<Shortcut>() {
            Ok(s) => {
                if gs.register(s).is_err() {
                    errors.push(format!("{name}快捷键 {key} 注册失败，可能已被其他软件占用"));
                }
            }
            Err(_) => errors.push(format!("{name}快捷键 {key} 格式不正确")),
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_duplicate_hotkeys_and_allows_disabling() {
        let mut settings = Settings::default();
        settings.hotkey_pin = settings.hotkey_capture.clone();
        assert!(validate(&settings).unwrap_err().contains("同一个快捷键"));
        settings.hotkey_pin.clear();
        assert!(validate(&settings).is_ok());
        settings.hotkey_record = "Ctrl+NotAKey".to_string();
        assert!(validate(&settings).unwrap_err().contains("格式不正确"));
    }

    #[test]
    fn annotation_hotkey_defaults_for_old_settings_and_checks_conflicts() {
        let mut settings: Settings = serde_json::from_str(r#"{"hotkeyRecord":"Ctrl+R"}"#).unwrap();
        assert_eq!(settings.hotkey_record, "Ctrl+R");
        assert_eq!(settings.hotkey_record_annotation, "Alt+Shift+B");
        assert!(validate(&settings).is_ok());
        settings.hotkey_record_annotation = "Ctrl+R".into();
        assert!(validate(&settings).unwrap_err().contains("录屏批注"));
        settings.hotkey_record_annotation.clear();
        assert!(validate(&settings).is_ok());
    }
}
