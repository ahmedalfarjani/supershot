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
/// a light page at a larger size much better. Also returns how much larger.
fn prepare(png: &[u8]) -> Result<(Vec<u8>, u32)> {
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
    Ok((out.into_inner(), factor))
}

/// Drop the invisible direction marks Tesseract puts around Arabic.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{c}'))
        .collect::<String>()
        .trim()
        .to_string()
}

/// Run Tesseract over the picture, as plain text or as a table of words.
fn recognise(png: &[u8], table: bool) -> Result<(String, u32)> {
    let langs = languages()?;
    let (image, factor) = prepare(png)?;
    let mut command = Command::new("tesseract");
    command.args(["stdin", "stdout", "-l", &langs]);
    if table {
        command.arg("tsv");
    }
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().context(MISSING)?;
    child.stdin.take().context("tesseract stdin unavailable")?.write_all(&image)?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("Tesseract could not read the picture");
    }
    Ok((String::from_utf8_lossy(&out.stdout).into_owned(), factor))
}

pub fn read_text(png: &[u8]) -> Result<String> {
    Ok(clean(&recognise(png, false)?.0))
}

/// A word and where it is, in the picture's own pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Block, paragraph and line, to put the words back into lines.
    pub line: (u32, u32, u32),
    pub text: String,
}

/// Tesseract sometimes gives an Arabic word a box stretching over its
/// neighbours, so that touching any of them would pick it too. Cut such a box
/// down to its widest part that no smaller word of the line covers.
fn untangle(words: &mut [Word]) {
    let found: Vec<(f64, f64, (u32, u32, u32))> = words.iter().map(|w| (w.x, w.w, w.line)).collect();
    for word in words.iter_mut() {
        let end = word.x + word.w;
        let mut inside: Vec<(f64, f64)> = found
            .iter()
            .filter(|(x, w, line)| {
                let centre = x + w / 2.0;
                *line == word.line && *w < word.w && centre > word.x && centre < end
            })
            .map(|(x, w, _)| (*x, x + w))
            .collect();
        if inside.is_empty() {
            continue;
        }
        inside.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut from, mut best) = (word.x, (word.x, 0.0));
        for (start, stop) in inside.into_iter().chain([(end, end)]) {
            if start - from > best.1 {
                best = (from, start - from);
            }
            from = from.max(stop);
        }
        if best.1 > 0.0 {
            (word.x, word.w) = best;
        }
    }
}

fn parse_words(table: &str, factor: u32) -> Vec<Word> {
    let f = f64::from(factor.max(1));
    table
        .lines()
        .filter_map(|row| {
            let c: Vec<&str> = row.split('\t').collect();
            // Level 5 rows are words; the others describe blocks and lines.
            if c.len() < 12 || c[0] != "5" {
                return None;
            }
            let n = |i: usize| c[i].parse::<u32>().ok();
            let px = |i: usize| c[i].parse::<f64>().ok().map(|v| v / f);
            let text = clean(c[11]);
            if text.is_empty() {
                return None;
            }
            Some(Word { x: px(6)?, y: px(7)?, w: px(8)?, h: px(9)?, line: (n(2)?, n(3)?, n(4)?), text })
        })
        .collect()
}

pub fn read_words(png: &[u8]) -> Result<Vec<Word>> {
    let (table, factor) = recognise(png, true)?;
    let mut words = parse_words(&table, factor);
    untangle(&mut words);
    Ok(words)
}

/// Put chosen words (in reading order) back together, keeping their lines.
pub fn join<'a>(words: impl Iterator<Item = &'a Word>) -> String {
    let mut out = String::new();
    let mut line = None;
    for word in words {
        if line.is_some() {
            out.push(if line == Some(word.line) { ' ' } else { '\n' });
        }
        line = Some(word.line);
        out.push_str(&word.text);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_box_over_its_neighbours_is_cut_back() {
        let word = |x: f64, w: f64| super::Word { x, y: 0.0, w, h: 10.0, line: (1, 1, 1), text: "w".into() };
        let mut words = [word(0.0, 100.0), word(45.0, 15.0), word(65.0, 15.0), word(83.0, 17.0)];
        super::untangle(&mut words);
        assert_eq!((words[0].x, words[0].w), (0.0, 45.0));
        assert_eq!((words[1].x, words[1].w), (45.0, 15.0));
    }

    #[test]
    fn words_are_read_and_joined_by_line() {
        let row = |level: u32, line: u32, x: u32, t: &str| format!("{level}\t1\t1\t1\t{line}\t1\t{x}\t30\t60\t24\t95\t{t}");
        let table = [row(4, 1, 0, ""), row(5, 1, 30, "Hello"), row(5, 1, 120, "world"), row(5, 2, 30, "\u{200f}مرحبا")].join("\n");
        let words = super::parse_words(&table, 3);
        assert_eq!((words.len(), words[0].x, words[0].y, words[0].w), (3, 10.0, 10.0, 20.0));
        assert_eq!(super::join(words.iter()), "Hello world\nمرحبا");
        assert_eq!(super::join(words.iter().skip(1).take(1)), "world");
    }

    #[test]
    fn direction_marks_are_removed() {
        assert_eq!(super::clean("\u{200f}مرحبا\u{200e} hello\n\u{c}"), "مرحبا hello");
    }
}
