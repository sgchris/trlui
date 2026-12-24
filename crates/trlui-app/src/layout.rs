//! Pure window and sidebar geometry (Spec §7.2).

use gpui::{Bounds, Pixels, Size, point, px, size};
use trlui_core::config::WindowBounds;

pub const DEFAULT_WINDOW: (f32, f32) = (1280.0, 820.0);
pub const MIN_WINDOW: (f32, f32) = (900.0, 600.0);
pub const SIDEBAR_MIN: f32 = 220.0;
pub const SIDEBAR_DEFAULT: f32 = 280.0;
pub const SIDEBAR_MAX: f32 = 520.0;
pub const MAIN_MIN: f32 = 480.0;
pub const HANDLE_HIT: f32 = 4.0;
pub const HANDLE_VISIBLE: f32 = 1.0;
pub const COMPOSER_MIN: f32 = 64.0;
pub const COMPOSER_DEFAULT: f32 = 96.0;

fn contains(outer: &Bounds<Pixels>, inner: &Bounds<Pixels>) -> bool {
    let (ox, oy) = (f32::from(outer.origin.x), f32::from(outer.origin.y));
    let (ow, oh) = (f32::from(outer.size.width), f32::from(outer.size.height));
    let (ix, iy) = (f32::from(inner.origin.x), f32::from(inner.origin.y));
    let (iw, ih) = (f32::from(inner.size.width), f32::from(inner.size.height));
    ix >= ox && iy >= oy && ix + iw <= ox + ow && iy + ih <= oy + oh
}

/// Saved bounds (enlarged to the minimum size) if fully inside a connected display.
pub fn restore_bounds(
    saved: Option<WindowBounds>,
    displays: &[Bounds<Pixels>],
) -> Option<Bounds<Pixels>> {
    let s = saved?;
    let rect = Bounds::new(
        point(px(s.x as f32), px(s.y as f32)),
        size(
            px((s.width as f32).max(MIN_WINDOW.0)),
            px((s.height as f32).max(MIN_WINDOW.1)),
        ),
    );
    displays.iter().any(|d| contains(d, &rect)).then_some(rect)
}

/// Default window size, shrunk to fit the primary display but never below the minimum.
pub fn default_size(primary: Size<Pixels>) -> Size<Pixels> {
    let w = DEFAULT_WINDOW.0.min(f32::from(primary.width)).max(MIN_WINDOW.0);
    let h = DEFAULT_WINDOW.1.min(f32::from(primary.height)).max(MIN_WINDOW.1);
    size(px(w), px(h))
}

pub fn to_saved(b: Bounds<Pixels>) -> WindowBounds {
    WindowBounds {
        x: f32::from(b.origin.x).round() as i32,
        y: f32::from(b.origin.y).round() as i32,
        width: f32::from(b.size.width).round() as u32,
        height: f32::from(b.size.height).round() as u32,
    }
}

/// Sidebar width within `[SIDEBAR_MIN, SIDEBAR_MAX]`, leaving `MAIN_MIN` for the main panel when possible.
pub fn clamp_sidebar_width(requested: f32, window_width: f32) -> f32 {
    if !requested.is_finite() {
        return SIDEBAR_DEFAULT;
    }
    let upper = SIDEBAR_MAX.min(window_width - MAIN_MIN - HANDLE_VISIBLE);
    requested.clamp(SIDEBAR_MIN, upper.max(SIDEBAR_MIN))
}

/// Composer height within `[COMPOSER_MIN, 50 % of the chat panel]` (never below the minimum).
pub fn clamp_composer_height(requested: f32, panel_height: f32) -> f32 {
    if !requested.is_finite() {
        return COMPOSER_DEFAULT;
    }
    let upper = (panel_height * 0.5).max(COMPOSER_MIN);
    requested.clamp(COMPOSER_MIN, upper)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn wb(x: i32, y: i32, width: u32, height: u32) -> WindowBounds {
        WindowBounds { x, y, width, height }
    }

    #[test]
    fn restore_bounds_accepts_contained() {
        let r = restore_bounds(Some(wb(100, 100, 1200, 800)), &[display(0., 0., 1920., 1080.)]);
        assert_eq!(r, Some(display(100., 100., 1200., 800.)));
    }

    #[test]
    fn restore_bounds_on_second_monitor() {
        let d = [display(0., 0., 1920., 1080.), display(1920., 0., 2560., 1440.)];
        assert!(restore_bounds(Some(wb(2000, 100, 1200, 800)), &d).is_some());
    }

    #[test]
    fn restore_bounds_rejects_offscreen() {
        assert!(restore_bounds(Some(wb(5000, 5000, 1200, 800)), &[display(0., 0., 1920., 1080.)]).is_none());
    }

    #[test]
    fn restore_bounds_rejects_partially_offscreen() {
        assert!(restore_bounds(Some(wb(1500, 100, 1200, 800)), &[display(0., 0., 1920., 1080.)]).is_none());
    }

    #[test]
    fn restore_bounds_enlarges_below_min() {
        let r = restore_bounds(Some(wb(0, 0, 400, 300)), &[display(0., 0., 1920., 1080.)]).unwrap();
        assert_eq!(r.size, size(px(900.), px(600.)));
    }

    #[test]
    fn restore_bounds_none_without_saved_or_displays() {
        assert!(restore_bounds(None, &[display(0., 0., 1920., 1080.)]).is_none());
        assert!(restore_bounds(Some(wb(0, 0, 1000, 700)), &[]).is_none());
    }

    #[test]
    fn default_size_fits_small_display() {
        assert_eq!(default_size(size(px(1920.), px(1080.))), size(px(1280.), px(820.)));
        assert_eq!(default_size(size(px(1280.), px(800.))), size(px(1280.), px(800.)));
        assert_eq!(default_size(size(px(800.), px(500.))), size(px(900.), px(600.)));
    }

    #[test]
    fn sidebar_width_respects_main_panel() {
        assert_eq!(clamp_sidebar_width(280., 1280.), 280.);
        assert_eq!(clamp_sidebar_width(600., 1280.), 520.);
        assert_eq!(clamp_sidebar_width(100., 1280.), 220.);
        assert_eq!(clamp_sidebar_width(500., 900.), 419.);
        assert_eq!(clamp_sidebar_width(500., 600.), 220.);
    }

    #[test]
    fn sidebar_width_sanitizes_garbage() {
        assert_eq!(clamp_sidebar_width(f32::NAN, 1280.), 280.);
        assert_eq!(clamp_sidebar_width(-5., 1280.), 220.);
        assert_eq!(clamp_sidebar_width(f32::INFINITY, 1280.), 280.);
    }

    #[test]
    fn to_saved_rounds() {
        let b = Bounds::new(point(px(10.4), px(20.6)), size(px(1280.5), px(819.5)));
        assert_eq!(to_saved(b), wb(10, 21, 1281, 820));
    }

    #[test]
    fn composer_clamp() {
        assert_eq!(clamp_composer_height(10.0, 800.0), 64.0);
        assert_eq!(clamp_composer_height(500.0, 800.0), 400.0);
        assert_eq!(clamp_composer_height(500.0, 100.0), 64.0);
        assert_eq!(clamp_composer_height(f32::NAN, 800.0), 96.0);
    }
}
