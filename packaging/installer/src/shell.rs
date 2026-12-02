//! 系统集成层：已知文件夹、快捷方式、卸载注册表项。
//!
//! 两处刻意绕开「猜路径」：
//! - 桌面 / 开始菜单走 `SHGetKnownFolderPath`，这样 OneDrive 重定向、把桌面挪到
//!   D 盘、非中文系统这几种情况都能拿到真实位置（v0.1.0 用 `%USERPROFILE%\Desktop`
//!   猜，桌面一被重定向就静默不建快捷方式）。
//! - 快捷方式与注册表走 PowerShell 的 COM 接口，一次进程搞定，避免手写 IShellLink。

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};

use crate::{APP, UNINSTALL_KEY, VERSION};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 桌面目录（跟随系统设置，支持 OneDrive 重定向）
pub fn desktop_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Desktop)
}

/// 开始菜单的「程序」目录
pub fn start_menu_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs)
}

/// 默认安装位置：`%LOCALAPPDATA%\Programs\OpenQQ-rs`
///
/// 装在这里而不是 Program Files，是因为程序把 settings.json 写在 exe 旁边：
/// 系统目录对普通进程只读，UAC 虚拟化会让「保存设置」看起来成功、重启就丢。
pub fn default_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("Programs").join(APP)
}

fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    let mut ptr: *mut u16 = std::ptr::null_mut();
    let hr = unsafe {
        SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut ptr)
    };
    if hr < 0 || ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) });
    unsafe { CoTaskMemFree(ptr as *const core::ffi::c_void) };
    (!s.is_empty()).then(|| PathBuf::from(s))
}

/// 一次 PowerShell 调用做完：开始菜单快捷方式、桌面快捷方式、卸载注册表项。
///
/// 合并不是为了少写代码 —— 每次起 PowerShell 要 200~400ms，分三次就是界面卡一秒。
pub struct Registration<'a> {
    pub dir: &'a Path,
    pub exe: &'a Path,
    pub start_menu: bool,
    pub desktop: bool,
    /// 目录实际占用（KB），写进「应用和功能」里显示的体积
    pub size_kb: u64,
}

pub fn register(r: &Registration<'_>) -> Result<(), String> {
    let q = |p: &Path| p.display().to_string().replace('\'', "''");
    let exe = q(r.exe);
    let dir = q(r.dir);
    let uninstall = q(&r.dir.join("uninstall.exe"));

    let mut s = String::from("$ErrorActionPreference = 'Stop';");
    s.push_str("$sh = New-Object -ComObject WScript.Shell;");

    if r.start_menu {
        let sm = start_menu_dir().ok_or("找不到开始菜单目录")?;
        let _ = std::fs::create_dir_all(&sm);
        push_shortcut(&mut s, &sm.join(format!("{APP}.lnk")), &exe, &dir);
    }
    if r.desktop {
        let dt = desktop_dir().ok_or("找不到桌面目录")?;
        push_shortcut(&mut s, &dt.join(format!("{APP}.lnk")), &exe, &dir);
    }

    s.push_str(&format!(
        "$k = '{UNINSTALL_KEY}'; New-Item -Path $k -Force | Out-Null;\
         Set-ItemProperty $k -Name DisplayName -Value '{APP}';\
         Set-ItemProperty $k -Name DisplayVersion -Value '{VERSION}';\
         Set-ItemProperty $k -Name Publisher -Value 'CAMUNVS';\
         Set-ItemProperty $k -Name DisplayIcon -Value '{exe},0';\
         Set-ItemProperty $k -Name InstallLocation -Value '{dir}';\
         Set-ItemProperty $k -Name UninstallString -Value '\"{uninstall}\" --uninstall';\
         Set-ItemProperty $k -Name QuietUninstallString -Value '\"{uninstall}\" --uninstall --silent';\
         Set-ItemProperty $k -Name EstimatedSize -Value {} -Type DWord;\
         Set-ItemProperty $k -Name NoModify -Value 1 -Type DWord;\
         Set-ItemProperty $k -Name NoRepair -Value 1 -Type DWord;",
        r.size_kb
    ));

    ps(&s).map_err(|e| format!("写入快捷方式 / 卸载信息失败：{e}"))
}

