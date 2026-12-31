//! Thin helpers around `hyprctl` for monitor / cursor / client information.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::process::Command;

#[derive(Debug, Clone, Deserialize)]
pub struct WorkspaceRef {
    #[serde(default)]
    pub id: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Monitor {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    #[serde(default = "one")]
    pub scale: f64,
    #[serde(default)]
    pub focused: bool,
    /// Wayland output transform; odd values are rotated by 90 or 270 degrees.
    #[serde(default)]
    pub transform: u8,
    #[serde(default)]
    pub active_workspace: Option<WorkspaceRef>,
}

fn one() -> f64 {
    1.0
}

impl Monitor {
    /// Width in the compositor's logical layout coordinates. Hyprland reports
    /// the mode size, so a rotated monitor swaps the axes.
    pub fn logical_width(&self) -> f64 {
        let px = if self.transform % 2 == 1 { self.height } else { self.width };
        px as f64 / self.scale.max(0.01)
    }
    /// Height in the compositor's logical layout coordinates.
    pub fn logical_height(&self) -> f64 {
        let px = if self.transform % 2 == 1 { self.width } else { self.height };
        px as f64 / self.scale.max(0.01)
    }
    pub fn right(&self) -> f64 {
        self.x as f64 + self.logical_width()
    }
    pub fn bottom(&self) -> f64 {
        self.y as f64 + self.logical_height()
    }
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x as f64 && x < self.right() && y >= self.y as f64 && y < self.bottom()
    }
}

#[derive(Debug, Clone)]
pub struct Client {
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub workspace_id: i64,
    pub focus_history_id: i64,
    pub mapped: bool,
    pub hidden: bool,
}

impl Client {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

fn run_hypr(args: &[&str]) -> Result<String> {
    let out = Command::new("hyprctl")
        .args(args)
        .output()
        .context("failed to run hyprctl (is Hyprland running?)")?;
    if !out.status.success() {
        anyhow::bail!("hyprctl {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Ask Hyprland to float and centre the editor, so it opens over the other
/// windows instead of splitting the screen. The rule is named, so repeating it
/// replaces it, and it lasts until Hyprland reloads. Nothing is written to the
/// user's configuration.
pub fn float_editor() {
    let rule = r#"hl.window_rule({ name = "supershot-editor", match = { class = "^(dev\\.supershot\\.Editor|supershot)$" }, float = true, center = true, opacity = "1 1" })"#;
    let _ = run_hypr(&["eval", rule]);
}

pub fn monitors() -> Result<Vec<Monitor>> {
    let raw = run_hypr(&["monitors", "-j"])?;
    let list: Vec<Monitor> = serde_json::from_str(&raw).context("bad hyprctl monitors output")?;
    anyhow::ensure!(!list.is_empty(), "Hyprland reported no monitors");
    Ok(list)
}

pub fn cursor_pos() -> Option<(f64, f64)> {
    let raw = run_hypr(&["cursorpos"]).ok()?;
    let (x, y) = raw.trim().split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// Returns the monitor that contains the given global point, falling back to
/// the focused monitor and then to the first monitor.
pub fn monitor_at(monitors: &[Monitor], point: Option<(f64, f64)>) -> usize {
    if let Some((x, y)) = point
        && let Some(i) = monitors.iter().position(|m| m.contains(x, y))
    {
        return i;
    }
    if let Some(i) = monitors.iter().position(|m| m.focused) {
        return i;
    }
    0
}

pub fn clients() -> Vec<Client> {
    let Ok(raw) = run_hypr(&["clients", "-j"]) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in value.as_array().cloned().unwrap_or_default() {
        let num = |v: &serde_json::Value| v.as_i64().unwrap_or(0);
        let at = c.get("at").and_then(|v| v.as_array());
        let size = c.get("size").and_then(|v| v.as_array());
        let (Some(at), Some(size)) = (at, size) else { continue };
        let (Some(ax), Some(ay)) = (at.first().and_then(|v| v.as_i64()), at.get(1).and_then(|v| v.as_i64())) else {
            continue;
        };
        let (Some(sw), Some(sh)) = (size.first().and_then(|v| v.as_i64()), size.get(1).and_then(|v| v.as_i64())) else {
            continue;
        };
        out.push(Client {
            title: c.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            x: ax as i32,
            y: ay as i32,
            w: sw as i32,
            h: sh as i32,
            workspace_id: c.get("workspace").map(|w| num(w.get("id").unwrap_or(&serde_json::Value::Null))).unwrap_or(-1),
            focus_history_id: c.get("focusHistoryID").and_then(|v| v.as_i64()).unwrap_or(i64::MAX),
            mapped: c.get("mapped").and_then(|v| v.as_bool()).unwrap_or(true),
            hidden: c.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_monitor_swaps_axes() {
        let m: Monitor = serde_json::from_str(
            r#"{"name":"A","x":0,"y":0,"width":1920,"height":1080,"scale":1.0,"transform":1}"#,
        )
        .unwrap();
        assert_eq!((m.logical_width(), m.logical_height()), (1080.0, 1920.0));
    }
}
