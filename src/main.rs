mod annot;
mod capture;
mod clipboard;
mod config;
mod editor;
mod hypr;
mod keys;
mod ocr;
mod overlay;
mod pin;
mod proc;
mod shelf;
mod text;
mod ui;

use anyhow::{Context, Result};
use capture::PixelRect;
use config::Config;
use image::RgbaImage;
use std::ffi::OsStr;
use std::fs;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn main() {
    let code = match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("supershot: {e:#}");
            proc::notify("Screenshot failed", &format!("{e:#}"));
            1
        }
    };
    std::process::exit(code);
}

fn run() -> Result<i32> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let delay = take_delay(&mut args)?;
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let first = args.first().map(String::as_str).unwrap_or("region");
    let cfg = Config::load();
    match first {
        "region" | "area" => cmd_select(&cfg, has("--window"), delay)?,
        "window" => cmd_select(&cfg, true, delay)?,
        "previous" => cmd_previous(&cfg, delay)?,
        "full" | "screen" => {
            let mut cfg = cfg;
            cfg.save_after_capture |= has("--save");
            cfg.copy_after_capture |= has("--copy");
            cmd_full(&cfg, delay)?
        }
        "edit" => {
            let file = args.get(1).context("usage: supershot edit <image>")?;
            editor::run_editor(absolute(file)?, has("--card"))?;
        }
        "pin" => {
            let file = args.get(1).context("usage: supershot pin <image>")?;
            shelf::pin(&absolute(file)?)?;
        }
        "restore" => shelf::restore()?,
        "history" => {
            let dir = config::history_dir();
            fs::create_dir_all(&dir)?;
            std::process::Command::new("xdg-open").arg(dir).status().context("could not run xdg-open")?;
        }
        "__shelf" => shelf::run_server()?,
        "doctor" => cmd_doctor(&cfg),
        "-h" | "--help" | "help" => print_help(),
        "-V" | "--version" => println!("supershot {}", env!("CARGO_PKG_VERSION")),
        other if Path::new(other).is_file() => editor::run_editor(absolute(other)?, false)?,
        other => {
            eprintln!("supershot: unknown command '{other}'\n");
            print_help();
            return Ok(2);
        }
    }
    Ok(0)
}

/// Remove `--delay N` from the arguments and return N.
fn take_delay(args: &mut Vec<String>) -> Result<u64> {
    let Some(i) = args.iter().position(|a| a == "--delay") else { return Ok(0) };
    let value = args.get(i + 1).context("--delay needs a number of seconds")?;
    let secs: u64 = value.parse().context("--delay needs a number of seconds")?;
    args.drain(i..=i + 1);
    Ok(secs.min(60))
}

fn absolute(path: impl AsRef<OsStr>) -> Result<PathBuf> {
    std::path::absolute(Path::new(path.as_ref())).context("bad path")
}

/// An exclusive advisory lock, held until the returned file is dropped.
/// `None` when another process already has it.
pub fn lock(name: &str) -> Result<Option<fs::File>> {
    let dir = config::runtime_dir();
    fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let file = fs::File::options().create(true).append(true).open(dir.join(name))?;
    let ok = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    Ok(ok.then_some(file))
}

// ---------------------------------------------------------------------------
// Capture commands
// ---------------------------------------------------------------------------

fn last_area_file() -> PathBuf {
    config::state_dir().join("last-area")
}

fn parse_area(text: &str) -> Option<(String, PixelRect)> {
    let mut f = text.trim().split('\t');
    let monitor = f.next()?.to_string();
    let mut n = || f.next()?.parse::<u32>().ok();
    Some((monitor, PixelRect { x: n()?, y: n()?, w: n()?, h: n()? }))
}

fn countdown(secs: u64) {
    if secs > 0 {
        proc::notify("Screenshot", &format!("Capturing in {secs} seconds"));
        std::thread::sleep(Duration::from_secs(secs));
    }
}

/// Capture a monitor with our cards and pins out of the picture.
fn shoot(monitor: &str) -> Result<RgbaImage> {
    let _hidden = shelf::hide();
    capture::capture_monitor(monitor)
}

fn cmd_select(cfg: &Config, window_mode: bool, delay: u64) -> Result<()> {
    // A second press of the shortcut while selecting does nothing.
    let Some(_lock) = lock("capture.lock")? else { return Ok(()) };
    let hidden = shelf::hide();
    let Some(sel) = overlay::run(window_mode, || drop(hidden))? else {
        return Ok(());
    };
    let r = sel.rect;
    let _ = fs::create_dir_all(config::state_dir());
    let _ = fs::write(last_area_file(), format!("{}\t{}\t{}\t{}\t{}", sel.monitor, r.x, r.y, r.w, r.h));
    let image = if delay > 0 {
        countdown(delay);
        shoot(&sel.monitor)?
    } else {
        sel.image
    };
    deliver(cfg, &capture::crop_pixels(&image, r))
}

fn cmd_previous(cfg: &Config, delay: u64) -> Result<()> {
    let Some(_lock) = lock("capture.lock")? else { return Ok(()) };
    let area = fs::read_to_string(last_area_file()).ok().and_then(|t| parse_area(&t));
    let (monitor, rect) = area.context("there is no previous area yet; take a screenshot first")?;
    countdown(delay);
    deliver(cfg, &capture::crop_pixels(&shoot(&monitor)?, rect))
}

