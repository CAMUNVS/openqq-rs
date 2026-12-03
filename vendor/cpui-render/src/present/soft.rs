//! Presentation through a `softbuffer` window buffer, released after [`RELEASE_IDLE`].
//!
//! The window system has its own copy after presenting (on Windows once GDI finishes, see
//! `flush_copies`), except on Wayland, which may read the buffer until `wl_buffer.release`.
//!
//! Only the painted rectangles are handed over where the system keeps the rest of the window: on
//! Windows, whose compositor keeps covered parts, and on Wayland. Windows still presents everything
//! when it has marked part of the window for repainting, such as after its compositor restarts.
//! An X server without a compositor drops covered parts and asks for a redraw without saying
//! where, so X11 hands over the whole window.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Duration;

use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::Instant;
use crate::draw::canvas::{Canvas, IRect};
use crate::region::{self, Region};

/// Idle time before releasing the buffer; longer than the caret blink.
const RELEASE_IDLE: Duration = Duration::from_secs(2);

pub(crate) struct Presenter {
    context: softbuffer::Context<Arc<Window>>,
    window: Arc<Window>,
    /// `0xAARRGGBB` pixels; `None` once released.
    surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    /// At least 1, in physical pixels.
    width: u32,
    /// At least 1, in physical pixels.
    height: u32,
    /// `None` when released or never presented.
    presented: Option<Instant>,
    /// False on Wayland.
    releasable: bool,
    /// Whether the system keeps what is not presented; false on X11.
    partial: bool,
}

