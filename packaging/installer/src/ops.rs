//! 安装 / 卸载的实际步骤。
//!
//! 两个原则贯穿全文：
//!
//! 1. **不递归删用户目录。** 安装位置是用户自己选的，卸载时只删我们写进去的
//!    那几个文件（[`BUNDLED`]）和 `native/`，最后再尝试删空目录。v0.1.0 用
//!    `Remove-Item -Recurse` 删整个目录，一旦有人把程序装到 `D:\` 或桌面就是灾难。
//! 2. **覆盖安装保住配置。** `settings.json` / `plugins.json` 已存在就跳过。

use std::path::{Path, PathBuf};

use crate::shell;
use crate::APP;

/// 属于用户配置的文件：覆盖安装时保留，卸载时可以选保留
pub const CONFIG_FILES: &[&str] = &["settings.json", "plugins.json"];

/// 随包分发的文件。卸载只删这些 —— 用户自己放进来的东西一概不碰。
pub const BUNDLED: &[&str] = &[
    "rustqq.exe",
    "qzone-login.exe",
    "LICENSE",
    "NOTICE",
    "README.md",
    "settings.example.json",
    "快速开始.txt",
    "RUNTIME-NOTICE.md",
    "uninstall.exe",
    "bridge-token.txt",
    "bridge.json",
    "agent.json",
];

/// QQ 注入层目录
pub const NATIVE_DIR: &str = "native";
/// 内置 NapCat / SnowLuma 发行包目录
pub const RUNTIME_DIR: &str = "runtime";
/// README 图标等随包资源目录
pub const ASSETS_DIR: &str = "assets";

/// 目录可用性判断
pub enum Check {
    Ok,
    /// 能装，但得让用户知道代价
    Warn(String),
    /// 不该往这儿装
    Deny(String),
}

pub struct InstallOpts<'a> {
    pub start_menu: bool,
    pub desktop: bool,
    /// 卸载器本体。空表示没编出独立卸载器，退化成复制安装器自身。
    pub uninstaller: &'a [u8],
}

pub struct Outcome {
    pub size_kb: u64,
    pub kept_config: bool,
    pub exe: PathBuf,
}

/// 检查目标目录：危险位置拒绝、系统目录警告、不可写拒绝
pub fn check_dir(dir: &Path) -> Check {
    let text = dir.display().to_string();
    if text.trim().is_empty() {
        return Check::Deny("请填写安装位置".into());
    }
    if !dir.is_absolute() {
        return Check::Deny("请填完整路径，例如 D:\\Apps\\RustQQ".into());
    }
    // 磁盘根目录：`D:\` 的 parent() 是 None。别用 components().count()，
    // `D:/` 带斜杠时会被算成 Prefix + RootDir 两段，漏判。
    if dir.parent().is_none() {
        return Check::Deny("不能直接装到磁盘根目录，请新建一个文件夹".into());
    }

    let norm = normalize(dir);
    if let Ok(win) = std::env::var("WINDIR")
        && norm.starts_with(&normalize(Path::new(&win)))
    {
        return Check::Deny("不能装到 Windows 系统目录".into());
    }

    // 用户自己的几个目录：装进去会把文件混在家目录里，卸载器也不敢乱删
    for key in ["USERPROFILE", "LOCALAPPDATA", "APPDATA", "TEMP"] {
        if let Ok(base) = std::env::var(key) {
            let base = PathBuf::from(base);
            let here = normalize(&base);
            let desktop = normalize(&base.join("Desktop"));
            let downloads = normalize(&base.join("Downloads"));
            if norm == here || norm == desktop || norm == downloads {
                return Check::Deny("别直接装到用户目录或桌面本身，请新建一个子文件夹".into());
            }
        }
    }

    for key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(pf) = std::env::var(key)
            && norm.starts_with(&normalize(Path::new(&pf)))
        {
            return Check::Warn(
                "Program Files 下普通进程没有写权限，安装后「保存设置」会失败（或被 UAC 重定向）。\
                 建议用默认位置。"
                    .into(),
            );
        }
    }

    if let Err(e) = writable(dir) {
        return Check::Deny(e);
    }

    // 目录里已经有别的东西、但不像本程序：给个提醒，不阻止
    if dir.is_dir() {
        let ours = dir.join("rustqq.exe").exists() || dir.join("uninstall.exe").exists();
        let occupied = std::fs::read_dir(dir)
            .map(|rd| rd.flatten().any(|_| true))
            .unwrap_or(false);
        if occupied && !ours {
            return Check::Warn("这个文件夹不是空的，里面已有的文件不会被覆盖，但会和程序混在一起。".into());
        }
    }

    Check::Ok
}

