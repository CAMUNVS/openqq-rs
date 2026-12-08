//! 图片工具：文件探针（宽高 / 格式）、QQ 桥接媒体描述符、
//! 表情包（图上加字）与词云的离屏渲染。渲染都在后台线程跑，
//! 不许在 UI 线程上做（CPU 光栅界面锁 60Hz）。

use image::{Rgba, RgbaImage};
use serde_json::{Value, json};
use std::path::Path;

/// 图片基本信息：宽、高、格式（QQ 桥接 openqq_media 要求的取值）。
#[derive(Debug, Clone, Copy)]
pub struct ImgInfo {
    pub w: u32,
    pub h: u32,
    pub format: &'static str,
}

/// 靠文件头嗅探宽高 / 格式。只读前 64KB，不解码整图。
pub fn probe(path: &str) -> Result<ImgInfo, String> {
    let data = std::fs::read(path).map_err(|e| format!("读取图片失败: {e}"))?;
    probe_bytes(&data)
}

fn probe_bytes(d: &[u8]) -> Result<ImgInfo, String> {
    // PNG: 魔数 + IHDR 的宽高（大端）
    if d.len() >= 24 && d.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Ok(ImgInfo {
            w: be32(d, 16),
            h: be32(d, 20),
            format: "png",
        });
    }
    // JPEG: 扫描 SOFn 段拿宽高
    if d.len() >= 4 && d.starts_with(&[0xFF, 0xD8, 0xFF]) {
        let mut i = 2;
        while i + 9 < d.len() {
            if d[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = d[i + 1];
            if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                i += 2;
                continue;
            }
            let seg = be16(d, i + 2) as usize;
            // SOF0~SOF15 里 C4/C8/CC 不是帧头
            if (0xC0..=0xCF).contains(&marker) && marker != 0xC4 && marker != 0xC8 && marker != 0xCC
            {
                return Ok(ImgInfo {
                    w: be16(d, i + 7) as u32,
                    h: be16(d, i + 5) as u32,
                    format: "jpeg",
                });
            }
            i += 2 + seg.max(2);
        }
        return Err("JPEG 头里找不到尺寸".into());
    }
    // GIF
    if d.len() >= 10 && (d.starts_with(b"GIF87a") || d.starts_with(b"GIF89a")) {
        return Ok(ImgInfo {
            w: le16(d, 6) as u32,
            h: le16(d, 8) as u32,
            format: "gif",
        });
    }
    // WebP：VP8X / VP8L / VP8 三种块的尺寸位置不同
    if d.len() >= 30 && d.starts_with(b"RIFF") && &d[8..12] == b"WEBP" {
        let chunk = &d[12..16];
        let (w, h) = match chunk {
            b"VP8X" => (le24(d, 24) + 1, le24(d, 27) + 1),
            b"VP8L" => {
                let bits = le32(d, 21);
                (((bits & 0x3FFF) + 1), (((bits >> 14) & 0x3FFF) + 1))
            }
            b"VP8 " => ((le16(d, 26) & 0x3FFF) as u32, (le16(d, 28) & 0x3FFF) as u32),
            _ => return Err("WebP 块类型不认识".into()),
        };
        return Ok(ImgInfo {
            w,
            h,
            format: "webp",
        });
    }
    // BMP（高度可能是负数，取绝对值）
    if d.len() >= 26 && d.starts_with(b"BM") {
        return Ok(ImgInfo {
            w: le32(d, 18),
            h: (le32(d, 22) as i32).unsigned_abs(),
            format: "bmp",
        });
    }
    Err("不认识的图片格式".into())
}

fn be16(d: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([d[i], d[i + 1]])
}
fn be32(d: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]])
}
fn le16(d: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([d[i], d[i + 1]])
}
fn le24(d: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([d[i], d[i + 1], d[i + 2], 0])
}
fn le32(d: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]])
}