impl Presenter {
    /// # Errors
    ///
    /// Fails if the `softbuffer` context or surface cannot be created.
    pub(crate) fn new(window: &Arc<Window>) -> Result<Self, String> {
        let context = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
        let surface =
            softbuffer::Surface::new(&context, window.clone()).map_err(|e| e.to_string())?;
        let raw = window.window_handle().map(|handle| handle.as_raw());
        let wayland = matches!(raw, Ok(RawWindowHandle::Wayland(_)));
        let x11 = matches!(raw, Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)));
        let mut presenter = Self {
            context,
            window: window.clone(),
            surface: Some(surface),
            width: 0,
            height: 0,
            presented: None,
            releasable: !wayland,
            partial: !x11,
        };
        let size = super::surface_size(window);
        presenter.resize(size.width, size.height, window.scale_factor());
        Ok(presenter)
    }

    /// Sizes below 1 become 1. A released surface picks the size up when rebuilt.
    pub(crate) fn resize(&mut self, width: u32, height: u32, _scale: f64) {
        self.width = width.max(1);
        self.height = height.max(1);
        if let Some(surface) = &mut self.surface {
            let _ = surface.resize(nonzero(self.width), nonzero(self.height));
        }
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Draws into the window buffer (stride equals width) and presents it.
    ///
    /// The second argument of `paint` is the buffer's age, `None` if unknown; it returns the
    /// painted region, `None` for all of it. Always returns `true`, even when no buffer was
    /// available, as retrying would not help.
    pub(crate) fn frame(
        &mut self,
        paint: impl FnOnce(Canvas<'_>, Option<u32>) -> Option<Region>,
    ) -> bool {
        let t0 = std::time::Instant::now();
        let (width, height) = (self.width as usize, self.height as usize);
        let mut recreate_ms = 0.0;
        if self.surface.is_none() {
            let Ok(mut surface) = softbuffer::Surface::new(&self.context, self.window.clone())
            else {
                return true;
            };
            let _ = surface.resize(nonzero(self.width), nonzero(self.height));
            self.surface = Some(surface);
            recreate_ms = t0.elapsed().as_secs_f64() * 1000.0;
        }
        let Some(Ok(mut buffer)) = self.surface.as_mut().map(|s| s.buffer_mut()) else {
            return true;
        };
        // A failed resize keeps the old size, which `width` would misalign: skip.
        if buffer.len() != width * height {
            return true;
        }
        let partial = self.partial && !invalidated(&self.window);
        // Buffer age; 0 means unknown.
        let age = u32::from(buffer.age());
        let t_paint = std::time::Instant::now();
        let painted = paint(
            Canvas::new(&mut buffer[..], width, height, width),
            (age > 0).then_some(age),
        );
        let paint_ms = t_paint.elapsed().as_secs_f64() * 1000.0;
        let t_present = std::time::Instant::now();
        let mut rects = [UNSET; region::MAX];
        let size = (self.width, self.height);
        let _ = match damage(painted.filter(|_| partial), size, &mut rects) {
            Some(rects) => buffer.present_with_damage(rects),
            None => buffer.present(),
        };
        flush_copies();
        let present_ms = t_present.elapsed().as_secs_f64() * 1000.0;
        let t_wait = std::time::Instant::now();
        wait_vblank();
        let wait_ms = t_wait.elapsed().as_secs_f64() * 1000.0;
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        if total_ms > 8.0 {
            crate::trace_log(format!(
                "  present total={:.1} recreate={:.1} paint={:.1} present={:.1} vblank={:.1}\n",
                total_ms, recreate_ms, paint_ms, present_ms, wait_ms
            ));
        }
        self.presented = Some(Instant::now());
        true
    }

    /// When to release the idle buffer; `None` if released, never presented or not releasable.
    pub(crate) fn purgeable_at(&self) -> Option<Instant> {
        let held = self.releasable && self.surface.is_some();
        self.presented.filter(|_| held).map(|at| at + RELEASE_IDLE)
    }

    /// Releases the buffer after [`RELEASE_IDLE`].
    pub(crate) fn make_idle_purgeable(&mut self) {
        if self.purgeable_at().is_some_and(|at| Instant::now() >= at) {
            self.surface = None;
            self.presented = None;
        }
    }

    pub(crate) fn set_foreground(&mut self, _foreground: bool) {}

    /// Always 0: the system never reclaims these buffers.
    pub(crate) fn take_reclaimed(&mut self) -> u32 {
        0
    }

    /// Always false: a repaint request must present again.
    pub(crate) fn retains(&self) -> bool {
        false
    }

    /// Nothing to do; [`Self::make_idle_purgeable`] releases idle buffers.
    pub(crate) fn set_occluded(&mut self, _occluded: bool) -> bool {
        false
    }
}

/// Flushes queued GDI calls so the presenting `BitBlt` finishes before the buffer is changed.
///
/// GDI batches calls per thread, and a DIB section's pixels may only be touched after `GdiFlush`
/// (see `CreateDIBSection`).
#[cfg(windows)]
#[allow(unsafe_code)]
fn flush_copies() {
    // SAFETY: `GdiFlush` has no arguments or preconditions.
    unsafe { windows_sys::Win32::Graphics::Gdi::GdiFlush() };
}

#[cfg(not(windows))]
fn flush_copies() {}

/// 帧节奏的唯一负责人是 cpui 的 `poll()`：它按 `monitor.refresh_rate_millihertz()`
/// 用 `last_frame + 一帧间隔` 排下一次重绘。
///
/// 这里**只提定时器精度，不再自己 sleep**。之前两处都锁节奏，
/// present 先睡到 16.7ms 网格、poll 又以"呈现完成时刻 + 16.7ms"再等一次，
/// 两段叠成一个双倍周期，动画就被压到 27~30fps —— 这正是"过渡发涩"的来源。
/// timeBeginPeriod(1) 仍是必要的：否则 winit 的 WaitUntil 会按 15.6ms 粒度跳。
#[cfg(windows)]
#[allow(unsafe_code)]
fn wait_vblank() {
    static GRANULAR: std::sync::Once = std::sync::Once::new();
    GRANULAR.call_once(|| unsafe {
        windows_sys::Win32::Media::timeBeginPeriod(1);
    });
}

#[cfg(not(windows))]
fn wait_vblank() {}

/// Whether the system has marked part of the window for repainting. winit reports the redraw
/// before clearing the mark, so the frame drawn for it still sees it.
#[cfg(windows)]
#[allow(unsafe_code)]
fn invalidated(window: &Window) -> bool {
    let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|h| h.as_raw()) else {
        return false;
    };
    // SAFETY: the handle is the live window's; a null rectangle only asks whether a mark exists.
    unsafe {
        windows_sys::Win32::Graphics::Gdi::GetUpdateRect(
            handle.hwnd.get() as _,
            std::ptr::null_mut(),
            0,
        ) != 0
    }
}

#[cfg(not(windows))]
fn invalidated(_window: &Window) -> bool {
    false
}

/// A placeholder for [`damage`] to overwrite.
const UNSET: softbuffer::Rect = softbuffer::Rect {
    x: 0,
    y: 0,
    width: NonZeroU32::MIN,
    height: NonZeroU32::MIN,
};

/// The parts of a `size` buffer to present after painting `painted`, written to `out`; `None`
/// for all of it.
///
/// Nothing painted means the system asked for the frame, perhaps to restore covered parts.
fn damage(
    painted: Option<Region>,
    (width, height): (u32, u32),
    out: &mut [softbuffer::Rect; region::MAX],
) -> Option<&[softbuffer::Rect]> {
    let all = IRect::new(0, 0, width as i32, height as i32);
    let mut count = 0;
    for rect in painted?.iter().map(|rect| rect.intersect(all)) {
        if !rect.is_empty() {
            out[count] = softbuffer::Rect {
                x: rect.x0 as u32,
                y: rect.y0 as u32,
                width: nonzero(rect.width() as u32),
                height: nonzero(rect.height() as u32),
            };
            count += 1;
        }
    }
    (count > 0).then(|| &out[..count])
}

fn nonzero(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).expect("the caller guarantees a nonzero value")
}

#[cfg(test)]
mod tests;
