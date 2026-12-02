//! OpenQQ-rs 安装 / 卸载程序（单文件，无外部依赖）
//!
//! 为什么不用 Inno Setup / MSI：本程序把 settings.json 写在 exe 旁边，
//! 装到 Program Files 会因 UAC 虚拟化导致「保存设置失败」。所以默认装到
//! %LOCALAPPDATA%\Programs\OpenQQ-rs —— 当前用户可写，不需要管理员权限。
//!
//! 用法：
//!   openqq-rs-setup.exe                     图形向导安装（默认位置）
//!   openqq-rs-setup.exe --dir D:\Apps\oq    指定安装目录
//!   openqq-rs-setup.exe --silent [--dir ..] 静默安装（无任何弹窗）
//!   openqq-rs-setup.exe --desktop           同时创建桌面快捷方式
//!   openqq-rs-setup.exe --no-launch         装完不自动启动
//!   uninstall.exe [--silent] [--keep-config] 卸载

#![windows_subsystem = "windows"]

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

mod payload {
    include!(concat!(env!("OUT_DIR"), "/payload.rs"));
}

const APP: &str = "OpenQQ-rs";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const REG_SUB: &str = r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\OpenQQ-rs";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MB_YESNO: u32 = 0x4;
const MB_OK: u32 = 0x0;
const MB_ICONQUESTION: u32 = 0x20;
const MB_ICONINFORMATION: u32 = 0x40;
const MB_ICONERROR: u32 = 0x10;
const MB_ICONWARNING: u32 = 0x30;
const IDYES: i32 = 6;

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(hwnd: usize, text: *const u16, caption: *const u16, utype: u32) -> i32;
}

fn msg(text: &str, caption: &str, ty: u32) -> i32 {
    let t: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let c: Vec<u16> = caption.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { MessageBoxW(0, t.as_ptr(), c.as_ptr(), ty) }
}

fn yes(text: &str, caption: &str, ty: u32) -> bool {
    msg(text, caption, ty | MB_YESNO) == IDYES
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |k: &str| args.iter().any(|a| a == k);
    let dir_arg = args.iter().position(|a| a == "--dir").and_then(|i| args.get(i + 1)).cloned();
    let silent = has("--silent");

    // 卸载模式：显式 --uninstall，或自身文件名就是 uninstall.exe（双击卸载器的情况）
    let exe_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let uninstall_mode = has("--uninstall") || exe_name.starts_with("uninstall");

    let result = if uninstall_mode {
        uninstall(silent, has("--keep-config"), dir_arg)
    } else {
        install(silent, has("--desktop"), has("--no-launch"), dir_arg)
    };
    if let Err(e) = result {
        msg(&format!("出错了：\n\n{e}"), APP, MB_OK | MB_ICONERROR);
        std::process::exit(1);
    }
}

fn default_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("Programs").join(APP)
}

fn install(silent: bool, desktop: bool, no_launch: bool, dir_arg: Option<String>) -> Result<(), String> {
    let dir = dir_arg.map(PathBuf::from).unwrap_or_else(default_dir);
    let exe = dir.join("openqq-rs.exe");

    if !silent {
        let ok = yes(
            &format!(
                "{APP} {VERSION}\n\n将安装到：\n{dir}\n\n\
                 安装位置选在当前用户目录下，程序才能正常保存配置（无需管理员权限）。\n\n继续安装吗？",
                dir = dir.display()
            ),
            APP,
            MB_ICONQUESTION,
        );
        if !ok {
            return Ok(());
        }
    }

    // 1) 落文件。已有的 settings.json / plugins.json 不覆盖，升级时保住用户配置。
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败：{e}"))?;
    let mut kept = Vec::new();
    for (rel, bytes) in payload::FILES {
        let path = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        if matches!(*rel, "settings.json" | "plugins.json") && path.exists() {
            kept.push(*rel);
            continue;
        }
        std::fs::write(&path, bytes).map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    }

    // 2) 卸载器 = 自身副本
    let me = std::env::current_exe().map_err(|e| format!("取自身路径失败：{e}"))?;
    std::fs::copy(&me, dir.join("uninstall.exe")).map_err(|e| format!("写入卸载器失败：{e}"))?;

    // 3) 快捷方式
    let start_menu = start_menu_dir().ok_or("找不到开始菜单目录")?;
    std::fs::create_dir_all(&start_menu).ok();
    make_shortcut(&start_menu.join(format!("{APP}.lnk")), &exe, &dir)?;
    if desktop {
        if let Some(dt) = desktop_dir() {
            make_shortcut(&dt.join(format!("{APP}.lnk")), &exe, &dir)?;
        }
    }

    // 4) 控制面板「卸载或更改程序」条目
    let size_kb: usize = payload::FILES.iter().map(|(_, b)| b.len()).sum::<usize>() / 1024;
    write_uninstall_entry(&dir, &exe, size_kb)?;

    // 5) 完成
    if !silent {
        let mut extra = String::new();
        if !kept.is_empty() {
            extra.push_str("\n保留了已有配置：settings.json / plugins.json");
        }
        msg(
            &format!("安装完成。\n\n目录：{}\n开始菜单：已创建「{APP}」{extra}\n\n卸载请用该目录下的 uninstall.exe，或在「应用和功能」里找 {APP}。", dir.display()),
            APP,
            MB_OK | MB_ICONINFORMATION,
        );
    }
    if !no_launch {
        let launch = if silent {
            false
        } else {
            yes(&format!("现在就启动 {APP} 吗？"), APP, MB_ICONQUESTION)
        };
        if launch {
            Command::new(&exe)
                .current_dir(&dir)
                .spawn()
                .map_err(|e| format!("启动失败：{e}"))?;
        }
    }
    Ok(())
}

