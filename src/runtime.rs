//! 内置协议端运行时：NapCat / SnowLuma。
//!
//! 发布包把两份官方/备份发行包放在 `runtime/*.zip`，首次选用外置模式时解压到
//! `%LOCALAPPDATA%\RustQQ\runtime`，之后再按账号生成 WebUI 与 OneBot 配置。
//! 用户不需要选 exe、填参数、找工作目录，设置页只保留一个模式和一个协议端切换。

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

pub const NAPCAT_VERSION: &str = "4.18.41";
pub const SNOWLUMA_VERSION: &str = "2.4.2";
const NAPCAT_ZIP: &str = "napcat-v4.18.41.zip";
const SNOWLUMA_ZIP: &str = "snowluma-v2.4.2.zip";
pub const NAPCAT_WEBUI_PORT: u16 = 6099;
const SNOWLUMA_WEBUI_PORT: u16 = 5099;
pub const NAPCAT_WEBUI_TOKEN: &str = "rustqq-local";
pub const SNOWLUMA_PASSWORD: &str = "rustqq-2026";

#[derive(Clone, Debug, Default)]
pub struct Ready {
    pub napcat: Option<PathBuf>,
    pub snowluma: Option<PathBuf>,
}

impl Ready {
    pub fn any(&self) -> bool {
        self.napcat.is_some() || self.snowluma.is_some()
    }
}

/// 交给服务编排层的完整启动描述，UI 不展示其中任何字段。
#[derive(Clone, Debug, Default)]
pub struct LaunchSpec {
    pub exe: String,
    pub args: String,
    pub workdir: String,
    pub webui: String,
    pub env: BTreeMap<String, String>,
    pub notes: Vec<String>,
}

static READY: OnceLock<RwLock<Ready>> = OnceLock::new();
static DONE: AtomicBool = AtomicBool::new(false);
static PREFETCHED: AtomicBool = AtomicBool::new(false);
static EXTRACT_LOCK: Mutex<()> = Mutex::new(());
static LAST_ERROR: OnceLock<Mutex<String>> = OnceLock::new();

fn ready_cell() -> &'static RwLock<Ready> {
    READY.get_or_init(|| RwLock::new(Ready::default()))
}

fn error_cell() -> &'static Mutex<String> {
    LAST_ERROR.get_or_init(|| Mutex::new(String::new()))
}

pub fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::util::app_dir())
}

/// 上一次 RustQQ 被强杀 / 崩溃时留下的内置协议端进程。
///
/// 这些进程还在监听 6099 / 5099 并挂着 QQ，下一次启动会被当成“外部实例”复用，
/// 切换协议端时也停不掉，结果同一个 QQ 双回。启动前先按命令行路径清理一遍：
/// 只杀从 `...\RustQQ\runtime\` 启动的 node.exe，不碰用户自己装的 NapCat / SnowLuma。
pub fn kill_orphans() {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = "$ErrorActionPreference='SilentlyContinue'; \
            Get-CimInstance Win32_Process -Filter \"Name='node.exe'\" | \
            Where-Object { $_.CommandLine -like '*\\RustQQ\\runtime\\*' } | \
            ForEach-Object { taskkill.exe /PID $_.ProcessId /T /F | Out-Null }";
        let _ = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                script,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

fn isolated() -> bool {
    crate::util::env_str("RUNTIME_HOME")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
        || crate::util::env_str("HOME")
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
}

fn runtime_root() -> PathBuf {
    if let Some(p) = crate::util::env_str("RUNTIME_HOME").filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(p);
    }
    if isolated() {
        return crate::util::app_dir().join("runtime-cache");
    }
    local_app_data().join("RustQQ").join("runtime")
}

fn service_root() -> PathBuf {
    if let Some(p) = crate::util::env_str("RUNTIME_HOME").filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(p).join("services");
    }
    if isolated() {
        return crate::util::app_dir().join("services");
    }
    local_app_data().join("RustQQ").join("services")
}

pub fn prefetch() {
    if PREFETCHED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::Builder::new()
        .name("runtime-extract".into())
        .spawn(|| {
            let _ = ensure_all();
        })
        .ok();
}

pub fn done() -> bool {
    DONE.load(Ordering::SeqCst)
}

