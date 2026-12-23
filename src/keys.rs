//! Layout-independent shortcuts: with an Arabic, Russian, … layout active the
//! same physical keys still trigger the Latin shortcuts.

use gtk4::gdk;
use gtk4::prelude::*;

fn latin(k: gdk::Key) -> Option<char> {
    k.to_unicode().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase())
}

/// The Latin letter or digit for a key press.
pub fn latin_char(keyval: gdk::Key, keycode: u32) -> Option<char> {
    // A Latin layout (QWERTY, QWERTZ, AZERTY, Dvorak) wins as typed.
    if let Some(c) = latin(keyval) {
        return Some(c);
    }
    let keys = gdk::Display::default()?.map_keycode(keycode)?;
    keys.iter().find_map(|(_, k)| latin(*k))
}