/// 安装。`progress` 拿到 0~1 的比例和当前动作描述。
pub fn install(
    dir: &Path,
    files: &[(&str, &[u8])],
    opts: &InstallOpts<'_>,
    progress: &mut dyn FnMut(f32, &str),
) -> Result<Outcome, String> {
    if let Check::Deny(msg) = check_dir(dir) {
        return Err(msg);
    }

    progress(0.02, "创建安装目录…");
    std::fs::create_dir_all(dir).map_err(|e| format!("创建 {} 失败：{e}", dir.display()))?;

    let exe = dir.join("rustqq.exe");
    if in_use(&exe) {
        return Err(format!("{APP} 正在运行，请先退出再安装（否则程序文件写不进去）。"));
    }

    // ---- 1) 写载荷 ----
    let mut kept_config = false;
    for (i, (rel, bytes)) in files.iter().enumerate() {
        let path = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        if CONFIG_FILES.contains(rel) && path.exists() {
            kept_config = true;
            continue;
        }
        std::fs::write(&path, bytes).map_err(|e| format!("写入 {rel} 失败：{e}"))?;
        let frac = 0.05 + 0.65 * (i as f32 / files.len() as f32);
        progress(frac, &format!("正在写入 {rel}"));
    }

    // ---- 2) 卸载器 ----
    progress(0.74, "写入卸载程序…");
    let uninstaller = dir.join("uninstall.exe");
    if opts.uninstaller.is_empty() {
        // 没编出独立卸载器：复制自身顶上。功能一样，只是多占几 MB。
        let me = std::env::current_exe().map_err(|e| format!("取自身路径失败：{e}"))?;
        std::fs::copy(&me, &uninstaller).map_err(|e| format!("写入卸载程序失败：{e}"))?;
    } else {
        std::fs::write(&uninstaller, opts.uninstaller).map_err(|e| format!("写入卸载程序失败：{e}"))?;
    }

    // ---- 3) 快捷方式 + 卸载注册表项 ----
    progress(0.86, "创建快捷方式…");
    let size_kb = dir_size_kb(dir);
    shell::register(&shell::Registration {
        dir,
        exe: &exe,
        start_menu: opts.start_menu,
        desktop: opts.desktop,
        size_kb,
    })?;

    progress(1.0, "完成");
    Ok(Outcome {
        size_kb,
        kept_config,
        exe,
    })
}

/// 卸载。只删本程序写的文件，最后尝试删空目录。
pub fn uninstall(
    dir: &Path,
    keep_config: bool,
    progress: &mut dyn FnMut(f32, &str),
) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("目录不存在：{}", dir.display()));
    }
    // 守卫：认不出是本程序的目录就停手，避免 --dir 传错删了别的东西
    if !dir.join("rustqq.exe").exists() && !dir.join("uninstall.exe").exists() {
        return Err(format!(
            "{} 里没有 {APP} 的程序文件，看起来不是安装目录，已停止删除。",
            dir.display()
        ));
    }
    if in_use(&dir.join("rustqq.exe")) {
        return Err(format!("{APP} 正在运行，请先退出再卸载。"));
    }

    progress(0.1, "删除快捷方式与注册信息…");
    shell::unregister();

    progress(0.3, "删除程序文件…");
    for name in BUNDLED {
        if *name == "uninstall.exe" {
            continue; // 本进程正在运行它，交给收尾脚本
        }
        if keep_config && CONFIG_FILES.contains(name) {
            continue;
        }
        let _ = std::fs::remove_file(dir.join(name));
    }
    let _ = std::fs::remove_dir_all(dir.join(NATIVE_DIR));
    let _ = std::fs::remove_dir_all(dir.join(RUNTIME_DIR));
    let _ = std::fs::remove_dir_all(dir.join(ASSETS_DIR));

    progress(0.7, "清理配置文件…");
    if !keep_config {
        for name in CONFIG_FILES {
            let _ = std::fs::remove_file(dir.join(name));
        }
        // 内置运行时解压缓存（约 400 MB）和自动生成的协议端配置在 LocalAppData，
        // 不在安装目录里；用户选择「不保留配置」时一起清掉。
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let cache = std::path::PathBuf::from(local).join("RustQQ");
            let dir_abs = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
            let cache_abs = cache.canonicalize().unwrap_or_else(|_| cache.clone());
            // 安装目录恰好落在缓存根下时不要动缓存根，避免卸载删到自己的安装目录。
            if !dir_abs.starts_with(&cache_abs) {
                let _ = std::fs::remove_dir_all(cache.join("runtime"));
                let _ = std::fs::remove_dir_all(cache.join("services"));
            }
        }
    }

    progress(0.9, "收尾…");
    // 自身删不掉（文件被占用）：本进程退出后由 PowerShell 删掉自己再删空目录
    shell::remove_later(dir, std::process::id());
    progress(1.0, "完成");
    Ok(())
}

/// 目录实际占用（KB）
pub fn dir_size_kb(dir: &Path) -> u64 {
    fn walk(dir: &Path, sum: &mut u64) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, sum);
            } else if let Ok(m) = e.metadata() {
                *sum += m.len();
            }
        }
    }
    let mut sum = 0;
    walk(dir, &mut sum);
    sum.div_ceil(1024)
}

/// 文件是否被别的进程占用（Windows 上会返回 ERROR_SHARING_VIOLATION = 32）
fn in_use(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(_) => false,
        Err(e) => e.raw_os_error() == Some(32),
    }
}

/// 能不能往这个目录写：找到最近的已存在祖先前试探，不创建任何目录
fn writable(dir: &Path) -> Result<(), String> {
    let mut probe = dir;
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => return Err("路径无效".into()),
        }
    }
    if !probe.is_dir() {
        return Err(format!("{} 是个文件，不是文件夹", probe.display()));
    }
    let test = probe.join(format!(".rustqq-write-test-{}", std::process::id()));
    match std::fs::File::create(&test) {
        Ok(_) => {
            let _ = std::fs::remove_file(&test);
            Ok(())
        }
        Err(_) => Err(format!(
            "没有写入权限：{}。请换一个位置，或以管理员身份运行安装程序。",
            probe.display()
        )),
    }
}

/// 统一成小写、正斜杠、去尾斜杠，便于前缀比较
fn normalize(p: &Path) -> String {
    let s = p.display().to_string().replace('/', "\\").to_lowercase();
    s.trim_end_matches('\\').to_string()
}