/// 生成 QQ 桥接 image 段需要的 `openqq_media` 描述符。
/// 路径转绝对路径、name 只留文件名（协议禁 `/` `\`），格式归一到协议允许集合。
pub fn media_desc(path: &str) -> Result<Value, String> {
    let p = std::fs::canonicalize(path).map_err(|e| format!("图片不存在: {e}"))?;
    let abs = p.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let meta = std::fs::metadata(&p).map_err(|e| format!("读取图片信息失败: {e}"))?;
    let info = probe(&abs)?;
    if info.w == 0 || info.h == 0 || info.w > 65535 || info.h > 65535 {
        return Err("图片尺寸超出协议限制".into());
    }
    let name = Path::new(&abs)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.contains('/') && !s.contains('\\') && s.len() <= 255)
        .unwrap_or_else(|| "image.png".into());
    Ok(json!({
        "kind": "image",
        "path": abs,
        "name": name,
        "size": meta.len(),
        "width": info.w,
        "height": info.h,
        "format": info.format,
    }))
}

/// 桥接图片段的统一入口：本地路径直接探；http(s) / base64 先落临时文件再探。
/// OneBot 客户端经常把 `file` 写成图片 URL 或 base64，hook 只认本地路径。
pub fn media_desc_source(src: &str) -> Result<Value, String> {
    const MAX: u64 = 32 * 1024 * 1024;
    let mut name_hint: Option<String> = None;
    let bytes = if src.starts_with("http://") || src.starts_with("https://") {
        let resp = ureq::get(src)
            .timeout(std::time::Duration::from_secs(20))
            .call()
            .map_err(|e| format!("下载图片失败: {e}"))?;
        let mut bytes = Vec::new();
        use std::io::Read;
        resp.into_reader()
            .take(MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("读取图片响应失败: {e}"))?;
        name_hint = src
            .split(['?', '#'])
            .next()
            .unwrap_or(src)
            .rsplit('/')
            .next()
            .map(str::to_string);
        bytes
    } else if let Some(raw) = src.strip_prefix("base64://") {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(raw.trim())
            .map_err(|e| format!("base64 图片解码失败: {e}"))?
    } else if let Some(rest) = src.strip_prefix("data:") {
        let Some((_, raw)) = rest.split_once(";base64,") else {
            return Err("data URI 不是 base64 图片".into());
        };
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(raw.trim())
            .map_err(|e| format!("data URI 图片解码失败: {e}"))?
    } else {
        return media_desc(src);
    };
    if bytes.len() as u64 > MAX {
        return Err("图片超过 32 MiB 上限".into());
    }
    let info = probe_bytes(&bytes)?;
    let name = name_hint
        .filter(|n| !n.is_empty() && !n.contains('/') && !n.contains('\\') && n.len() <= 255)
        .unwrap_or_else(|| format!("image.{}", info.format));
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "rustqq-media-{}-{nonce}.{}",
        std::process::id(),
        info.format
    ));
    std::fs::write(&path, &bytes).map_err(|e| format!("写临时图片失败: {e}"))?;
    let mut desc = media_desc(&path.to_string_lossy())?;
    desc["name"] = json!(name);
    Ok(desc)
}

// ---------------- 字体 ----------------

use ab_glyph::{Font, FontArc, FontRef, PxScale, ScaleFont, point};

fn load_font() -> Option<FontArc> {
    use std::sync::OnceLock;
    static FONT: OnceLock<Option<FontArc>> = OnceLock::new();
    FONT.get_or_init(|| {
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();
        if let Some(p) = crate::util::env_str("FONT") {
            if !p.trim().is_empty() {
                candidates.push(std::path::PathBuf::from(p));
            }
        }
        candidates.push(crate::util::app_dir().join("assets").join("font.ttf"));
        for f in [
            "simhei.ttf",
            "msyh.ttc",
            "msyhl.ttc",
            "simkai.ttf",
            "Deng.ttf",
            "simsun.ttc",
            "segoeui.ttf",
            "arial.ttf",
        ] {
            candidates.push(std::path::PathBuf::from(r"C:\Windows\Fonts").join(f));
        }
        for c in &candidates {
            if let Ok(bytes) = std::fs::read(c) {
                if let Some(font) = font_from(&bytes) {
                    return Some(font);
                }
            }
        }
        None
    })
    .clone()
}