pub fn ready() -> Ready {
    ready_cell()
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

pub fn last_error() -> String {
    error_cell()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

/// 解压两份运行时（已有标记文件就跳过）。重复调用安全，串行执行。
pub fn ensure_all() -> Ready {
    let _guard = EXTRACT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let current = ready();
    if DONE.load(Ordering::SeqCst) && current.any() {
        return current;
    }

    let mut out = Ready::default();
    let mut errs = Vec::new();
    match extract(
        NAPCAT_ZIP,
        "napcat",
        NAPCAT_VERSION,
        Path::new("node.exe"),
    ) {
        Ok(p) => out.napcat = Some(p),
        Err(e) => errs.push(format!("NapCat：{e}")),
    }
    match extract(
        SNOWLUMA_ZIP,
        "snowluma",
        SNOWLUMA_VERSION,
        Path::new("index.mjs"),
    ) {
        Ok(p) => out.snowluma = Some(p),
        Err(e) => errs.push(format!("SnowLuma：{e}")),
    }

    *ready_cell()
        .write()
        .unwrap_or_else(|e| e.into_inner()) = out.clone();
    *error_cell().lock().unwrap_or_else(|e| e.into_inner()) = errs.join("；");
    DONE.store(true, Ordering::SeqCst);
    out
}

fn zip_path(name: &str) -> Result<PathBuf, String> {
    let p = crate::util::app_dir().join("runtime").join(name);
    if p.is_file() {
        return Ok(p);
    }
    Err(format!(
        "安装包缺少 runtime/{name}（请重新安装或运行 packaging\\runtime\\fetch-runtimes.ps1）"
    ))
}

fn extract(
    zip_name: &str,
    dir_name: &str,
    version: &str,
    marker_exe: &Path,
) -> Result<PathBuf, String> {
    let zip = zip_path(zip_name)?;
    let dest = runtime_root().join(dir_name).join(version);
    let marker = dest.join(".rustqq-ready");
    if marker.is_file() && dest.join(marker_exe).is_file() {
        return Ok(dest);
    }

    let parent = runtime_root().join(dir_name);
    std::fs::create_dir_all(&parent).map_err(|e| format!("创建 {} 失败：{e}", parent.display()))?;
    let tmp = parent.join(format!(".extract-{version}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("创建临时目录失败：{e}"))?;

    let tar = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
        .join("tar.exe");
    let mut cmd = Command::new(&tar);
    cmd.args(["-xf"])
        .arg(&zip)
        .arg("-C")
        .arg(&tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("调用 tar.exe 失败：{e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!(
            "解压 {} 失败（code {:?}）：{}",
            zip_name,
            output.status.code(),
            err.trim()
        ));
    }
    if !tmp.join(marker_exe).is_file() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!(
            "解压后找不到 {}，压缩包可能不完整",
            marker_exe.display()
        ));
    }

    if dest.exists() {
        let _ = std::fs::remove_dir_all(&dest);
    }
    std::fs::rename(&tmp, &dest).map_err(|e| {
        let _ = std::fs::remove_dir_all(&tmp);
        format!("移动到 {} 失败：{e}", dest.display())
    })?;
    let _ = std::fs::write(dest.join(".rustqq-ready"), version);
    Ok(dest)
}

pub fn is_bundled_path(path: &str) -> bool {
    let p = path.replace('/', "\\").to_lowercase();
    let root = runtime_root().display().to_string().replace('/', "\\").to_lowercase();
    !root.is_empty() && p.starts_with(&root)
}

fn account_of(account: &str) -> Option<i64> {
    account
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
}

fn napcat_onebot(astrbot_url: &str, token: &str) -> Value {
    json!({
        "network": {
            "httpServers": [],
            "httpSseServers": [],
            "httpClients": [],
            "websocketServers": [],
            "websocketClients": [{
                "name": "AstrBot",
                "enable": true,
                "url": astrbot_url,
                "messagePostFormat": "array",
                "reportSelfMessage": false,
                "reconnectInterval": 5000,
                "token": token,
                "debug": false,
                "heartInterval": 30000
            }],
            "plugins": []
        },
        "musicSignUrl": "",
        "enableLocalFile2Url": false,
        "parseMultMsg": false,
        "imageDownloadProxy": "",
        "timeout": {
            "baseTimeout": 10000,
            "uploadSpeedKBps": 256,
            "downloadSpeedKBps": 256,
            "maxTimeout": 1800000
        }
    })
}

fn snowluma_onebot(astrbot_url: &str, token: &str) -> Value {
    json!({
        "mode": "snapshot",
        "networks": {
            "httpServers": [],
            "httpClients": [],
            "wsServers": [],
            "wsClients": [{
                "name": "AstrBot",
                "enabled": true,
                "url": astrbot_url,
                "role": "Universal",
                "accessToken": token,
                "messageFormat": "array",
                "reportSelfMessage": false,
                "reconnectIntervalMs": 5000
            }]
        },
        "statusCommand": { "enabled": true, "swallow": true, "cooldownSeconds": 10 },
        "historySync": { "enabled": false },
        "notifications": { "channelIds": [] }
    })
}

fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建 {} 失败：{e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("写 {} 失败：{e}", path.display()))
}

