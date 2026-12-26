# clipper

A small screen clipping tool for Linux. Select a region or monitor, record it, trim it in a Twitch-like editor and export to mp4, mkv or gif.

## Dependencies (Arch)

```bash
sudo pacman -S --needed base-devel rust gtk4 gtk4-layer-shell dbus ffmpeg \
    gst-plugins-good gst-plugins-bad gst-libav
yay -S gpu-screen-recorder
```

| Package | Used for |
|---|---|
| rust, base-devel | building |
| gtk4, gtk4-layer-shell | editor, selector and overlay |
| dbus | tray icon |
| gpu-screen-recorder | recording |
| ffmpeg | exporting and GIF import |
| gst-plugins-good/bad, gst-libav | video preview |

Optional: `slop` (region selection on X11), `xdg-desktop-portal-gnome` (GNOME), and the AppIndicator extension (tray icon on GNOME).

## Install

```bash
cargo install --path .
```

This installs to `~/.cargo/bin/clipper`. Make sure that folder is in your `PATH`.

On KDE, add a shortcut: System Settings → Keyboard → Shortcuts → add a new command pointing to the full path of `clipper`.

## Usage

```
clipper [--no-audio] [--portal] [--from FILE]
```

- `--no-audio`: record without system audio
- `--portal`: use the system's screen/window picker
- `--from FILE`: edit an existing video or GIF

1. Run `clipper`. Drag to select a region, or click to take the whole monitor. Esc, Ctrl+C, right click or running `clipper` again cancels.
2. Stop with the Stop button, the tray icon, Enter or Ctrl+C in the terminal, or by running `clipper` again.
3. Drag the handles to trim, choose format, quality and size, optionally mute, then export.

A region must stay within one monitor.

## Desktop support

| Desktop | Selection | Indicator |
|---|---|---|
| KDE, Hyprland, niri, Sway | region or monitor | dimmed overlay (region) and tray |
| GNOME | monitor or window (system picker) | tray |
| X11 | region or window (`slop`) | tray |

## Files

- Exports are suggested in `~/Videos/Clips`
- Raw recordings and `recorder.log` are in `~/.cache/clipper`. Recordings are not deleted automatically.
