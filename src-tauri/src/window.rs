//! Sizing and placing the main window when the app starts.
//!
//! The window opens with an inner size of 1920×1080 logical pixels, shrunk
//! so the whole window, title bar included, fits the monitor's work area
//! (the screen without the taskbar), and centred in that work area.

use tauri::{Manager, PhysicalPosition, PhysicalSize};

/// The inner size the main window opens at, in logical pixels.
pub const DEFAULT_INNER: (f64, f64) = (1920.0, 1080.0);

/// A rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// Where the main window goes, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub inner_w: u32,
    pub inner_h: u32,
    /// The top-left corner of the outer window, title bar included.
    pub outer_x: i32,
    pub outer_y: i32,
}

/// Fits the default inner size into `work` at `scale`, where `frame` is the
/// outer size minus the inner size (title bar and borders). Each axis is
/// clamped on its own, and the outer window is centred in `work`.
pub fn fit(work: Rect, scale: f64, frame: (u32, u32)) -> Placement {
    let wanted_w = (DEFAULT_INNER.0 * scale).round() as u32;
    let wanted_h = (DEFAULT_INNER.1 * scale).round() as u32;
    let inner_w = wanted_w.min(work.w.saturating_sub(frame.0)).max(1);
    let inner_h = wanted_h.min(work.h.saturating_sub(frame.1)).max(1);
    let outer_w = inner_w + frame.0;
    let outer_h = inner_h + frame.1;
    Placement {
        inner_w,
        inner_h,
        outer_x: work.x + (work.w.saturating_sub(outer_w) / 2) as i32,
        outer_y: work.y + (work.h.saturating_sub(outer_h) / 2) as i32,
    }
}

/// Sizes, places and shows the main window. The window starts hidden (see
/// `tauri.conf.json`) so it never flashes at the wrong size.
pub fn place_main_window(app: &tauri::App) -> tauri::Result<()> {
    let Some(window) = app.get_webview_window("main") else {
        return Ok(());
    };
    let monitor = match window.current_monitor()? {
        Some(m) => Some(m),
        None => window.primary_monitor()?,
    };
    if let Some(monitor) = monitor {
        let area = monitor.work_area();
        let work = Rect {
            x: area.position.x,
            y: area.position.y,
            w: area.size.width,
            h: area.size.height,
        };
        let outer = window.outer_size()?;
        let inner = window.inner_size()?;
        let frame = (
            outer.width.saturating_sub(inner.width),
            outer.height.saturating_sub(inner.height),
        );
        let place = fit(work, monitor.scale_factor(), frame);
        window.set_size(PhysicalSize::new(place.inner_w, place.inner_h))?;
        window.set_position(PhysicalPosition::new(place.outer_x, place.outer_y))?;
    }
    window.show()?;
    window.set_focus()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // A Windows title bar and borders at 100%, roughly.
    const FRAME: (u32, u32) = (16, 39);

    fn fits(work: Rect, frame: (u32, u32), p: Placement) -> bool {
        p.outer_x >= work.x
            && p.outer_y >= work.y
            && p.outer_x + (p.inner_w + frame.0) as i32 <= work.x + work.w as i32
            && p.outer_y + (p.inner_h + frame.1) as i32 <= work.y + work.h as i32
    }

    #[test]
    fn shrinks_on_a_1080p_monitor_with_a_taskbar() {
        let work = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1032,
        };
        let p = fit(work, 1.0, FRAME);
        assert_eq!((p.inner_w, p.inner_h), (1904, 993));
        assert_eq!((p.outer_x, p.outer_y), (0, 0));
        assert!(fits(work, FRAME, p));
    }

    #[test]
    fn keeps_the_default_size_on_a_1440p_monitor_and_centres_it() {
        let work = Rect {
            x: 0,
            y: 0,
            w: 2560,
            h: 1392,
        };
        let p = fit(work, 1.0, FRAME);
        assert_eq!((p.inner_w, p.inner_h), (1920, 1080));
        assert_eq!(p.outer_x, (2560 - 1936) / 2);
        assert_eq!(p.outer_y, (1392 - 1119) / 2);
        assert!(fits(work, FRAME, p));
    }

    #[test]
    fn clamps_on_a_1080p_monitor_at_125_and_150_percent() {
        for scale in [1.25, 1.5] {
            let frame = (
                (FRAME.0 as f64 * scale) as u32,
                (FRAME.1 as f64 * scale) as u32,
            );
            let work = Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: (1080.0 - 48.0 * scale) as u32,
            };
            let p = fit(work, scale, frame);
            assert_eq!(p.inner_w, 1920 - frame.0);
            assert_eq!(p.inner_h, work.h - frame.1);
            assert!(fits(work, frame, p));
        }
    }

    #[test]
    fn fits_unchanged_on_a_4k_monitor_at_150_percent() {
        let frame = (24, 58);
        let work = Rect {
            x: 0,
            y: 0,
            w: 3840,
            h: 2088,
        };
        let p = fit(work, 1.5, frame);
        assert_eq!((p.inner_w, p.inner_h), (2880, 1620));
        assert!(fits(work, frame, p));
    }

    #[test]
    fn centres_inside_a_work_area_with_an_offset() {
        // A taskbar on the left of a second monitor.
        let work = Rect {
            x: 2560 + 48,
            y: 0,
            w: 2560 - 48,
            h: 1440,
        };
        let p = fit(work, 1.0, FRAME);
        assert_eq!((p.inner_w, p.inner_h), (1920, 1080));
        assert_eq!(p.outer_x, work.x + ((work.w - 1936) / 2) as i32);
        assert!(fits(work, FRAME, p));

        // A taskbar along the top, on a small screen.
        let work = Rect {
            x: 0,
            y: 40,
            w: 1366,
            h: 728,
        };
        let p = fit(work, 1.0, FRAME);
        assert_eq!(p.outer_y, 40);
        assert!(fits(work, FRAME, p));
    }
}
