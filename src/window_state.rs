//! 主窗口位置：首次启动居中，之后记住上次关闭时的位置。
//!
//! cpui 的 `Options::position` 只接受逻辑像素，Windows 的窗口矩形是物理像素；
//! 这里按窗口 DPI 做一次换算，避免 125% / 150% 缩放下越开越偏。

/// 首次启动时放在主屏中央（逻辑像素）。
#[cfg(windows)]
pub(crate) fn default_position(width: f32, height: f32) -> Option<(f32, f32)> {
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    unsafe {
        let screen_w = GetSystemMetrics(SM_CXSCREEN) as f32;
        let screen_h = GetSystemMetrics(SM_CYSCREEN) as f32;
        if screen_w <= 0.0 || screen_h <= 0.0 {
            return None;
        }
        let dpi = GetDpiForSystem();
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        let x = (screen_w - width * scale) / 2.0 / scale;
        let y = (screen_h - height * scale) / 2.0 / scale;
        Some((x.max(0.0), y.max(0.0)))
    }
}

#[cfg(not(windows))]
pub(crate) fn default_position(_width: f32, _height: f32) -> Option<(f32, f32)> {
    None
}

/// 当前主窗口左上角，逻辑像素。关闭窗口时调用，失败返回 None。
#[cfg(windows)]
pub(crate) fn current_position() -> Option<(f32, f32)> {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
        IsWindowVisible,
    };

    unsafe extern "system" fn cb(hwnd: HWND, l: LPARAM) -> BOOL {
        let pid = unsafe { GetCurrentProcessId() };
        let mut win_pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut win_pid) };
        if win_pid != pid || unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        // 只认主窗口标题，别把工具提示 / 子窗口当成主窗口。
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return 1;
        }
        let mut title = vec![0u16; len as usize + 1];
        let got = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
        if got <= 0 || String::from_utf16_lossy(&title[..got as usize]) != "RustQQ" {
            return 1;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return 1;
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w < 400 || h < 300 {
            return 1;
        }
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        let out = unsafe { &mut *(l as *mut Option<(f32, f32)>) };
        *out = Some((rect.left as f32 / scale, rect.top as f32 / scale));
        0
    }

    let mut out: Option<(f32, f32)> = None;
    unsafe { EnumWindows(Some(cb), &mut out as *mut _ as LPARAM) };
    out
}

#[cfg(not(windows))]
pub(crate) fn current_position() -> Option<(f32, f32)> {
    None
}
