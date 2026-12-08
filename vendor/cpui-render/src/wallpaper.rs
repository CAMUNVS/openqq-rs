//! Window background images, shown through chosen surface colors.

use crate::draw::canvas::IRect;

/// How a [`Wallpaper`] fits the window.
///
/// # Examples
///
/// ```
/// use cpui_render::WallpaperFit;
///
/// assert_eq!(WallpaperFit::default(), WallpaperFit::Fill);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum WallpaperFit {
    /// Scaled to cover the window, keeping its aspect ratio, and cropped at the center.
    #[default]
    Fill,
    /// Scaled to show whole, keeping its aspect ratio, centered between bands of surface color.
    Fit,
    /// Stretched to the window, ignoring its aspect ratio.
    Stretch,
    /// Repeated from the top left, one image pixel per logical pixel.
    Tile,
}

/// A window background image, premultiplied by its opacity.
///
/// Surfaces show `image × opacity + surface × (1 − opacity)`; the first term is computed here, so
/// drawing adds once per pixel. Mapping to the window uses the nearest pixel and is redone only
/// when the size changes. It can be created on a background thread.
///
/// # Examples
///
/// ```
/// use cpui_render::{Wallpaper, WallpaperFit};
///
/// // A 2 × 1 image: red, then blue.
/// let rgba = [255, 0, 0, 255, 0, 0, 255, 255];
/// let image = Wallpaper::new(2, 1, &rgba, 0.3, WallpaperFit::Fill).unwrap();
/// assert_eq!(image.size(), (2, 1));
/// assert!(Wallpaper::new(0, 0, &[], 0.3, WallpaperFit::Fill).is_none());
/// ```
pub struct Wallpaper {
    pub(crate) px: Vec<u32>,
    /// `px` blurred: what surfaces draw with when they ask for frosted glass.
    pub(crate) frost: Vec<u32>,
    pub(crate) width: usize,
    height: usize,
    opacity: f32,
    fit: WallpaperFit,
}

/// Image column of each canvas column and image row of each canvas row.
pub(crate) type Map = (Vec<u32>, Vec<u32>);

/// 玻璃后面留多少图（其余还给面色）。不压这一档，壁纸不透明度拉满时卡片就是「一块糊图」。
pub(crate) const FROST_GAIN: f32 = 0.3;

/// 毛玻璃底：把（已按不透明度预乘的）图做两轮可分离盒式模糊，再乘 [`FROST_GAIN`]。
///
/// 通道值本来就不超过不透明度×255，各通道独立相加不会进位，所以直接按 0xRRGGBB 处理。
/// 半径跟着图幅走（1920×1080 约 19 px，800×600 约 9 px），换壁纸分辨率时观感一致。
fn frost_of(px: &[u32], w: usize, h: usize) -> Vec<u32> {
    let radius = (((w + h) / 90).max(8)).min(w.max(h) / 4);
    let mut buf = px.to_vec();
    for _ in 0..2 {
        buf = box_pass(&buf, w, h, radius, true);
        buf = box_pass(&buf, w, h, radius, false);
    }
    for v in &mut buf {
        let scale = |c: u32| (c as f32 * FROST_GAIN) as u32;
        *v = (scale((*v >> 16) & 0xff) << 16) | (scale((*v >> 8) & 0xff) << 8) | scale(*v & 0xff);
    }
    buf
}

fn box_pass(src: &[u32], w: usize, h: usize, radius: usize, horizontal: bool) -> Vec<u32> {
    let mut out = vec![0u32; src.len()];
    let (outer, inner) = if horizontal { (h, w) } else { (w, h) };
    if inner == 0 {
        return out;
    }
    let at = |o: usize, i: usize| if horizontal { o * w + i } else { i * w + o };
    let window = 2 * radius + 1;
    // 多留一格：最后一个像素算完还要把窗口往前推，推的那一格落在行尾外。
    let mut line: Vec<u32> = vec![0; inner + 2 * radius + 1];
    for o in 0..outer {
        let first = src[at(o, 0)];
        let last = src[at(o, inner - 1)];
        line[..radius].fill(first);
        for i in 0..inner {
            line[radius + i] = src[at(o, i)];
        }
        line[radius + inner..].fill(last);

        let mut sum = [0u32; 3];
        for &v in &line[..window] {
            add(&mut sum, v);
        }
        for i in 0..inner {
            let n = window as u32;
            out[at(o, i)] = ((sum[0] / n) << 16) | ((sum[1] / n) << 8) | (sum[2] / n);
            sub(&mut sum, line[i]);
            add(&mut sum, line[i + window]);
        }
    }
    out
}

