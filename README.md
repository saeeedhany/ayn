# Glint

Find any word on your screen. Press a hotkey, type, and every visible match is marked, in any app, including text inside images. It looks and types like dmenu.

Works on X11, in English and Arabic.

## Use

1. Type to search. Part of a word is enough, and case is ignored.
2. The dmenu editing keys work, such as Ctrl+W, Ctrl+U, Ctrl+A, Ctrl+E and Ctrl+Y.
3. Esc, Enter or a mouse click closes.

A filled mark is an exact match. An outline is a near match, one letter away from what you typed. The number on the right is the count.

Colors come from the `dmenu.*` and `dwm.accentcolor` entries in Xresources.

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