fn push_shortcut(s: &mut String, lnk: &Path, exe: &str, dir: &str) {
    let lnk = lnk.display().to_string().replace('\'', "''");
    s.push_str(&format!(
        "$l = $sh.CreateShortcut('{lnk}');\
         $l.TargetPath = '{exe}';\
         $l.WorkingDirectory = '{dir}';\
         $l.IconLocation = '{exe},0';\
         $l.Description = '{APP}';\
         $l.Save();"
    ));
}

/// 删掉快捷方式与卸载注册表项（不碰用户文件）
pub fn unregister() {    let mut s = String::from("$ErrorActionPreference = 'SilentlyContinue';");
    for lnk in [start_menu_dir(), desktop_dir()].into_iter().flatten() {
        let q = lnk.join(format!("{APP}.lnk")).display().to_string().replace('\'', "''");
        s.push_str(&format!("Remove-Item -LiteralPath '{q}' -Force;"));
    }
    s.push_str(&format!("Remove-Item -Path '{UNINSTALL_KEY}' -Recurse -Force;"));
    let _ = ps(&s);
}

/// 用 `-EncodedCommand` 跑 PowerShell：脚本里的引号、中文、`$` 全不用转义
pub fn ps(script: &str) -> Result<(), String> {
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encode_command(script),
        ])
        // 工作目录必须挪出安装目录：Windows 不允许删除被某进程当作当前目录的文件夹，
        // 否则卸载后总会留下一个空壳
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        return Err(if err.is_empty() {
            format!("PowerShell 退出码 {}", out.status.code().unwrap_or(-1))
        } else {
            err.to_string()
        });
    }
    Ok(())
}

/// 同上，但不等待：用于「等本进程退出后再删自己」
pub fn ps_detached(script: &str) -> Result<(), String> {
    Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encode_command(script),
        ])
        // 同上：留在安装目录里会让目录永远删不掉
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// 等本进程退出后再删自己。
///
/// 不能用 `Start-Sleep` 猜时长：用户可能把「已卸载」的窗口晾在那儿十分钟，
/// 猜短了删不掉、猜长了白等。直接轮询进程是否还在。
///
/// 退出瞬间文件句柄不一定马上释放，所以删之前留一小口缓冲，并且删不掉就重试 ——
/// 否则会留下一个空文件夹在 Program 目录里。
pub fn remove_later(dir: &Path, pid: u32) {
    let q = dir.display().to_string().replace('\'', "''");
    let exe = format!("{q}\\uninstall.exe");
    let script = format!(
        "$target = {pid};\
         while (Get-Process -Id $target -ErrorAction SilentlyContinue) {{ Start-Sleep -Milliseconds 200 }};\
         Start-Sleep -Milliseconds 400;\
         $i = 0;\
         while ($i -lt 25 -and (Test-Path -LiteralPath '{exe}')) {{\
             Remove-Item -LiteralPath '{exe}' -Force -ErrorAction SilentlyContinue;\
             if (Test-Path -LiteralPath '{exe}') {{ Start-Sleep -Milliseconds 200 }};\
             $i++\
         }};\
         $i = 0;\
         while ($i -lt 25 -and (Test-Path -LiteralPath '{q}')) {{\
             Remove-Item -LiteralPath '{q}' -Force -ErrorAction SilentlyContinue;\
             if (Test-Path -LiteralPath '{q}') {{ Start-Sleep -Milliseconds 200 }};\
             $i++\
         }}"
    );
    let _ = ps_detached(&script);
}

fn encode_command(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    base64(&bytes)
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}
