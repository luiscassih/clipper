//! What you see (tray, dimmed overlay) and how you stop while recording.
use gtk::{cairo, gdk, glib, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::io::{self, IsTerminal};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

fn stop(pid: &str) {
    let _ = Command::new("kill").args(["-INT", pid]).status();
}

struct Tray(String);

impl ksni::Tray for Tray {
    fn id(&self) -> String { "clipper".into() }
    fn title(&self) -> String { "Clipper: recording".into() }
    fn icon_name(&self) -> String { "media-record".into() }
    fn activate(&mut self, _x: i32, _y: i32) { stop(&self.0) }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![ksni::menu::StandardItem {
            label: "Stop recording".into(),
            activate: Box::new(|t: &mut Self| stop(&t.0)),
            ..Default::default()
        }
        .into()]
    }
}

/// "WxH+X+Y" -> [x, y, w, h]
fn parse(region: &str) -> Option<[i32; 4]> {
    let v: Vec<i32> = region.split(['x', '+']).filter_map(|n| n.parse().ok()).collect();
    (v.len() == 4).then(|| [v[2], v[3], v[0], v[1]])
}

/// Top-left of the REC panel on this monitor, outside the region. None if it doesn't fit.
fn panel(geo: &gdk::Rectangle, [x, y, w, h]: [i32; 4]) -> Option<(f64, f64)> {
    let (cx, cy) = (x + w / 2 - geo.x(), y + h / 2 - geo.y());
    if cx < 0 || cy < 0 || cx >= geo.width() || cy >= geo.height() {
        return None; // the region is on another monitor
    }
    let (x, y) = (x - geo.x(), y - geo.y());
    let top = if y >= 44 {
        y - 40
    } else if geo.height() - (y + h) >= 44 {
        y + h + 10
    } else {
        return None;
    };
    Some((x.min(geo.width() - 190).max(0) as f64, top as f64))
}

/// Lets our layer-shell windows be see-through whatever the GTK theme says.
pub fn transparent(display: &gdk::Display) {
    let css = gtk::CssProvider::new();
    css.load_from_data("window.clipper-overlay { background: none; background-color: transparent; box-shadow: none; }");
    gtk::style_context_add_provider_for_display(display, &css, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
}

fn overlays(region: [i32; 4], start: Instant, pid: &str) -> Vec<(gtk::Window, gtk::DrawingArea)> {
    let Some(display) = gdk::Display::default() else { return vec![] };
    let monitors: Vec<gdk::Monitor> = display.monitors().iter().flatten().collect();
    let full = monitors.iter().any(|m| {
        let g = m.geometry();
        [g.x(), g.y(), g.width(), g.height()] == region
    });
    if full || !gtk4_layer_shell::is_supported() {
        return vec![]; // the tray icon is the indicator
    }
    transparent(&display);

    monitors.iter().map(|monitor| {
        let geo = monitor.geometry();
        let area = gtk::DrawingArea::new();
        let spot = panel(&geo, region);
        area.set_draw_func(move |_, cr, w, h| {
            let (w, h) = (w as f64, h as f64);
            let [x, y, rw, rh] = region;
            let (x, y, rw, rh) = ((x - geo.x()) as f64, (y - geo.y()) as f64, rw as f64, rh as f64);
            let (l, r) = (x.clamp(0.0, w), (x + rw).clamp(0.0, w));
            let (t, b) = (y.clamp(0.0, h), (y + rh).clamp(0.0, h));
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.35);
            cr.rectangle(0.0, 0.0, w, t);
            cr.rectangle(0.0, b, w, h - b);
            cr.rectangle(0.0, t, l, b - t);
            cr.rectangle(r, t, w - r, b - t);
            let _ = cr.fill();
            if r <= l || b <= t {
                return; // region is on another monitor
            }
            let secs = start.elapsed().as_secs_f64();
            // pulsing border, kept just outside the recorded pixels
            cr.set_source_rgba(1.0, 0.25, 0.3, 0.6 + 0.35 * (secs * 3.0).sin());
            cr.set_line_width(2.0);
            cr.rectangle(x - 3.0, y - 3.0, rw + 6.0, rh + 6.0);
            let _ = cr.stroke();
            let Some((px, py)) = spot else { return };
            cr.set_source_rgba(0.08, 0.08, 0.1, 0.9);
            cr.rectangle(px, py, 190.0, 30.0);
            let _ = cr.fill();
            cr.set_source_rgb(1.0, 0.25, 0.3);
            cr.arc(px + 14.0, py + 15.0, 5.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            cr.rectangle(px + 110.0, py + 3.0, 77.0, 24.0); // the button
            let _ = cr.fill();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.rectangle(px + 120.0, py + 10.0, 10.0, 10.0); // stop square
            let _ = cr.fill();
            cr.set_font_size(14.0);
            let s = secs as u64;
            cr.move_to(px + 27.0, py + 20.0);
            let _ = cr.show_text(&format!("REC {:02}:{:02}", s / 60, s % 60));
            cr.move_to(px + 138.0, py + 20.0);
            let _ = cr.show_text("Stop");
        });

        let win = gtk::Window::new();
        win.add_css_class("clipper-overlay");
        win.init_layer_shell();
        win.set_layer(Layer::Overlay);
        win.set_monitor(monitor);
        win.set_exclusive_zone(-1);
        win.set_keyboard_mode(KeyboardMode::None);
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            win.set_anchor(edge, true);
        }
        win.set_child(Some(&area));
        // Only the button takes clicks; everything else passes through
        let input = match spot {
            Some((px, py)) => {
                let button = cairo::RectangleInt::new(px as i32 + 110, py as i32 + 3, 77, 24);
                let click = gtk::GestureClick::new();
                let pid = pid.to_string();
                click.connect_released(move |_, _, _, _| stop(&pid));
                area.add_controller(click);
                area.set_cursor_from_name(Some("pointer"));
                cairo::Region::create_rectangle(&button)
            }
            None => cairo::Region::create(),
        };
        win.present();
        if let Some(surface) = win.surface() {
            surface.set_input_region(&input);
        }
        (win, area)
    })
    .collect()
}

/// Shows the indicators and blocks until the recorder exits.
pub fn wait(child: &mut Child, region: Option<&str>) -> io::Result<()> {
    let pid = child.id().to_string();
    let service = ksni::TrayService::new(Tray(pid.clone()));
    let tray = service.handle();
    service.spawn();

    let windows = match region.and_then(parse) {
        Some(r) if gtk::init().is_ok() => overlays(r, Instant::now(), &pid),
        _ => vec![],
    };

    // Ctrl+C, kill and closing the terminal all finish the recording properly
    let signals: Vec<glib::SourceId> = [2, 15, 1]
        .into_iter()
        .map(|sig| {
            let pid = pid.clone();
            glib::unix_signal_add_local(sig, move || {
                stop(&pid);
                glib::ControlFlow::Continue
            })
        })
        .collect();

    if io::stdin().is_terminal() {
        eprintln!("● Recording. Press Enter or Ctrl+C to stop.");
        let pid = pid.clone();
        std::thread::spawn(move || {
            if io::stdin().read_line(&mut String::new()).is_ok() {
                stop(&pid);
            }
        });
    }

    let context = glib::MainContext::default();
    while child.try_wait()?.is_none() {
        while context.iteration(false) {}
        for (_, area) in &windows {
            area.queue_draw();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for (win, _) in windows {
        win.destroy();
    }
    signals.into_iter().for_each(|s| s.remove());
    while context.iteration(false) {}
    tray.shutdown();
    Ok(())
}