fn add(sum: &mut [u32; 3], v: u32) {
    sum[0] += (v >> 16) & 0xff;
    sum[1] += (v >> 8) & 0xff;
    sum[2] += v & 0xff;
}

fn sub(sum: &mut [u32; 3], v: u32) {
    sum[0] -= (v >> 16) & 0xff;
    sum[1] -= (v >> 8) & 0xff;
    sum[2] -= v & 0xff;
}

impl Wallpaper {
    /// Creates an image from `width` × `height` non-premultiplied RGBA pixels, shown at
    /// `opacity` (0–1) over the surfaces; transparent pixels count as black.
    ///
    /// Returns `None` for an empty size, or when `rgba` is shorter than `width * height * 4`.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Wallpaper, WallpaperFit};
    ///
    /// let rgba = vec![128; 4 * 4 * 4];
    /// assert!(Wallpaper::new(4, 4, &rgba, 0.2, WallpaperFit::Tile).is_some());
    /// assert!(Wallpaper::new(4, 4, &rgba[..8], 0.2, WallpaperFit::Tile).is_none());
    /// ```
    pub fn new(
        width: u32,
        height: u32,
        rgba: &[u8],
        opacity: f32,
        fit: WallpaperFit,
    ) -> Option<Wallpaper> {
        let (w, h) = (width as usize, height as usize);
        if w == 0 || h == 0 || rgba.len() < w * h * 4 {
            return None;
        }
        let opacity = opacity.clamp(0.0, 1.0);
        // Rounded down: added to the rounded surface term (`tint`), no channel passes 255.
        let weight = (opacity * 256.0) as u32;
        let pixels = rgba.as_chunks::<4>().0.iter().take(w * h);
        let px: Vec<u32> = pixels
            .map(|&[r, g, b, a]| {
                let weight = weight * u32::from(a) / 255;
                let part = |c: u8| (u32::from(c) * weight) >> 8;
                (part(r) << 16) | (part(g) << 8) | part(b)
            })
            .collect();
        // 毛玻璃用的模糊副本：预乘后的图本身就能直接相加，糊完还是同一套映射坐标。
        let frost = frost_of(&px, w, h);
        Some(Wallpaper {
            px,
            frost,
            width: w,
            height: h,
            opacity,
            fit,
        })
    }

    /// Returns the width and height in pixels.
    ///
    /// # Examples
    ///
    /// ```
    /// use cpui_render::{Wallpaper, WallpaperFit};
    ///
    /// let image = Wallpaper::new(3, 2, &[0; 24], 0.5, WallpaperFit::Fit).unwrap();
    /// assert_eq!(image.size(), (3, 2));
    /// ```
    pub fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    /// Fills `map` for a `columns` × `rows` canvas at `scale` and returns the area the image
    /// covers.
    pub(crate) fn map(&self, (columns, rows): (usize, usize), scale: f32, map: &mut Map) -> IRect {
        let (w, h) = (self.width as f64, self.height as f64);
        let (fx, fy) = (w / columns.max(1) as f64, h / rows.max(1) as f64);
        // Image pixels per canvas pixel.
        let (sx, sy) = match self.fit {
            WallpaperFit::Fill => (fx.min(fy), fx.min(fy)),
            WallpaperFit::Fit => (fx.max(fy), fx.max(fy)),
            WallpaperFit::Stretch => (fx, fy),
            WallpaperFit::Tile => {
                let step = 1.0 / f64::from(scale.max(0.1));
                (step, step)
            }
        };
        let tile = self.fit == WallpaperFit::Tile;
        let axis = |n: usize, size: f64, step: f64, to: &mut Vec<u32>| {
            // Tiles start at the edge, the rest are centered; a negative `first` leaves bands.
            let first = if tile {
                0.0
            } else {
                (size - n as f64 * step) / 2.0
            };
            to.clear();
            to.extend((0..n).map(|i| {
                let at = (first + (i as f64 + 0.5) * step).floor();
                let at = if tile { at.rem_euclid(size) } else { at };
                at.clamp(0.0, size - 1.0) as u32
            }));
            if tile {
                return (0, n as i32);
            }
            let edge = |at: f64| ((at - first) / step - 0.5).ceil().clamp(0.0, n as f64) as i32;
            (edge(0.0), edge(size))
        };
        let (x0, x1) = axis(columns, w, sx, &mut map.0);
        let (y0, y1) = axis(rows, h, sy, &mut map.1);
        IRect { x0, y0, x1, y1 }
    }

    /// Returns one minus the opacity: how much of a surface's color shows.
    pub(crate) fn keep(&self) -> f32 {
        1.0 - self.opacity
    }
}

#[cfg(test)]
mod tests;
