//! 扫码登录 QQ 空间，把网页登录态（含 HttpOnly 的 p_skey）存成本地文件。
//!
//! 用法：`qzone-login.exe <cookie 输出路径>`
//! 登录成功后写 `{"cookie": "k=v; ...", "updated": <unix 秒>}` 并自动退出。
//!
//! 为什么要单独一个 exe：WebView2 需要自己的消息循环，塞进主程序的事件循环会互相打架；
//! 独立进程还能在没装 WebView2 时单独提示，不影响主程序。

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::{Arc, Mutex};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::WebViewBuilder;
#[cfg(windows)]
use wry::WebViewExtWindows;

#[derive(Debug, Clone)]
enum UserEvent {
    Tick,
}

fn main() {
    let out_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "qzone_cookie.json".to_string());

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("QQ 空间登录 · 扫码后自动保存并关闭")
        .with_inner_size(tao::dpi::LogicalSize::new(440.0, 780.0))
        .build(&event_loop)
        .expect("窗口创建失败");

    let webview = WebViewBuilder::new()
        .with_url("https://qzone.qq.com/")
        .build(&window)
        .expect("WebView2 初始化失败：系统可能没有安装 WebView2 Runtime");

    // 每秒问一次 WebView2：登录了没？登录了就抓 cookie 落盘。
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(1200));
        if proxy.send_event(UserEvent::Tick).is_err() {
            break;
        }
    });

    let slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let saved = Arc::new(Mutex::new(false));

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            Event::UserEvent(UserEvent::Tick) => {
                if *saved.lock().unwrap() {
                    return;
                }
                // 上一轮 CDP 的结果到了：有 p_skey 就保存退出
                if let Some(json) = slot.lock().unwrap().take() {
                    if let Some(cookie) = cookie_from_cdp(&json) {
                        write_cookie(&out_path, &cookie);
                        *saved.lock().unwrap() = true;
                        *control_flow = ControlFlow::Exit;
                        return;
                    }
                }
                let slot = slot.clone();
                #[cfg(windows)]
                read_cookies(webview.controller(), slot);
            }
            _ => {}
        }
    });
}

/// 调 CDP 的 Network.getCookies（能拿到 HttpOnly），结果塞进 slot。
#[cfg(windows)]
fn read_cookies(
    controller: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller,
    slot: Arc<Mutex<Option<String>>>,
) {
    use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
    use windows::core::HSTRING;

    let Ok(core) = (unsafe { controller.CoreWebView2() }) else {
        return;
    };
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
        move |_hr, json: String| {
            if !json.is_empty() {
                *slot.lock().unwrap() = Some(json);
            }
            Ok(())
        },
    ));
    unsafe {
        let _ = core.CallDevToolsProtocolMethod(
            &HSTRING::from("Network.getCookies"),
            &HSTRING::from("{}"),
            &handler,
        );
    }
}

#[cfg(not(windows))]
fn read_cookies(_pw: wry::webview::PlatformWebView, _slot: Arc<Mutex<Option<String>>>) {}

/// 从 CDP 返回的 cookie 列表里挑出 qzone 的登录态；没有 p_skey 就说明还没登录。
fn cookie_from_cdp(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let list = v.get("cookies")?.as_array()?;
    let mut pairs: Vec<String> = Vec::new();
    let mut has_pskey = false;
    for item in list {
        let name = item.get("name").and_then(|n| n.as_str()).unwrap_or("");
        let value = item.get("value").and_then(|n| n.as_str()).unwrap_or("");
        let domain = item.get("domain").and_then(|n| n.as_str()).unwrap_or("");
        if name.is_empty() || value.is_empty() || !domain.contains("qq.com") {
            continue;
        }
        if name == "p_skey" && value.len() > 8 {
            has_pskey = true;
        }
        pairs.push(format!("{name}={value}"));
    }
    if !has_pskey {
        return None;
    }
    Some(pairs.join("; "))
}

fn write_cookie(path: &str, cookie: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let body = serde_json::json!({
        "cookie": cookie,
        "updated": now,
    });
    if let Some(dir) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, body.to_string());
}
