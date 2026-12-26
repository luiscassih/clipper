//! Region selector: drag a region or click a monitor.
//! Esc, Ctrl+C or right click cancels.
use gtk::{gdk, glib, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Set when clipper is launched again during the selection.
pub static CANCEL: AtomicBool = AtomicBool::new(false);

/// Outer None: still selecting. Inner None: cancelled.
type Choice = Rc<RefCell<Option<Option<String>>>>;

/// Returns "WxH+X+Y", or None if cancelled.
pub fn select() -> Option<String> {
    let display = gdk::Display::default()?;
    crate::indicator::transparent(&display);
    let choice: Choice = Default::default();
    let mut windows = vec![];

    for monitor in display.monitors().iter::<gdk::Monitor>().flatten() {
        let geo = monitor.geometry();
        let area = gtk::DrawingArea::new();
        area.set_cursor_from_name(Some("crosshair"));
        // x, y, w, h of the drag, local to this monitor
        let rect = Rc::new(Cell::new((0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64)));

        let r = rect.clone();
        area.set_draw_func(move |_, cr, w, h| {
            let (x, y, rw, rh) = r.get();
            let (w, h) = (w as f64, h as f64);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.35);
            cr.rectangle(0.0, 0.0, w, y);
            cr.rectangle(0.0, y + rh, w, h - y - rh);
            cr.rectangle(0.0, y, x, rh);
            cr.rectangle(x + rw, y, w - x - rw, rh);
            let _ = cr.fill();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            if rw > 0.0 && rh > 0.0 {
                cr.set_line_width(1.0);
                cr.rectangle(x, y, rw, rh);
                let _ = cr.stroke();
            }
            cr.set_font_size(16.0);
            cr.move_to(24.0, 40.0);
            let _ = cr.show_text("Drag a region or click for the whole screen  ·  Esc to cancel");
        });

        let drag = gtk::GestureDrag::new();
        let (r, a) = (rect.clone(), area.clone());
        drag.connect_drag_update(move |g, dx, dy| {
            let Some((x0, y0)) = g.start_point() else { return };
            let x1 = (x0 + dx).clamp(0.0, geo.width() as f64);
            let y1 = (y0 + dy).clamp(0.0, geo.height() as f64);
            r.set((x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()));
            a.queue_draw();
        });
        let (r, c) = (rect.clone(), choice.clone());
        drag.connect_drag_end(move |_, _, _| {
            let (x, y, w, h) = r.get();
            let region = if w < 8.0 || h < 8.0 {
                format!("{}x{}+{}+{}", geo.width(), geo.height(), geo.x(), geo.y())
            } else {
                let (x, y) = (geo.x() + x as i32, geo.y() + y as i32);
                format!("{}x{}+{x}+{y}", w as i32, h as i32)
            };
            // the first decision wins: a release must not undo a cancel
            if c.borrow().is_none() {
                c.replace(Some(Some(region)));
            }
        });
        area.add_controller(drag);

        let right = gtk::EventControllerLegacy::new();
        right.set_propagation_phase(gtk::PropagationPhase::Capture);
        let c = choice.clone();
        right.connect_event(move |_, event| {
            let button = event.downcast_ref::<gdk::ButtonEvent>().map(|b| b.button());
            if event.event_type() == gdk::EventType::ButtonPress && button == Some(3) {
                c.replace(Some(None));
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        area.add_controller(right);

        let win = gtk::Window::new();
        win.add_css_class("clipper-overlay");
        win.init_layer_shell();
        win.set_layer(Layer::Overlay);
        win.set_monitor(&monitor);
        win.set_exclusive_zone(-1);
        win.set_keyboard_mode(KeyboardMode::Exclusive);
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            win.set_anchor(edge, true);
        }
        let keys = gtk::EventControllerKey::new();
        let c = choice.clone();
        keys.connect_key_pressed(move |_, key, _, mods| {
            let ctrl_c = key == gdk::Key::c && mods.contains(gdk::ModifierType::CONTROL_MASK);
            if key == gdk::Key::Escape || ctrl_c {
                c.replace(Some(None));
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        win.add_controller(keys);
        // Ask for the keyboard again when the pointer arrives, before any click
        let motion = gtk::EventControllerMotion::new();
        let w = win.downgrade();
        motion.connect_enter(move |_, _, _| {
            if let Some(w) = w.upgrade() {
                w.set_keyboard_mode(KeyboardMode::None);
                w.set_keyboard_mode(KeyboardMode::Exclusive);
                w.present();
            }
        });
        area.add_controller(motion);
        win.set_child(Some(&area));
        win.present();
        windows.push(win);
    }

    // Ctrl+C typed in a terminal that still has focus
    let signals: Vec<glib::SourceId> = [2, 15]
        .into_iter()
        .map(|sig| {
            let c = choice.clone();
            glib::unix_signal_add_local(sig, move || {
                c.replace(Some(None));
                glib::ControlFlow::Continue
            })
        })
        .collect();

    let context = glib::MainContext::default();
    while choice.borrow().is_none() && !windows.is_empty() && !CANCEL.load(Ordering::SeqCst) {
        while context.iteration(false) {}
        std::thread::sleep(Duration::from_millis(10));
    }
    signals.into_iter().for_each(|s| s.remove());
    // Read the result first: destroying a window mid-drag fires drag_end
    let result = choice.take().flatten();
    windows.iter().for_each(|w| w.destroy());
    display.sync();
    while context.iteration(false) {}
    std::thread::sleep(Duration::from_millis(100)); // keep the selector out of the video
    result
}
