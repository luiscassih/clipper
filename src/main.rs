//! clipper [--no-audio] [--portal] [--from FILE]
//! Run once to record, run again to stop, then trim and export.
mod indicator;
mod selector;

use gtk::{gio, glib, prelude::*};
use std::cell::Cell;
use std::env;
use std::fs::{self, File};
use std::os::unix::process::CommandExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The recorder process, 0 while still selecting.
static PID: AtomicU32 = AtomicU32::new(0);

fn home() -> PathBuf {
    PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
}

fn stamp() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Some(args for -w) or None if the user cancelled.
fn select(force_portal: bool) -> Option<Vec<String>> {
    let portal = Some(vec!["-w".to_string(), "portal".to_string()]);
    if force_portal {
        return portal;
    }
    let wayland = env::var_os("WAYLAND_DISPLAY").is_some();
    if wayland && gtk::init().is_ok() && gtk4_layer_shell::is_supported() {
        let region = selector::select()?;
        return Some(vec!["-w".into(), "region".into(), "-region".into(), region]);
    }
    let (tool, flags): (&str, &[&str]) = if wayland { ("slurp", &["-o"]) } else { ("slop", &[]) };
    match Command::new(tool).args(flags).args(["-f", "%wx%h+%x+%y"]).output() {
        Ok(o) if o.status.success() => {
            let region = String::from_utf8_lossy(&o.stdout).trim().to_string();
            Some(vec!["-w".into(), "region".into(), "-region".into(), region])
        }
        Ok(o) if String::from_utf8_lossy(&o.stderr).contains("cancel") => None,
        Ok(_) if !wayland => None,
        // GNOME has no layer-shell (or slurp is missing): use the system picker
        _ => portal,
    }
}

fn clean_cache(dir: &std::path::Path) {
    let max_age = std::time::Duration::from_secs(3 * 24 * 60 * 60);
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name.starts_with("raw_") || name.starts_with("from_");
        let modified = entry.metadata().and_then(|m| m.modified()).ok();
        let age = modified.and_then(|t| t.elapsed().ok());
        if ours && age.is_some_and(|a| a > max_age) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Blocks until the recording is stopped. Returns the raw file.
fn record(audio: bool, force_portal: bool) -> Result<Option<PathBuf>, String> {
    let runtime = env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let sock = PathBuf::from(runtime).join("clipper.sock");
    if UnixStream::connect(&sock).is_ok() {
        return Ok(None); // connecting stops the running recording
    }
    // Claim the socket before selecting, so there is only ever one instance
    let _ = fs::remove_file(&sock); // stale socket
    let listener = UnixListener::bind(&sock).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        for _ in listener.incoming() {
            match PID.load(Ordering::SeqCst) {
                0 => selector::CANCEL.store(true, Ordering::SeqCst), // still selecting
                // SIGINT makes the recorder finalize the file
                pid => {
                    let _ = Command::new("kill").args(["-INT", &pid.to_string()]).status();
                }
            }
        }
    });
    let target = select(force_portal).filter(|_| !selector::CANCEL.load(Ordering::SeqCst));
    let Some(target) = target else {
        let _ = fs::remove_file(&sock);
        return Ok(None);
    };

    let cache = home().join(".cache/clipper");
    fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    clean_cache(&cache);
    let file = cache.join(format!("raw_{}.mkv", stamp()));
    let log = cache.join("recorder.log");

    let mut cmd = Command::new("gpu-screen-recorder");
    cmd.args(&target).args(["-f", "60"]).arg("-o").arg(&file);
    if audio {
        cmd.args(["-a", "default_output"]);
    }
    let out = File::create(&log).map_err(|e| e.to_string())?;
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(out);
    cmd.process_group(0); // Ctrl+C reaches clipper, which stops the recorder

    let mut child = cmd.spawn().map_err(|e| format!("gpu-screen-recorder: {e}"))?;
    PID.store(child.id(), Ordering::SeqCst);
    let region = target.get(3).map(String::as_str);
    let status = indicator::wait(&mut child, region);
    let _ = fs::remove_file(&sock);
    status.map_err(|e| e.to_string())?;

    if fs::metadata(&file).map(|m| m.len() > 0).unwrap_or(false) {
        Ok(Some(file))
    } else {
        Err(fs::read_to_string(&log).unwrap_or_default())
    }
}