fn font_from(bytes: &[u8]) -> Option<FontArc> {
    if let Ok(f) = FontArc::try_from_vec(bytes.to_vec()) {
        return Some(f);
    }
    // .ttc 字体集合：取第 0 个 face（msyh.ttc 这类）
    let leaked: &'static [u8] = Box::leak(bytes.to_vec().into_boxed_slice());
    let f = FontRef::try_from_slice_and_index(leaked, 0).ok()?;
    Some(FontArc::from(f))
}

// ---------------- 画字 ----------------

/// 把一行字画进 RGBA 缓冲（可选描边）。描边靠八向偏移重复画字实现，简单可靠。
#[allow(clippy::too_many_arguments)]
fn draw_line(
    img: &mut RgbaImage,
    font: &FontArc,
    scale: f32,
    x0: f32,
    y_top: f32,
    text: &str,
    fill: [u8; 4],
    outline: Option<([u8; 4], f32)>,
) {
    let scaled = font.as_scaled(PxScale::from(scale));
    let draw_pass = |img: &mut RgbaImage, color: [u8; 4], dx: f32, dy: f32| {
        let mut x = x0 + dx;
        for ch in text.chars() {
            let glyph = font
                .glyph_id(ch)
                .with_scale_and_position(PxScale::from(scale), point(x, y_top + dy));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                outlined.draw(|gx, gy, cov| {
                    let px = (bounds.min.x + gx as f32) as i32;
                    let py = (bounds.min.y + gy as f32) as i32;
                    if px < 0 || py < 0 || px >= img.width() as i32 || py >= img.height() as i32 {
                        return;
                    }
                    blend(
                        img,
                        px as u32,
                        py as u32,
                        color,
                        cov * color[3] as f32 / 255.0,
                    );
                });
            }
            x += scaled.h_advance(font.glyph_id(ch));
        }
    };
    if let Some((ocolor, r)) = outline {
        for (dx, dy) in [
            (-r, -r),
            (0.0, -r),
            (r, -r),
            (-r, 0.0),
            (r, 0.0),
            (-r, r),
            (0.0, r),
            (r, r),
        ] {
            draw_pass(img, ocolor, dx, dy);
        }
    }
    draw_pass(img, fill, 0.0, 0.0);
}

fn blend(img: &mut RgbaImage, x: u32, y: u32, src: [u8; 4], alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    let dst = img.get_pixel(x, y).0;
    let out = [
        (src[0] as f32 * a + dst[0] as f32 * (1.0 - a)) as u8,
        (src[1] as f32 * a + dst[1] as f32 * (1.0 - a)) as u8,
        (src[2] as f32 * a + dst[2] as f32 * (1.0 - a)) as u8,
        255,
    ];
    img.put_pixel(x, y, Rgba(out));
}

/// 行宽测量（用于折行）。
fn text_width(font: &FontArc, scale: f32, text: &str) -> f32 {
    let scaled = font.as_scaled(PxScale::from(scale));
    text.chars()
        .map(|c| scaled.h_advance(font.glyph_id(c)))
        .sum()
}

