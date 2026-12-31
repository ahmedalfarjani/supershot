<p align="center">
  <img src="docs/icon.png" width="200" alt="SuperShot icon">
</p>

<h1 align="center">SuperShot</h1>

<p align="center">
  Take a screenshot. A small card appears in the corner.<br>
  <b>Copy</b> it, <b>save</b> it, <b>annotate</b> it, <b>pin</b> it, or <b>drag it</b> straight into another app.
</p>

[![SuperShot demo: take a screenshot, then use the card](docs/demo.gif)](docs/demo.mp4)

*Click the preview to watch the full video.*

## The workflow

1. Press your shortcut. The screen freezes and you get a crosshair with a magnifier and a size label.
2. Drag an area. Releasing the mouse takes the screenshot.
3. A **Quick Access card** appears at the bottom left. Each screen has its own stack: the first shot stays at the bottom and each new one goes above it, and they are never part of the next screenshot.
4. Use the card:
   - Drag it into a browser, chat app or file manager. The card leaves the corner while you hold it, so you can drop onto what is behind it. It closes after a successful drop and returns to its place if nothing takes it.
   - Hover for **Copy**, **Save**, **Annotate**, **Pin** and **Close**. Double-click also annotates.
   - While hovering: `Ctrl+C`, `Ctrl+S`, `Ctrl+E`, `Ctrl+P`, `Esc`.
5. Closed a card by mistake? `supershot restore` brings it back.

Nothing is copied or saved until you ask (see [Configuration](#configuration) to change that). Every capture is also kept in a history folder (`supershot history`).

## Commands

```bash
supershot                  # drag an area (same as `supershot region`)
supershot window           # click a window; Space switches between area and window
supershot full             # the monitor under the cursor (--copy / --save to do it at once)
supershot previous         # the same area as last time
supershot region --delay 5 # self-timer (works with every capture command)
supershot restore          # bring back the last closed card
supershot history          # open the folder of recent captures
supershot edit <image>     # annotate any image
supershot pin <image>      # float an image on screen
supershot doctor           # check tools, config and monitors
```

`Esc` or right-click cancels a selection.

## Annotating

| Key | Tool |
| --- | --- |
| `V` | Select, move and resize |
| `P` `H` | Pen, Highlighter |
| `A` `L` `R` `O` | Arrow, Line, Rectangle, Ellipse |
| `T` `N` | Text, Numbered marker |
| `B` | Censor (pixelate or blur) |
| `S` | Spotlight |
| `C` | Crop |
| `G` | Background (cycles through gradients and off) |

- Select a shape to move it, drag its grips to resize it, or pick a new colour or width for it.
- Double-click text to edit it again.
- `Enter` is **Done**: the card is updated with your changes.
- The editor floats over your other windows and fits the picture; small captures are enlarged.
- Bottom right: zoom with `−` `+` (or `Ctrl` + wheel, `Ctrl+0` to fit), **Select text** to drag over (or click) just the words you want, and **Copy text** for all of them, English and Arabic. In select mode `Ctrl+A` takes every word and `Esc` leaves. It runs on your computer and needs `tesseract tesseract-data-eng tesseract-data-ara`.
- `Ctrl+C` copy, `Ctrl+S` save, `Ctrl+P` pin, `Ctrl+Z` / `Ctrl+Shift+Z` undo and redo, `Ctrl+W` close. Closing with unsaved changes asks you to close a second time.

## Pins

Drag a pin to move it. `Ctrl+C` copies, `Ctrl+S` saves, `Esc` or `Q` closes.

## Install as an Omarchy plugin

```bash
omarchy plugin add https://github.com/ahmedalfarjani/supershot.git --enable
```

The SuperShot icon appears in the top bar. The plugin is only the button, so the first time **right-click it and choose "Install or update the app"**. A terminal opens and builds SuperShot (this needs `rust`: `omarchy-pkg-add rust`).

| On the icon | Does |
| --- | --- |
| Left click | Capture an area |
| Middle click | Capture the full screen |
| Right click | Menu: window, previous area, restore, history, install |

To update: `omarchy plugin update io.github.ahmedalfarjani.supershot`, then choose "Install or update the app" again. To remove: `omarchy plugin remove io.github.ahmedalfarjani.supershot` (the app itself is removed with `./install.sh --uninstall`).

## Install without the plugin

```bash
git clone https://github.com/ahmedalfarjani/supershot.git
cd supershot
./install.sh              # build and install for your user
./install.sh --uninstall  # remove it (config and screenshots stay)
```

It installs `~/.local/bin/supershot`, the icons, and a default config if you have none. SuperShot does not add itself to your app menu: use the bar button or your keybinding. It is still offered under *Open With* for images.

### Keybindings (Omarchy)

SuperShot does not change your keybindings. Add these to `~/.config/hypr/bindings.lua`. Omarchy already uses `PRINT`, so unbind it first:

```lua
hl.unbind("PRINT")
o.bind("PRINT", "SuperShot area", "supershot region")
o.bind("SHIFT + PRINT", "SuperShot window", "supershot window")
o.bind("CTRL + PRINT", "SuperShot full screen", "supershot full")
o.bind("ALT + SHIFT + PRINT", "SuperShot previous area", "supershot previous")
```

If another binding already uses one of these, unbind it the same way or pick a different key.

## Configuration

`~/.config/supershot/config` (see [`config.example`](config.example)):

| Setting | Default | Meaning |
| --- | --- | --- |
| `screenshot_dir` | your Pictures folder + `/Screenshots` | Where **Save** puts files |
| `filename_prefix` | `SuperShot` | `SuperShot 2026-12-23 at 11.22.06.png` |
| `copy_after_capture` | `false` | Also copy every new capture |
| `save_after_capture` | `false` | Also save every new capture |
| `auto_close_seconds` | `0` | Close cards after this many seconds (0 = never) |
| `history_limit` | `100` | Captures kept in `~/.local/state/supershot/history` |

`SUPERSHOT_SCREENSHOT_DIR` overrides `screenshot_dir`.

## Requirements

Hyprland on Wayland, `gtk4`, `gtk4-layer-shell`, `grim`, `wl-clipboard`, `libnotify` (error messages), and `rust` to build.

## How it works

- Monitor and window positions come from `hyprctl`; pixels come from `grim`. Captures are cut pixel for pixel, so they stay sharp with fractional scaling.
- One small background process owns all cards and pins. It exits when the last one closes.
- No network access.

## Development

```bash
cargo test
cargo build --release
```

## Not included yet

Scrolling capture, OCR, a settings window, a history browser, and video recording.

## License

SuperShot is free software under the [GNU General Public License v3.0](LICENSE).

It was rebuilt in Rust from [macshot](https://github.com/sw33tLie/macshot) by sw33tLie, a macOS screenshot app under the same license.
