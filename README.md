# Glint

Find any word on your screen. Press a hotkey, type, and every visible match lights up, in any app, including text inside images.

Works on X11, in English and Arabic.

## Use

1. Type to search. Part of a word is enough, and case is ignored.
2. Backspace edits. Ctrl+U clears.
3. Esc or a mouse click closes.

A dimmer outline marks a near match, one letter away from what you typed.

## Install

You need Rust, curl, Tesseract with English and Arabic data, and libxkbcommon.

```
./install.sh
```

Then bind a key. For sxhkd:

```
super + shift + f
    ~/.local/bin/glint
```

## Privacy

Glint reads the screen only while it is open. It has no network code, writes nothing to disk, and turns off core dumps. It wipes its own copies of the screen and text when it closes. Tesseract also keeps private buffers that Glint cannot wipe, and the system reclaims those when the process ends, at most about two seconds after closing.

The install script downloads one English language file and checks it against a fixed checksum.

## Limits

1. Only what is visible can be found.
2. Very small, stylized or low contrast text can be misread.
3. The screen is frozen while Glint is open. It closes by itself after two minutes without typing, or when a screen locker starts.
4. A few isolated Arabic phrases are not recognized by Tesseract.

## Development

```
cargo test
cargo run --release --bin glint-bench
```

The overlay tests need Xvfb, xdotool and setxkbmap. They run on private virtual displays.
