//! Configuration, paths and file naming for SuperShot.

use anyhow::{Context, Result};
use chrono::Local;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Config {
    pub screenshot_dir: PathBuf,
    pub filename_prefix: String,
    /// Also copy every new capture to the clipboard.
    pub copy_after_capture: bool,
    /// Also save every new capture into `screenshot_dir`.
    pub save_after_capture: bool,
    /// Close Quick Access cards after this many seconds (0 = never).
    pub auto_close_seconds: u32,
    /// Number of captures kept in the history folder.
    pub history_limit: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            screenshot_dir: default_screenshot_dir(),
            filename_prefix: "SuperShot".to_string(),
            copy_after_capture: false,
            save_after_capture: false,
            auto_close_seconds: 0,
            history_limit: 100,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut cfg = Self::default();
        if let Ok(text) = fs::read_to_string(config_file()) {
            cfg.apply(&text);
        }
        if let Ok(dir) = env::var("SUPERSHOT_SCREENSHOT_DIR")
            && !dir.trim().is_empty()
        {
            cfg.screenshot_dir = expand_tilde(dir.trim());
        }
        cfg
    }

    fn apply(&mut self, text: &str) {
        let flag = |v: &str| matches!(v, "true" | "1" | "yes" | "on");
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim().trim_matches('"');
            match k.trim() {
                "screenshot_dir" if !v.is_empty() => self.screenshot_dir = expand_tilde(v),
                "filename_prefix" if !v.is_empty() => self.filename_prefix = v.replace('/', "-"),
                "copy_after_capture" => self.copy_after_capture = flag(v),
                "save_after_capture" => self.save_after_capture = flag(v),
                "auto_close_seconds" => self.auto_close_seconds = v.parse().unwrap_or(0),
                "history_limit" => self.history_limit = v.parse().unwrap_or(100).max(1),
                _ => {}
            }
        }
    }

    /// Next free file path in the screenshot folder.
    pub fn next_path(&self) -> Result<PathBuf> {
        free_path(&self.screenshot_dir, &self.filename_prefix)
    }

    /// Next free path for a new capture in the history folder.
    pub fn history_path(&self) -> Result<PathBuf> {
        free_path(&history_dir(), &self.filename_prefix)
    }

    /// Delete the oldest history captures beyond `history_limit`.
    pub fn prune_history(&self) {
        let Ok(entries) = fs::read_dir(history_dir()) else { return };
        let mut files: Vec<_> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "png"))
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, path) in files.into_iter().skip(self.history_limit) {
            let _ = fs::remove_file(path);
        }
    }
}

fn free_path(dir: &Path, prefix: &str) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let base = format!("{prefix} {}", Local::now().format("%Y-%m-%d at %H.%M.%S"));
    let mut path = dir.join(format!("{base}.png"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{base} ({n}).png"));
        n += 1;
    }
    Ok(path)
}

pub fn expand_tilde(input: &str) -> PathBuf {
    if input == "~" {
        home_dir()
    } else if let Some(rest) = input.strip_prefix("~/") {
        home_dir().join(rest)
    } else {
        PathBuf::from(input)
    }
}

pub fn home_dir() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| home_dir().join(fallback))
}

pub fn config_file() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config").join("supershot").join("config")
}

/// Durable state: capture history and the last selected area.
pub fn state_dir() -> PathBuf {
    xdg_dir("XDG_STATE_HOME", ".local/state").join("supershot")
}

pub fn history_dir() -> PathBuf {
    state_dir().join("history")
}

/// `$XDG_PICTURES_DIR/Screenshots` (environment, then user-dirs.dirs), else
/// `~/Pictures/Screenshots`.
pub fn default_screenshot_dir() -> PathBuf {
    let pictures = env::var("XDG_PICTURES_DIR")
        .ok()
        .filter(|v| !v.is_empty())
        .map(|v| expand_tilde(&v))
        .or_else(user_dirs_pictures)
        .unwrap_or_else(|| home_dir().join("Pictures"));
    pictures.join("Screenshots")
}

fn user_dirs_pictures() -> Option<PathBuf> {
    let file = xdg_dir("XDG_CONFIG_HOME", ".config").join("user-dirs.dirs");
    let text = fs::read_to_string(file).ok()?;
    let value = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("XDG_PICTURES_DIR="))?
        .trim()
        .trim_matches('"');
    if let Some(rest) = value.strip_prefix("$HOME") {
        Some(home_dir().join(rest.trim_start_matches('/')))
    } else {
        (!value.is_empty()).then(|| PathBuf::from(value))
    }
}

/// Short-lived files: the Quick Access socket and the capture lock.
pub fn runtime_dir() -> PathBuf {
    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| {
            env::temp_dir().join(format!("supershot-{}", env::var("USER").unwrap_or_else(|_| "user".into())))
        });
    base.join("supershot")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_expansion() {
        let home = home_dir();
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/Pictures"), home.join("Pictures"));
        assert_eq!(expand_tilde("/abs/path"), PathBuf::from("/abs/path"));
        assert_eq!(expand_tilde("relative"), PathBuf::from("relative"));
    }

    #[test]
    fn free_path_avoids_collisions() {
        let dir = std::env::temp_dir().join(format!("supershot-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let p1 = free_path(&dir, "UnitTest").unwrap();
        assert!(p1.starts_with(&dir));
        assert!(p1.file_name().unwrap().to_string_lossy().starts_with("UnitTest 20"));
        fs::write(&p1, b"x").unwrap();
        let p2 = free_path(&dir, "UnitTest").unwrap();
        assert_ne!(p1, p2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_lines_are_applied() {
        let mut cfg = Config::default();
        assert!(!cfg.copy_after_capture && !cfg.save_after_capture);
        cfg.apply("# c\ncopy_after_capture = true\nauto_close_seconds=8\nfilename_prefix = a/b\nhistory_limit = 0\nunknown = 1\n");
        assert!(cfg.copy_after_capture);
        assert_eq!(cfg.auto_close_seconds, 8);
        assert_eq!(cfg.filename_prefix, "a-b");
        assert_eq!(cfg.history_limit, 1);
    }
}