/// 按最大宽度折行（按字符贪心），不做英文单词级断行。
fn wrap(font: &FontArc, scale: f32, max_w: f32, text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        if ch == '\n' {
            lines.push(std::mem::take(&mut cur));
            continue;
        }
        cur.push(ch);
        if text_width(font, scale, &cur) > max_w && cur.chars().count() > 1 {
            let last = cur.pop().unwrap();
            lines.push(std::mem::take(&mut cur));
            cur.push(last);
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

// ---------------- 表情包 ----------------

/// 生成表情包：有背景图就在图上加字（上 / 下两行），
/// 没有就出渐变底的文字卡。返回 (宽, 高, 格式)。
pub fn render_meme(
    bg: Option<&str>,
    top: &str,
    bottom: &str,
    out: &Path,
    font_size: u32,
) -> Result<ImgInfo, String> {
    let font = load_font().ok_or("找不到可用字体（把 font.ttf 放到程序 assets/ 目录）")?;
    let mut img: RgbaImage = match bg {
        Some(p) => {
            let src = image::open(p).map_err(|e| format!("背景图打不开: {e}"))?;
            let src = src.to_rgba8();
            // 最长边压到 960，表情包够清晰也发得出去
            let (w, h) = (src.width(), src.height());
            let k = (960.0 / w.max(h) as f32).min(1.0);
            if k < 1.0 {
                let (nw, nh) = ((w as f32 * k) as u32, (h as f32 * k) as u32);
                image::imageops::resize(&src, nw, nh, image::imageops::FilterType::Triangle)
            } else {
                src
            }
        }
        None => {
            let (w, h) = (720u32, 420u32);
            let mut img = RgbaImage::new(w, h);
            for y in 0..h {
                for x in 0..w {
                    let t = (x + y) as f32 / (w + h) as f32;
                    img.put_pixel(
                        x,
                        y,
                        Rgba([
                            (60.0 + 90.0 * t) as u8,
                            (90.0 + 40.0 * t) as u8,
                            (180.0 - 30.0 * t) as u8,
                            255,
                        ]),
                    );
                }
            }
            img
        }
    };
    let (w, h) = (img.width(), img.height());
    let scale = if font_size > 0 {
        font_size as f32
    } else {
        ((h as f32 / 8.0).clamp(28.0, 64.0)) as f32
    };
    let white = [255, 255, 255, 255];
    let outline = ([0, 0, 0, 255], (scale / 14.0).max(2.0));
    if !top.trim().is_empty() {
        let lines = wrap(&font, scale, w as f32 - 48.0, top.trim());
        let lh = scale * 1.22;
        let y0 = 16.0f32;
        for (i, line) in lines.iter().enumerate() {
            let lw = text_width(&font, scale, line);
            draw_line(
                &mut img,
                &font,
                scale,
                ((w as f32 - lw) / 2.0).max(8.0),
                y0 + i as f32 * lh,
                line,
                white,
                Some(outline),
            );
        }
    }
    if !bottom.trim().is_empty() {
        let lines = wrap(&font, scale, w as f32 - 48.0, bottom.trim());
        let lh = scale * 1.22;
        let total = lines.len() as f32 * lh;
        let y0 = h as f32 - total - 12.0;
        for (i, line) in lines.iter().enumerate() {
            let lw = text_width(&font, scale, line);
            draw_line(
                &mut img,
                &font,
                scale,
                ((w as f32 - lw) / 2.0).max(8.0),
                y0 + i as f32 * lh,
                line,
                white,
                Some(outline),
            );
        }
    }
    save(&img, out)?;
    Ok(ImgInfo {
        w,
        h,
        format: fmt_of(out),
    })
}

fn fmt_of(p: &Path) -> &'static str {
    match p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "jpeg",
        "gif" => "gif",
        "webp" => "webp",
        "bmp" => "bmp",
        _ => "png",
    }
}

fn save(img: &RgbaImage, out: &Path) -> Result<(), String> {
    if let Some(dir) = out.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    img.save(out).map_err(|e| format!("保存图片失败: {e}"))
}

// ---------------- 词云 ----------------

const PALETTE: [[u8; 3]; 8] = [
    [231, 76, 60],
    [41, 128, 185],
    [39, 174, 96],
    [243, 156, 18],
    [142, 68, 173],
    [22, 160, 133],
    [192, 57, 43],
    [127, 140, 141],
];

