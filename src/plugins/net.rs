//! 插件共用的网络小工具：带超时和体积上限的 GET，图片统一落到 data/media。
//!
//! 订阅推送、AI 生图都要下载图片，两处各写一份容易漂，抽到这里。

use crate::util;
use std::io::Read;

/// 请求 UA：B 站按默认 UA 会 412，这里统一装浏览器。
pub const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// GET 一段字节，返回 (body, content-type)。
pub fn get_bytes(
    url: &str,
    timeout_secs: u64,
    max_mb: usize,
    headers: &[(&str, &str)],
) -> Result<(Vec<u8>, String), String> {
    let mut req = ureq::get(url)
        .set("User-Agent", UA)
        .timeout(std::time::Duration::from_secs(timeout_secs));
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let resp = req.call().map_err(|e| format!("请求失败: {e}"))?;
    let ct = resp.header("content-type").unwrap_or("").to_string();
    let mut buf = Vec::new();
    resp.into_reader()
        .take((max_mb * 1024 * 1024) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取响应失败: {e}"))?;
    Ok((buf, ct))
}

/// 下载一张图片存到 `<app>/data/media/`，返回本地路径。
pub fn download_image(url: &str, prefix: &str, timeout_secs: u64) -> Result<String, String> {
    let (buf, ct) = get_bytes(url, timeout_secs, 20, &[])?;
    if buf.is_empty() {
        return Err("图片是空的".into());
    }
    let ext = if ct.contains("png") {
        "png"
    } else if ct.contains("gif") {
        "gif"
    } else if ct.contains("webp") {
        "webp"
    } else {
        "jpg"
    };
    let dir = util::app_dir().join("data").join("media");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败: {e}"))?;
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("{prefix}-{ms}.{ext}"));
    std::fs::write(&path, &buf).map_err(|e| format!("写文件失败: {e}"))?;
    Ok(path.to_string_lossy().into_owned())
}
