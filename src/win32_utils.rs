use std::iter::once;
use std::mem::size_of;
use std::path::PathBuf;
use windows::Win32::Foundation::{
    COLORREF, CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, HWND, RECT,
};
use windows::Win32::Graphics::Gdi::{
    CLR_INVALID, GetDC, GetMonitorInfoW, GetPixel, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, ReleaseDC,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongW,
    GetWindowRect, MONITORINFOF_PRIMARY, WS_DLGFRAME, WS_EX_TOOLWINDOW, WS_EX_WINDOWEDGE,
    WS_THICKFRAME,
};
use windows::core::{PCWSTR, w};

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(once(0)).collect()
}

pub fn wide_string(text: &[u16]) -> String {
    let end = text.iter().position(|ch| *ch == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

pub const fn colorref(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF((red as u32) | ((green as u32) << 8) | ((blue as u32) << 16))
}

pub fn parse_color(value: &str) -> Option<COLORREF> {
    let text = value.trim().trim_start_matches('#');
    if text.len() != 6 || !text.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let red = u8::from_str_radix(&text[0..2], 16).ok()?;
    let green = u8::from_str_radix(&text[2..4], 16).ok()?;
    let blue = u8::from_str_radix(&text[4..6], 16).ok()?;
    Some(colorref(red, green, blue))
}

pub fn scale(value: i32, dpi: u32) -> i32 {
    ((value as i64) * (dpi as i64) / 96) as i32
}

pub fn sample_screen_color(x: i32, y: i32, fallback: COLORREF) -> COLORREF {
    unsafe {
        let dc = GetDC(None);
        if dc.0.is_null() {
            return fallback;
        }
        let color = GetPixel(dc, x, y);
        let _ = ReleaseDC(None, dc);
        if color.0 == CLR_INVALID {
            fallback
        } else {
            color
        }
    }
}

pub fn is_process_running(process_names: &[String]) -> bool {
    if process_names.is_empty() {
        return false;
    }

    unsafe {
        let snapshot = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            Ok(snapshot) => snapshot,
            Err(_) => return false,
        };

        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;

        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let executable = wide_string(&entry.szExeFile).to_ascii_lowercase();
                if process_names.iter().any(|name| name == &executable) {
                    found = true;
                    break;
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }

        let _ = CloseHandle(snapshot);
        found
    }
}

fn window_class_name(hwnd: HWND) -> String {
    unsafe {
        let mut class_name = [0_u16; 256];
        let length = GetClassNameW(hwnd, &mut class_name);
        if length <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&class_name[..length as usize])
    }
}

fn rect_covers(rect: &RECT, monitor: &RECT) -> bool {
    rect.left <= monitor.left + 1
        && rect.top <= monitor.top + 1
        && rect.right >= monitor.right - 1
        && rect.bottom >= monitor.bottom - 1
}

pub fn is_fullscreen_app_active(own_hwnd: HWND) -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_BUSY
                || state == QUNS_RUNNING_D3D_FULL_SCREEN
                || state == QUNS_PRESENTATION_MODE
            {
                return true;
            }
        }

        let foreground = GetForegroundWindow();
        if foreground.0.is_null() || foreground == own_hwnd {
            return false;
        }

        let class_name = window_class_name(foreground);
        if matches!(
            class_name.as_str(),
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
        ) {
            return false;
        }

        let mut window_rect = RECT::default();
        if GetWindowRect(foreground, &mut window_rect).is_err() {
            return false;
        }

        let monitor = MonitorFromWindow(foreground, MONITOR_DEFAULTTONEAREST);
        let mut monitor_info = MONITORINFO::default();
        monitor_info.cbSize = size_of::<MONITORINFO>() as u32;
        if !GetMonitorInfoW(monitor, &mut monitor_info).as_bool() {
            return false;
        }
        if monitor_info.dwFlags & MONITORINFOF_PRIMARY == 0 {
            return false;
        }

        let style = GetWindowLongW(foreground, GWL_STYLE) as u32;
        let extended_style = GetWindowLongW(foreground, GWL_EXSTYLE) as u32;
        let has_window_frame = style & (WS_DLGFRAME.0 | WS_THICKFRAME.0) != 0;
        let has_window_edge = extended_style & (WS_EX_WINDOWEDGE.0 | WS_EX_TOOLWINDOW.0) != 0;
        if has_window_frame || has_window_edge {
            return false;
        }

        rect_covers(&window_rect, &monitor_info.rcMonitor)
    }
}

pub fn taskbar_rect() -> Option<(HWND, RECT)> {
    unsafe {
        let taskbar = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).ok()?;
        let mut rect = RECT::default();
        GetWindowRect(taskbar, &mut rect).ok()?;
        Some((taskbar, rect))
    }
}

pub fn try_acquire_single_instance() -> Result<HANDLE, String> {
    unsafe {
        let handle = CreateMutexW(None, true, w!("Local\\AntigravityTaskbarUsageWidget"))
            .map_err(|error| format!("failed to create single-instance mutex: {error}"))?;

        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return Err("another instance is already running".to_string());
        }

        Ok(handle)
    }
}

fn open_run_key(sam: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<HKEY> {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            None,
            sam,
            &mut key,
        ) == ERROR_SUCCESS
        {
            Some(key)
        } else {
            None
        }
    }
}

pub fn start_with_windows_enabled() -> bool {
    let Some(key) = open_run_key(KEY_QUERY_VALUE) else {
        return false;
    };

    unsafe {
        let mut value_type = REG_VALUE_TYPE::default();
        let mut size = 0_u32;
        let result = RegQueryValueExW(
            key,
            w!("AntigravityTaskbarUsage"),
            None,
            Some(&mut value_type),
            None,
            Some(&mut size),
        );
        let _ = RegCloseKey(key);
        result == ERROR_SUCCESS && value_type == REG_SZ
    }
}

pub fn set_start_with_windows(enabled: bool) -> Result<(), String> {
    let Some(key) = open_run_key(KEY_SET_VALUE) else {
        return Err("failed to open the current-user Run registry key".to_string());
    };

    unsafe {
        let result = if enabled {
            let executable = std::env::current_exe()
                .unwrap_or_else(|_| PathBuf::from("AntigravityTaskbarUsage.exe"));
            let command = format!("\"{}\"", executable.display());
            let wide_command = wide(&command);
            let bytes = std::slice::from_raw_parts(
                wide_command.as_ptr() as *const u8,
                wide_command.len() * size_of::<u16>(),
            );
            RegSetValueExW(
                key,
                w!("AntigravityTaskbarUsage"),
                None,
                REG_SZ,
                Some(bytes),
            )
        } else {
            RegDeleteValueW(key, w!("AntigravityTaskbarUsage"))
        };
        let _ = RegCloseKey(key);

        if enabled && result != ERROR_SUCCESS {
            Err(format!(
                "failed to update startup registration: win32 {}",
                result.0
            ))
        } else {
            Ok(())
        }
    }
}