fn patch_snowluma_onebot(path: &Path, base: &Value) -> Result<(), String> {
    let mut v = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({}));
    if !v.is_object() {
        v = json!({});
    }
    if let Some(obj) = v.as_object_mut() {
        obj.insert("mode".into(), json!("snapshot"));
        obj.insert("networks".into(), base["networks"].clone());
        if !obj.contains_key("statusCommand") {
            obj.insert("statusCommand".into(), base["statusCommand"].clone());
        }
        if !obj.contains_key("historySync") {
            obj.insert("historySync".into(), base["historySync"].clone());
        }
        if !obj.contains_key("notifications") {
            obj.insert("notifications".into(), base["notifications"].clone());
        }
    }
    write_json(path, &v)
}

/// 生成 NapCat 的 WebUI / OneBot 配置并返回启动参数。
pub fn prepare_napcat(
    account: &str,
    astrbot_url: &str,
    token: &str,
) -> Result<LaunchSpec, String> {
    let root = ready()
        .napcat
        .ok_or_else(|| "内置 NapCat 还没准备好（首次启动需要解压约 120 MB）".to_string())?;
    let work = service_root().join("napcat");
    let cfg = work.join("config");
    std::fs::create_dir_all(&cfg).map_err(|e| format!("创建 NapCat 配置目录失败：{e}"))?;

    write_json(
        &cfg.join("webui.json"),
        &json!({
            "host": "127.0.0.1",
            "port": NAPCAT_WEBUI_PORT,
            "token": NAPCAT_WEBUI_TOKEN,
            "loginRate": 10,
            "autoLoginAccount": account.trim(),
            "disableWebUI": false,
            "accessControlMode": "none",
            "ipWhitelist": [],
            "ipBlacklist": [],
            "enableXForwardedFor": false,
            "enable2FA": false,
            "totpSecret": ""
        }),
    )?;

    let ob = napcat_onebot(astrbot_url, token);
    let uin = account_of(account);
    if let Some(uin) = uin {
        write_json(&cfg.join(format!("onebot11_{uin}.json")), &ob)?;
    }
    // 没填账号时 NapCat 用默认文件；填了也写一份，换号后仍能直接复用同一套网络配置。
    write_json(&cfg.join("onebot11.json"), &ob)?;

    let index = root.join("index.js");
    let mut args = format!("\"{}\"", index.display());
    if let Some(uin) = uin {
        args.push_str(&format!(" -q {uin}"));
    }
    let mut env = BTreeMap::new();
    env.insert("NAPCAT_WORKDIR".into(), work.display().to_string());
    let mut notes = vec![format!(
        "NapCat：内置 {}，面板 http://127.0.0.1:{NAPCAT_WEBUI_PORT}/webui?token={NAPCAT_WEBUI_TOKEN}",
        NAPCAT_VERSION
    )];
    if uin.is_none() {
        notes.push("NapCat：未填固定 QQ 号，登录时用面板扫码".into());
    }
    Ok(LaunchSpec {
        exe: root.join("node.exe").display().to_string(),
        args,
        workdir: work.display().to_string(),
        webui: format!(
            "http://127.0.0.1:{NAPCAT_WEBUI_PORT}/webui?token={NAPCAT_WEBUI_TOKEN}"
        ),
        env,
        notes,
    })
}