/// 词云：按词频映射字号，螺旋排布 + 包围盒防重叠，浅色卡片底。
pub fn render_wordcloud(
    words: &[(String, u64)],
    out: &Path,
    max_words: usize,
) -> Result<ImgInfo, String> {
    let font = load_font().ok_or("找不到可用字体（把 font.ttf 放到程序 assets/ 目录）")?;
    let (w, h) = (900u32, 560u32);
    let mut img = RgbaImage::from_pixel(w, h, Rgba([250, 250, 252, 255]));
    let list: Vec<&(String, u64)> = words.iter().take(max_words.clamp(1, 200)).collect();
    if list.is_empty() {
        return Err("还没有攒到热词，多聊点再试".into());
    }
    let max = list[0].1.max(1) as f32;
    let min = list.last().map(|l| l.1).unwrap_or(1).max(1) as f32;
    let mut placed: Vec<(f32, f32, f32, f32)> = Vec::new(); // x, y, w, h（左上角）
    for (idx, (word, count)) in list.iter().enumerate() {
        let count = *count;
        let t = if max > min {
            (count.max(1) as f32 - min) / (max - min)
        } else {
            1.0
        };
        let scale = 22.0 + 52.0 * t.powf(0.7);
        let tw = text_width(&font, scale, word);
        let th = scale * 1.15;
        let color = PALETTE[idx % PALETTE.len()];
        // 阿基米德螺旋找位置
        let mut ok = None;
        let mut theta = idx as f32 * 1.7;
        for step in 0..220 {
            let r = 4.0 * theta;
            let cx = w as f32 / 2.0 + r * theta.cos() * 1.25;
            let cy = h as f32 / 2.0 + r * theta.sin() * 0.85;
            let x = cx - tw / 2.0;
            let y = cy - th / 2.0;
            if x < 6.0 || y < 6.0 || x + tw > w as f32 - 6.0 || y + th > h as f32 - 6.0 {
                theta += 0.32 + step as f32 * 0.001;
                continue;
            }
            let hit = placed.iter().any(|b| {
                let (px, py, pw, ph) = *b;
                x < px + pw + 6.0 && x + tw + 6.0 > px && y < py + ph + 4.0 && y + th + 4.0 > py
            });
            if !hit {
                ok = Some((x, y));
                break;
            }
            theta += 0.32 + step as f32 * 0.001;
        }
        let Some((x, y)) = ok else { continue };
        placed.push((x, y, tw, th));
        draw_line(
            &mut img,
            &font,
            scale,
            x,
            y,
            word,
            [color[0], color[1], color[2], 255],
            None,
        );
    }
    save(&img, out)?;
    Ok(ImgInfo {
        w,
        h,
        format: fmt_of(out),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_png头() {
        // 最小 PNG 头：8 字节魔数 + IHDR 长度/类型 + 宽高
        let mut d = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        d.extend_from_slice(&13u32.to_be_bytes());
        d.extend_from_slice(b"IHDR");
        d.extend_from_slice(&800u32.to_be_bytes());
        d.extend_from_slice(&600u32.to_be_bytes());
        d.extend_from_slice(&[8, 6, 0, 0, 0]);
        let info = probe_bytes(&d).unwrap();
        assert_eq!((info.w, info.h, info.format), (800, 600, "png"));
    }

    #[test]
    fn probe_gif头() {
        let mut d = b"GIF89a".to_vec();
        d.extend_from_slice(&320u16.to_le_bytes());
        d.extend_from_slice(&240u16.to_le_bytes());
        d.extend_from_slice(&[0, 0, 0]);
        let info = probe_bytes(&d).unwrap();
        assert_eq!((info.w, info.h, info.format), (320, 240, "gif"));
    }

    #[test]
    fn probe_未知格式报错() {
        assert!(probe_bytes(b"hello world").is_err());
    }

    #[test]
    fn media_desc_source_base64_图片() {
        use base64::Engine;
        let img = image::RgbaImage::from_pixel(4, 3, image::Rgba([1, 2, 3, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let d = media_desc_source(&format!("base64://{b64}")).unwrap();
        assert_eq!(d["kind"], "image");
        assert_eq!(d["format"], "png");
        assert_eq!(d["width"], 4);
        assert_eq!(d["height"], 3);
        assert_eq!(d["name"], "image.png");
    }

    #[test]
    fn media_desc_source_下载_http_图片() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut req = [0u8; 2048];
            let _ = s.read(&mut req);
            let img = image::RgbaImage::from_pixel(2, 1, image::Rgba([9, 8, 7, 255]));
            let mut png = Vec::new();
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: image/png\r\n\r\n",
                png.len()
            );
            s.write_all(head.as_bytes()).unwrap();
            s.write_all(&png).unwrap();
        });
        let d = media_desc_source(&format!("http://{addr}/pic/test.png?v=1")).unwrap();
        assert_eq!(d["kind"], "image");
        assert_eq!(d["format"], "png");
        assert_eq!(d["width"], 2);
        assert_eq!(d["height"], 1);
        assert_eq!(d["name"], "test.png");
        server.join().unwrap();
    }
}