fn cmd_full(cfg: &Config, delay: u64) -> Result<()> {
    let Some(_lock) = lock("capture.lock")? else { return Ok(()) };
    countdown(delay);
    let monitors = hypr::monitors()?;
    let mon = &monitors[hypr::monitor_at(&monitors, hypr::cursor_pos())];
    deliver(cfg, &shoot(&mon.name)?)
}

/// Keep the capture in history, run the after-capture actions and show the card.
/// The file is written first so a failing action never loses the screenshot.
fn deliver(cfg: &Config, image: &RgbaImage) -> Result<()> {
    let png = capture::encode_png(image)?;
    let path = cfg.history_path()?;
    fs::write(&path, &png).with_context(|| format!("could not write {}", path.display()))?;

    let mut saved = None;
    if cfg.save_after_capture {
        match cfg.next_path().and_then(|p| Ok(fs::write(&p, &png).map(|()| p)?)) {
            Ok(p) => saved = Some(p),
            Err(e) => proc::notify("Could not save screenshot", &format!("{e:#}")),
        }
    }
    if cfg.copy_after_capture
        && let Err(e) = clipboard::copy_png(&png)
    {
        proc::notify("Could not copy screenshot", &format!("{e:#}"));
    }
    if let Err(e) = shelf::add(&path, saved.as_deref()) {
        proc::notify("Screenshot kept", &format!("{}\n{e:#}", path.display()));
    }
    cfg.prune_history();
    Ok(())
}

// ---------------------------------------------------------------------------
// Help and doctor
// ---------------------------------------------------------------------------

fn print_help() {
    println!(
        "SuperShot {} — screenshot workflow for Omarchy / Hyprland

CAPTURE:
  supershot [region]        Drag an area; releasing the mouse takes the shot
  supershot window          Click a window (Space switches area/window)
  supershot full            The monitor under the cursor
  supershot previous        The same area as last time
      --delay N             Self-timer, with any capture command
      --copy / --save       With `full`: also copy / save straight away

AFTER A CAPTURE (Quick Access card):
  Drag it into any app, or hover for Copy, Save, Annotate, Pin and Close.
  While hovering: Ctrl+C, Ctrl+S, Ctrl+E, Ctrl+P, Esc.

OTHER:
  supershot restore         Bring back the last closed card
  supershot history         Open the folder of recent captures
  supershot edit <image>    Annotate an image
  supershot pin <image>     Float an image on screen
  supershot doctor          Check dependencies and configuration

EDITOR:
  V P H A L R O T N B       Select, Pen, Highlighter, Arrow, Line, Rect, Ellipse, Text, Number, Censor
  S C G                     Spotlight, Crop, Background
  Enter                     Done          Ctrl+Z / Ctrl+Shift+Z   Undo / Redo
  Ctrl+C / Ctrl+S / Ctrl+P  Copy / Save / Pin

CONFIG (~/.config/supershot/config):
  screenshot_dir, filename_prefix, copy_after_capture, save_after_capture,
  auto_close_seconds, history_limit",
        env!("CARGO_PKG_VERSION")
    );
}

fn cmd_doctor(cfg: &Config) {
    println!("SuperShot {}\n", env!("CARGO_PKG_VERSION"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    for (bin, note) in [
        ("grim", "screen capture"),
        ("wl-copy", "clipboard"),
        ("hyprctl", "monitors and windows"),
        ("notify-send", "error messages"),
    ] {
        match std::env::split_paths(&path).map(|d| d.join(bin)).find(|p| p.is_file()) {
            Some(p) => println!("  [ok]      {bin:<12} {} — {note}", p.display()),
            None => println!("  [MISSING] {bin:<12} — {note}"),
        }
    }
    println!("\n  config      : {}", config::config_file().display());
    println!("  screenshots : {}", cfg.screenshot_dir.display());
    println!("  history     : {}", config::history_dir().display());
    match hypr::monitors() {
        Ok(monitors) => {
            for m in &monitors {
                println!(
                    "  monitor     : {} {:.0}x{:.0} at ({}, {}) scale {}",
                    m.name,
                    m.logical_width(),
                    m.logical_height(),
                    m.x,
                    m.y,
                    m.scale
                );
            }
        }
        Err(e) => println!("  monitors    : could not query Hyprland ({e:#})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_is_removed_from_arguments() {
        let mut args: Vec<String> = ["full", "--delay", "5", "--save"].map(String::from).to_vec();
        assert_eq!(take_delay(&mut args).unwrap(), 5);
        assert_eq!(args, ["full", "--save"]);
        assert!(take_delay(&mut vec!["--delay".to_string()]).is_err());
    }

    #[test]
    fn last_area_round_trip() {
        let (m, r) = parse_area("HDMI-A-1\t1\t2\t3\t4\n").unwrap();
        assert_eq!((m.as_str(), r), ("HDMI-A-1", PixelRect { x: 1, y: 2, w: 3, h: 4 }));
        assert!(parse_area("junk").is_none());
    }
}