/// 生成 SnowLuma 的运行时 / OneBot 配置并返回启动参数。
pub fn prepare_snowluma(
    account: &str,
    astrbot_url: &str,
    token: &str,
) -> Result<LaunchSpec, String> {
    let root = ready()
        .snowluma
        .ok_or_else(|| "内置 SnowLuma 还没准备好（首次启动需要解压约 42 MB）".to_string())?;
    let work = service_root().join("snowluma");
    let cfg = work.join("config");
    std::fs::create_dir_all(&cfg).map_err(|e| format!("创建 SnowLuma 配置目录失败：{e}"))?;

    let runtime_path = cfg.join("runtime.json");
    let fresh = !runtime_path.is_file();
    let mut runtime = std::fs::read_to_string(&runtime_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!({}));
    if !runtime.is_object() {
        runtime = json!({});
    }
    if let Some(obj) = runtime.as_object_mut() {
        obj.insert("webuiHost".into(), json!("127.0.0.1"));
        obj.insert("webuiPort".into(), json!(SNOWLUMA_WEBUI_PORT));
        obj.insert("hookAutoLoad".into(), json!(true));
    }
    write_json(&runtime_path, &runtime)?;

    let ob = snowluma_onebot(astrbot_url, token);
    write_json(&cfg.join("onebot.json"), &ob)?;
    if let Some(uin) = account_of(account) {
        patch_snowluma_onebot(&cfg.join(format!("onebot_{uin}.json")), &ob)?;
    }
    // 上一次用别的号跑过：把已有的 per-uin 快照也更新，避免外置模式换了 AstrBot 地址后还连旧端口。
    if let Ok(rd) = std::fs::read_dir(&cfg) {
        for ent in rd.flatten() {
            let p = ent.path();
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            if name.starts_with("onebot_") && name.ends_with(".json") {
                let _ = patch_snowluma_onebot(&p, &ob);
            }
        }
    }

    let mut env = BTreeMap::new();
    env.insert("SNOWLUMA_ACCEPT_EULA".into(), "1".into());
    env.insert("SNOWLUMA_ACCEPT_PRIVACY".into(), "1".into());
    env.insert("SNOWLUMA_WEBUI_PORT".into(), SNOWLUMA_WEBUI_PORT.to_string());
    env.insert("SNOWLUMA_HOOK_AUTOLOAD".into(), "1".into());
    env.insert(
        "SNOWLUMA_WEBUI_BOOTSTRAP_PASSWORD".into(),
        SNOWLUMA_PASSWORD.into(),
    );

    let mut notes = vec![format!(
        "SnowLuma：内置 {}，面板 http://127.0.0.1:{SNOWLUMA_WEBUI_PORT}",
        SNOWLUMA_VERSION
    )];
    if fresh {
        notes.push(format!(
            "SnowLuma：首次面板账号 admin / 密码 {SNOWLUMA_PASSWORD}（登录后请改）"
        ));
    }
    Ok(LaunchSpec {
        exe: root.join("node.exe").display().to_string(),
        args: format!("\"{}\"", root.join("index.mjs").display()),
        workdir: work.display().to_string(),
        webui: format!("http://127.0.0.1:{SNOWLUMA_WEBUI_PORT}"),
        env,
        notes,
    })
}

/// 当前是否有 QQ 进程在跑（SnowLuma 需要先有 QQ 才能挂载）。
pub fn qq_running() -> bool {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    sys.processes().values().any(|p| {
        p.name()
            .to_string_lossy()
            .eq_ignore_ascii_case("QQ.exe")
    })
}

pub fn launch_qq_plain(qq_root: &str) -> Result<(), String> {
    let root = PathBuf::from(qq_root.trim());
    if root.as_os_str().is_empty() {
        return Err("没有配置 QQ 安装目录".into());
    }
    let exe = root.join("QQ.exe");
    if !exe.is_file() {
        return Err(format!("找不到 {}", exe.display()));
    }
    crate::launcher::launch(&exe);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn napcat_config_targets_astrbot() {
        let v = napcat_onebot("ws://127.0.0.1:6199/ws", "");
        let c = &v["network"]["websocketClients"][0];
        assert_eq!(c["url"], "ws://127.0.0.1:6199/ws");
        assert_eq!(c["enable"], true);
    }

    #[test]
    fn snowluma_config_targets_astrbot() {
        let v = snowluma_onebot("ws://127.0.0.1:6199/ws", "t");
        let c = &v["networks"]["wsClients"][0];
        assert_eq!(c["url"], "ws://127.0.0.1:6199/ws");
        assert_eq!(c["accessToken"], "t");
        assert_eq!(c["role"], "Universal");
    }

    #[test]
    fn account_filter() {
        assert_eq!(account_of(" 10000001 "), Some(10000001));
        assert_eq!(account_of(""), None);
        assert_eq!(account_of("0"), None);
    }
}