fn uninstall(silent: bool, keep_config: bool, dir_arg: Option<String>) -> Result<(), String> {
    let dir = match dir_arg {
        Some(d) => PathBuf::from(d),
        None => std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .ok_or("无法确定安装目录")?,
    };

    if !silent
        && !yes(
            &format!("确定要卸载 {APP} 吗？\n\n目录：{}\n", dir.display()),
            APP,
            MB_ICONWARNING,
        )
    {
        return Ok(());
    }

    let has_config = dir.join("settings.json").exists() || dir.join("plugins.json").exists();
    let keep = keep_config || (has_config && !silent && yes("要保留配置文件（settings.json / plugins.json）吗？\n\n保留的话，重新安装后人格、Key、插件规则都还在。", APP, MB_ICONQUESTION));

    // 快捷方式 + 注册表
    if let Some(sm) = start_menu_dir() {
        let _ = std::fs::remove_file(sm.join(format!("{APP}.lnk")));
    }
    if let Some(dt) = desktop_dir() {
        let _ = std::fs::remove_file(dt.join(format!("{APP}.lnk")));
    }
    let _ = ps(&format!("Remove-Item -Path '{REG_SUB}' -Recurse -Force -ErrorAction SilentlyContinue"));

    // 文件：先删载荷，卸载器自己交给 cmd 延时删
    for (rel, _) in payload::FILES {
        if keep && matches!(*rel, "settings.json" | "plugins.json") {
            continue;
        }
        let _ = std::fs::remove_file(dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)));
    }

    let d = dir.display().to_string().replace('\'', "''");
    // 卸载器自己删不掉自己（文件被占用），交给延时脚本：等本进程退出再删。
    // 不用 cmd + ping 那套：部分安全策略会拦 cmd，PowerShell 更稳。
    let cleanup = if keep {
        format!(
            "Start-Sleep -Seconds 3;\
             Remove-Item -LiteralPath (Join-Path '{d}' 'uninstall.exe') -Force -ErrorAction SilentlyContinue;\
             Remove-Item -LiteralPath (Join-Path '{d}' 'native') -Recurse -Force -ErrorAction SilentlyContinue;\
             Remove-Item -LiteralPath '{d}' -Force -ErrorAction SilentlyContinue"
        )
    } else {
        format!(
            "Start-Sleep -Seconds 3;\
             Remove-Item -LiteralPath '{d}' -Recurse -Force -ErrorAction SilentlyContinue"
        )
    };
    ps_detached(&cleanup).map_err(|e| format!("清理失败：{e}"))?;

    if !silent {
        msg(&format!("{APP} 已卸载。"), APP, MB_OK | MB_ICONINFORMATION);
    }
    Ok(())
}

// ---------- 路径 ----------

fn start_menu_dir() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|p| PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs"))
}

fn desktop_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("USERPROFILE") {
        let d = PathBuf::from(p).join("Desktop");
        if d.is_dir() {
            return Some(d);
        }
    }
    // 桌面被 OneDrive 重定向时
    std::env::var("OneDrive").ok().map(|p| PathBuf::from(p).join("Desktop"))
}

// ---------- 快捷方式 / 注册表（借 PowerShell 调 COM，免手写 IShellLink） ----------

fn make_shortcut(lnk: &Path, exe: &Path, workdir: &Path) -> Result<(), String> {
    let q = |p: &Path| p.display().to_string().replace('\'', "''");
    let script = format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut('{}');\
         $s.TargetPath = '{}';\
         $s.WorkingDirectory = '{}';\
         $s.IconLocation = '{},0';\
         $s.Description = '{}';\
         $s.Save()",
        q(lnk),
        q(exe),
        q(workdir),
        q(exe),
        APP
    );
    ps(&script).map_err(|e| format!("创建快捷方式失败：{e}"))
}

fn write_uninstall_entry(dir: &Path, exe: &Path, size_kb: usize) -> Result<(), String> {
    let q = |p: &Path| p.display().to_string().replace('\'', "''");
    let uninstall = dir.join("uninstall.exe");
    let script = format!(
        "$k = '{REG_SUB}'; New-Item -Path $k -Force | Out-Null;\
         Set-ItemProperty $k -Name DisplayName -Value '{APP}';\
         Set-ItemProperty $k -Name DisplayVersion -Value '{VERSION}';\
         Set-ItemProperty $k -Name Publisher -Value 'CAMUNVS';\
         Set-ItemProperty $k -Name DisplayIcon -Value '{},0';\
         Set-ItemProperty $k -Name InstallLocation -Value '{}';\
         Set-ItemProperty $k -Name UninstallString -Value '\"{}\" --uninstall';\
         Set-ItemProperty $k -Name QuietUninstallString -Value '\"{}\" --uninstall --silent';\
         Set-ItemProperty $k -Name EstimatedSize -Value {size_kb} -Type DWord;\
         Set-ItemProperty $k -Name NoModify -Value 1 -Type DWord;\
         Set-ItemProperty $k -Name NoRepair -Value 1 -Type DWord",
        q(exe),
        q(dir),
        q(&uninstall),
        q(&uninstall)
    );
    ps(&script).map_err(|e| format!("写注册表失败：{e}"))
}

/// 用 -EncodedCommand 跑一段 PowerShell：彻底绕开引号与编码转义
fn ps(script: &str) -> Result<(), String> {
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encoded(script),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{}", err.trim()));
    }
    Ok(())
}

/// 同上，但不等待：用于「等本进程退出后再删自己」的收尾脚本
fn ps_detached(script: &str) -> Result<(), String> {
    Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encoded(script),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// UTF-16LE → base64（-EncodedCommand 要求的格式）
fn encoded(script: &str) -> String {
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
