//! Child processes and desktop notifications.

use anyhow::{Context, Result};
use std::ffi::OsString;
use std::process::{Command, Stdio};

/// Spawn the current executable with `args` in a new session so it outlives
/// the calling command.
pub fn spawn_detached(args: &[OsString]) -> Result<()> {
    let exe = std::env::current_exe().context("could not locate supershot executable")?;
    let mut cmd = Command::new(exe);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().context("could not launch supershot helper process")?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Show a desktop notification. Captures are usually started from a
/// keybinding, where stderr is invisible.
pub fn notify(summary: &str, body: &str) {
    let child = Command::new("notify-send")
        .args(["--app-name=SuperShot", "--icon=supershot", "--", summary, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}
