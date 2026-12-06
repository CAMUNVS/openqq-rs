//! 全局启动器：开始菜单应用索引 + 系统热键。
//!
//! 只索引 `.lnk`（开始菜单里基本都是它），启动时交给 ShellExecute，
//! 走的是资源管理器同一套关联，不用自己解析快捷方式目标。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct AppEntry {
    pub name: String,
    pub path: PathBuf,
    /// 开始菜单里的子目录，用来消歧义
    pub group: String,
}

/// 扫开始菜单（全局 + 当前用户），最多往下 5 层。
pub(crate) fn scan_apps() -> Vec<AppEntry> {
    let mut roots = Vec::new();
    if let Ok(p) = std::env::var("ProgramData") {
        roots.push(PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Ok(p) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(p).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    let mut out = Vec::new();
    for root in roots {
        walk(&root, &root, 0, &mut out);
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name) && a.path == b.path);
    out
}

fn walk(root: &Path, dir: &Path, depth: usize, out: &mut Vec<AppEntry>) {
    if depth > 5 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(root, &p, depth + 1, out);
            continue;
        }
        let is_lnk = p
            .extension()
            .map(|x| x.eq_ignore_ascii_case("lnk"))
            .unwrap_or(false);
        if !is_lnk {
            continue;
        }
        let Some(name) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        // 卸载 / 帮助 / 文档这类不是"应用"，别占搜索结果
        let low = name.to_lowercase();
        if low.contains("uninstall") || low.contains("卸载") || low.contains("readme") {
            continue;
        }
        let group = p
            .parent()
            .and_then(|d| d.strip_prefix(root).ok())
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        out.push(AppEntry {
            name,
            path: p,
            group,
        });
    }
}

/// 用系统默认方式打开（快捷方式 / exe / 文档都行）。
///
/// ShellExecute 可能被默认浏览器、杀软或目标程序的 DDE 握手拖住；放到后台线程，
/// UI 帧不等待它返回，启动器就不会出现“点一下卡几秒”的假死。
pub(crate) fn launch(path: &Path) {
    let path = path.to_path_buf();
    std::thread::Builder::new()
        .name("shell-open".into())
        .spawn(move || launch_blocking(&path))
        .ok();
}

fn launch_blocking(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::Com::{
            CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
        };
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        // ShellExecute 可能走 Shell 扩展 / 快捷方式解析，后台线程也补一次 COM 初始化。
        let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        let wide = |s: &std::ffi::OsStr| -> Vec<u16> {
            s.encode_wide().chain(std::iter::once(0)).collect()
        };
        let op = wide(std::ffi::OsStr::new("open"));
        let file = wide(path.as_os_str());
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if hr >= 0 {
            unsafe { CoUninitialize() };
        }
        // ShellExecute 返回值 <= 32 表示失败；移动端/无 shell 环境才会走到这里。
        if rc as isize <= 32 {
            crate::logs::log(format!(
                "[启动器] 打开失败（ShellExecute {}）：{}",
                rc as isize,
                path.display()
            ));
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

/// 注册全局热键（Ctrl+Alt+Space）。按下时置位 flag、唤醒 UI，并把窗口叫到前台。
/// 返回的 flag 由 UI 每帧检查。
#[cfg(windows)]
pub(crate) fn spawn_hotkey(waker: cpui::Waker) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    std::thread::Builder::new()
        .name("hotkey".into())
        .spawn(move || unsafe {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey,
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, GetMessageW, MSG, TranslateMessage, WM_HOTKEY,
            };
            const VK_SPACE: u32 = 0x20;
            let ok = RegisterHotKey(
                std::ptr::null_mut(),
                1,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_SPACE,
            );
            if ok == 0 {
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY {
                    f2.store(true, Ordering::SeqCst);
                    waker.wake();
                    focus_own_window();
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .ok();
    flag
}

#[cfg(not(windows))]
pub(crate) fn spawn_hotkey(_waker: cpui::Waker) -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// 把自己的主窗口提到前台（按当前进程找可见顶层窗口，不依赖标题）。
#[cfg(windows)]
unsafe fn focus_own_window() {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow, ShowWindow,
        SW_RESTORE,
    };
    unsafe extern "system" fn cb(hwnd: HWND, l: LPARAM) -> BOOL {
        let pid = unsafe { GetCurrentProcessId() };
        let mut win_pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut win_pid) };
        if win_pid == pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            unsafe {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
            return 0; // 找到就停
        }
        let _ = l;
        1
    }
    unsafe { EnumWindows(Some(cb), 0) };
}
