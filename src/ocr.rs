//! "Copy text": read the words in a picture with Tesseract, on this machine.

use anyhow::{Context, Result, bail};
use std::io::{Cursor, Write};
use std::process::{Command, Stdio};

const MISSING: &str = "Install tesseract, tesseract-data-eng and tesseract-data-ara to copy text";

/// The languages SuperShot reads, limited to those installed.
fn languages() -> Result<String> {
    let out = Command::new("tesseract").arg("--list-langs").output().context(MISSING)?;
    let listed = String::from_utf8_lossy(&out.stdout);
    let found: Vec<&str> = ["eng", "ara"].into_iter().filter(|l| listed.lines().any(|x| x == *l)).collect();
    if found.is_empty() {
        bail!(MISSING);
    }
    Ok(found.join("+"))
}

/// Screen text is small and often light on dark; Tesseract reads dark text on
/// a light page at a larger size much better.
fn prepare(png: &[u8]) -> Result<Vec<u8>> {
    let gray = image::load_from_memory(png)?.to_luma8();
    let (w, h) = gray.dimensions();
    let factor = match u64::from(w) * u64::from(h) {
        0..500_000 => 3,
        500_000..4_000_000 => 2,
        _ => 1,
    };
    let mut big = image::imageops::resize(&gray, w * factor, h * factor, image::imageops::FilterType::CatmullRom);
    let total: u64 = big.pixels().map(|p| u64::from(p.0[0])).sum();
    if total < 128 * u64::from(big.width()) * u64::from(big.height()) {
        image::imageops::invert(&mut big);
    }
    let mut out = Cursor::new(Vec::new());
    big.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// Drop the invisible direction marks Tesseract puts around Arabic.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{c}'))
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn read_text(png: &[u8]) -> Result<String> {
    let langs = languages()?;
    let image = prepare(png)?;
    let mut child = Command::new("tesseract")
        .args(["stdin", "stdout", "-l", &langs])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context(MISSING)?;
    child.stdin.take().context("tesseract stdin unavailable")?.write_all(&image)?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("Tesseract could not read the picture");
    }
    Ok(clean(&String::from_utf8_lossy(&out.stdout)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn direction_marks_are_removed() {
        assert_eq!(super::clean("\u{200f}مرحبا\u{200e} hello\n\u{c}"), "مرحبا hello");
    }
}