/// Prepares an existing file for the editor. GIFs become a near-lossless mp4,
/// since GTK's video player can't be relied on to seek them.
fn import(path: &str) -> Result<PathBuf, String> {
    let file = PathBuf::from(path);
    if !file.is_file() {
        return Err(format!("No such file: {path}"));
    }
    if !file.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif")) {
        return Ok(file);
    }
    let cache = home().join(".cache/clipper");
    fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let out = cache.join(format!("from_{}.mp4", stamp()));
    let result = Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-i"])
        .arg(&file)
        .args(["-vf", "crop=trunc(iw/2)*2:trunc(ih/2)*2", "-c:v", "libx264"])
        .args(["-crf", "12", "-pix_fmt", "yuv420p"])
        .arg(&out)
        .output()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    if result.status.success() {
        Ok(out)
    } else {
        Err(String::from_utf8_lossy(&result.stderr).into_owned())
    }
}

#[derive(Clone, Copy, Default)]
struct Sel {
    len: f64, // all times in seconds
    start: f64,
    end: f64,
    pos: f64,
    mode: u8, // 1 start, 2 end, 3 move, 4 new
    anchor: f64,
    origin: (f64, f64),
}

const PAD: f64 = 10.0;

fn alert(win: &gtk::ApplicationWindow, message: &str, detail: &str) {
    gtk::AlertDialog::builder().message(message).detail(detail).build().show(Some(win));
}

