//! Clipboard integration through `wl-copy` (wl-clipboard).

use anyhow::{Context, Result, bail};
use std::io::Write;
use std::process::{Command, Stdio};

/// Copy PNG bytes to the Wayland clipboard as `image/png`.
pub fn copy_png(png: &[u8]) -> Result<()> {
    copy("image/png", png)
}

pub fn copy_text(text: &str) -> Result<()> {
    copy("text/plain;charset=utf-8", text.as_bytes())
}

fn copy(mime: &str, data: &[u8]) -> Result<()> {
    let mut child = Command::new("wl-copy")
        .args(["--type", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("failed to run wl-copy (install wl-clipboard)")?;
    {
        let mut stdin = child.stdin.take().context("wl-copy stdin unavailable")?;
        stdin.write_all(data).context("writing to wl-copy")?;
    }
    // wl-copy forks a background server that keeps serving the selection; only
    // wait for the short-lived parent. Do not capture pipes (the daemon would
    // keep them open and waiting for EOF would hang).
    let status = child.wait().context("waiting for wl-copy")?;
    if !status.success() {
        bail!("wl-copy failed (exit {:?})", status.code());
    }
    Ok(())
}
