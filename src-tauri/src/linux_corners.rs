//! Rounds the Linux window without a transparent webview.
//!
//! With compositing off, as ours is, WebKitGTK 2.54 drops everything outside the damaged area when
//! a webview that has ever had a transparent background repaints: the window went see-through
//! except for whatever was last hovered or animating. Tauri's `transparent` makes the window and
//! the webview transparent together, so `tauri.linux.conf.json` leaves it off and creates the
//! window hidden; here the window alone gets an alpha channel, its corners are cleared after
//! each draw, and it is shown.

use std::f64::consts::{FRAC_PI_2, PI};

use gtk::{cairo, gdk, glib, prelude::*};
use webkit2gtk::WebViewExt;

/// `#root`'s border-radius in `frontend/src/index.css`.
const RADIUS: f64 = 10.0;

/// Call once, on the main thread, before the window is shown.
pub fn round_and_show(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    // Seen only until the page paints; `#root` covers it from then on. Opaque, or the bug is back.
    window.with_webview(|webview| webview.inner().set_background_color(&gdk::RGBA::BLACK))?;

    let gtk_window = window.gtk_window()?;
    // No alpha visual means no way to cut the corners: leave the window square.
    if let Some(visual) = GtkWindowExt::screen(&gtk_window).and_then(|s| s.rgba_visual()) {
        // A window's visual is fixed when it is realized.
        if gtk_window.is_realized() {
            gtk_window.unrealize();
        }
        gtk_window.set_visual(Some(&visual));
        gtk_window.set_app_paintable(true);
        // `after`, so the webview has drawn by the time the corners are cleared.
        gtk_window.connect_local("draw", true, |args| {
            if let (Ok(window), Ok(cr)) = (args[0].get::<gtk::Widget>(), args[1].get::<cairo::Context>()) {
                let size = (f64::from(window.allocated_width()), f64::from(window.allocated_height()));
                if let Err(e) = clear_corners(&cr, size) {
                    pollis_core::diag!("[window] could not round the corners: {e}");
                }
            }
            Some(glib::Propagation::Proceed.into())
        });
    }
    window.show()
}

/// Clears what lies between the window's rectangle and the same rectangle with rounded corners.
fn clear_corners(cr: &cairo::Context, (w, h): (f64, f64)) -> Result<(), cairo::Error> {
    cr.save()?;
    cr.set_operator(cairo::Operator::Clear);
    cr.set_fill_rule(cairo::FillRule::EvenOdd);
    cr.rectangle(0.0, 0.0, w, h);
    cr.new_sub_path();
    cr.arc(w - RADIUS, RADIUS, RADIUS, -FRAC_PI_2, 0.0);
    cr.arc(w - RADIUS, h - RADIUS, RADIUS, 0.0, FRAC_PI_2);
    cr.arc(RADIUS, h - RADIUS, RADIUS, FRAC_PI_2, PI);
    cr.arc(RADIUS, RADIUS, RADIUS, PI, PI + FRAC_PI_2);
    cr.close_path();
    cr.fill()?;
    cr.restore()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clears_only_the_corners() {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 100, 60).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            clear_corners(&cr, (100.0, 60.0)).unwrap();
        }
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let alpha = |x: usize, y: usize| data[y * stride + x * 4 + 3];
        for (x, y) in [(0, 0), (99, 0), (0, 59), (99, 59)] {
            assert_eq!(alpha(x, y), 0, "corner {x},{y}");
        }
        for (x, y) in [(50, 30), (50, 0), (0, 30), (99, 30), (50, 59), (4, 4)] {
            assert_eq!(alpha(x, y), 255, "inside {x},{y}");
        }
    }
}