fn ffmpeg_args(src: &str, out: &str, s: Sel, ext: &str, q: usize, height: u32, mute: bool) -> Vec<String> {
    let mut a: Vec<String> = ["-y", "-v", "error", "-ss"].map(String::from).to_vec();
    a.extend([s.start.to_string(), "-i".into(), src.into(), "-t".into(), (s.end - s.start).to_string()]);
    let mut add = |items: &[&str]| a.extend(items.iter().map(|i| i.to_string()));
    if ext == "gif" {
        let scale = if height == 0 {
            String::new()
        } else {
            format!("scale=-2:'min(ih,{height})':flags=lanczos,")
        };
        let fps = [30, 15, 10][q];
        add(&["-filter_complex", &format!("fps={fps},{scale}split[a][b];[a]palettegen[p];[b][p]paletteuse")]);
    } else {
        let vf = if height == 0 {
            "crop=trunc(iw/2)*2:trunc(ih/2)*2".to_string()
        } else {
            format!("scale=-2:'trunc(min(ih,{height})/2)*2'")
        };
        add(&["-map", "0:v:0", "-map", "0:a?", "-vf", &vf, "-c:v", "libx264"]);
        add(&["-crf", ["18", "23", "30"][q], "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "160k"]);
        if ext == "mp4" {
            add(&["-movflags", "+faststart"]);
        }
    }
    if mute {
        a.push("-an".into());
    }
    a.push(out.into());
    a
}

fn editor(app: &gtk::Application, src: PathBuf) {
    let media = gtk::MediaFile::for_filename(&src);
    let video = gtk::Picture::for_paintable(&media);
    video.set_vexpand(true);
    let line = gtk::DrawingArea::builder().content_height(56).build();
    let sel = Rc::new(Cell::new(Sel::default()));

    let s = sel.clone();
    line.set_draw_func(move |_, cr, w, _| {
        let s = s.get();
        let x = |t: f64| PAD + (w as f64 - 2.0 * PAD) * t / s.len.max(0.001);
        let rect = |rgb: (f64, f64, f64), x: f64, y: f64, w: f64, h: f64| {
            cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
            cr.rectangle(x, y, w, h);
            let _ = cr.fill();
        };
        rect((0.23, 0.23, 0.26), PAD, 12.0, w as f64 - 2.0 * PAD, 32.0);
        rect((0.39, 0.25, 0.65), x(s.start), 12.0, x(s.end) - x(s.start), 32.0);
        for h in [s.start, s.end] {
            rect((0.75, 0.58, 1.0), x(h) - 4.0, 6.0, 8.0, 44.0);
        }
        rect((1.0, 1.0, 1.0), x(s.pos) - 1.0, 8.0, 2.0, 40.0);
    });

    let drag = gtk::GestureDrag::new();
    let (s, m, area) = (sel.clone(), media.clone(), line.clone());
    drag.connect_drag_begin(move |_, x, _| {
        let mut v = s.get();
        let span = area.width() as f64 - 2.0 * PAD;
        let t = ((x - PAD) / span).clamp(0.0, 1.0) * v.len;
        let px = |t: f64| PAD + span * t / v.len.max(0.001);
        v.mode = if (x - px(v.start)).abs() < 10.0 {
            1
        } else if (x - px(v.end)).abs() < 10.0 {
            2
        } else if t > v.start && t < v.end {
            3
        } else {
            4
        };
        v.anchor = t;
        v.origin = (v.start, v.end);
        s.set(v);
        m.seek((t * 1e6) as i64);
    });
    let (s, m, area) = (sel.clone(), media.clone(), line.clone());
    drag.connect_drag_update(move |g, dx, _| {
        let Some((x0, _)) = g.start_point() else { return };
        let mut v = s.get();
        if dx.abs() < 2.0 {
            return;
        }
        let span = area.width() as f64 - 2.0 * PAD;
        let t = ((x0 + dx - PAD) / span).clamp(0.0, 1.0) * v.len;
        let gap = v.len.min(0.2);
        match v.mode {
            1 => v.start = t.min(v.end - gap).max(0.0),
            2 => v.end = t.max(v.start + gap).min(v.len),
            3 => {
                let d = (t - v.anchor).max(-v.origin.0).min(v.len - v.origin.1);
                (v.start, v.end) = (v.origin.0 + d, v.origin.1 + d);
            }
            _ => {
                v.start = t.min(v.anchor).min(v.len - gap);
                v.end = t.max(v.anchor).max(v.start + gap);
            }
        }
        s.set(v);
        m.seek(((if v.mode == 2 { v.end } else { v.start }) * 1e6) as i64);
        area.queue_draw();
    });
    line.add_controller(drag);

    let play = gtk::Button::with_label("Play / Pause");
    let label = gtk::Label::new(None);
    label.set_hexpand(true);
    let format = gtk::DropDown::from_strings(&["mp4", "mkv", "gif"]);
    let quality = gtk::DropDown::from_strings(&["High", "Medium", "Low"]);
    let size = gtk::DropDown::from_strings(&["Original", "1080p", "720p", "480p"]);
    let export = gtk::Button::with_label("Export…");
    let mute = gtk::CheckButton::with_label("Mute audio");
    let m = media.clone();
    mute.connect_toggled(move |b| m.set_muted(b.is_active()));

    let (s, m) = (sel.clone(), media.clone());
    play.connect_clicked(move |_| {
        let v = s.get();
        if m.is_playing() {
            m.pause();
        } else {
            let pos = m.timestamp() as f64 / 1e6;
            if pos < v.start || pos >= v.end {
                m.seek((v.start * 1e6) as i64);
            }
            m.play();
        }
    });

    let (s, m, area, l) = (sel.clone(), media.clone(), line.clone(), label.clone());
    glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
        let mut v = s.get();
        if v.len == 0.0 && m.duration() > 0 {
            v.len = m.duration() as f64 / 1e6;
            v.end = v.len;
        }
        v.pos = m.timestamp() as f64 / 1e6;
        s.set(v);
        if m.is_playing() && v.len > 0.0 && v.pos >= v.end - 0.05 {
            m.seek((v.start * 1e6) as i64); // loop the selection
        }
        l.set_text(&format!("{:.1}s – {:.1}s  ({:.1}s)", v.start, v.end, v.end - v.start));
        area.queue_draw();
        glib::ControlFlow::Continue
    });

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(&play);
    row.append(&label);
    row.append(&mute);
    row.append(&format);
    row.append(&quality);
    row.append(&size);
    row.append(&export);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
    root.set_margin_top(8);
    root.set_margin_bottom(8);
    root.set_margin_start(8);
    root.set_margin_end(8);
    root.append(&video);
    root.append(&line);
    root.append(&row);
    let win = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Clipper")
        .default_width(960)
        .default_height(660)
        .child(&root)
        .build();

    let w = win.clone();
    export.connect_clicked(move |button| {
        let v = sel.get();
        if v.len == 0.0 {
            return;
        }
        let ext = ["mp4", "mkv", "gif"][format.selected() as usize];
        let q = quality.selected() as usize;
        let height = [0, 1080, 720, 480][size.selected() as usize];
        let muted = mute.is_active();
        let folder = home().join("Videos/Clips");
        let _ = fs::create_dir_all(&folder);
        let dialog = gtk::FileDialog::builder()
            .initial_folder(&gio::File::for_path(&folder))
            .initial_name(format!("clip_{}.{ext}", stamp()))
            .build();
        let (win, button, src) = (w.clone(), button.clone(), src.to_string_lossy().into_owned());
        dialog.save(Some(&w), gio::Cancellable::NONE, move |res| {
            let Some(mut out) = res.ok().and_then(|f| f.path()) else { return };
            if out.extension().map_or(true, |e| e != ext) {
                out.as_mut_os_string().push(format!(".{ext}"));
            }
            let out = out.to_string_lossy().into_owned();
            let args = ffmpeg_args(&src, &out, v, ext, q, height, muted);
            button.set_sensitive(false);
            button.set_label("Exporting…");
            glib::spawn_future_local(async move {
                let result = gio::spawn_blocking(move || Command::new("ffmpeg").args(args).output()).await;
                button.set_sensitive(true);
                button.set_label("Export…");
                match result {
                    Ok(Ok(o)) if o.status.success() => alert(&win, "Saved", &out),
                    Ok(Ok(o)) => alert(&win, "Export failed", &String::from_utf8_lossy(&o.stderr)),
                    Ok(Err(e)) => alert(&win, "Could not run ffmpeg", &e.to_string()),
                    Err(_) => alert(&win, "Export failed", "The export thread crashed"),
                }
            });
        });
    });
    win.present();
    media.play();
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    // a typo or an outdated build must not silently start a recording
    let known = ["--from", "--open", "--no-audio", "--portal"];
    if let Some(bad) = args.iter().find(|a| a.starts_with("--") && !known.contains(&a.as_str())) {
        eprintln!("clipper: unknown option {bad}\nusage: clipper [--no-audio] [--portal] [--from FILE]");
        std::process::exit(2);
    }
    // --open is the older name for --from
    let from = args.iter().position(|a| a == "--from" || a == "--open");
    let result = match from {
        Some(i) => match args.get(i + 1) {
            Some(path) => import(path).map(Some),
            None => Err("--from needs a file".to_string()),
        },
        None => record(!has("--no-audio"), has("--portal")),
    };
    let (src, problem) = match result {
        Ok(Some(f)) => (Some(f), String::new()),
        Ok(None) => return,
        Err(e) => {
            eprintln!("clipper: {e}");
            (None, e)
        }
    };
    let app = gtk::Application::builder()
        .application_id("dev.local.clipper")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| match &src {
        Some(f) => editor(app, f.clone()),
        None => {
            let win = gtk::ApplicationWindow::builder().application(app).title("Clipper").build();
            win.present();
            alert(&win, "Clipper failed", &problem);
        }
    });
    app.run_with_args::<&str>(&[]);
}
