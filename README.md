# Glint

Find any word on your screen. Press a hotkey, type, and every visible match is marked, in any program, including text inside images.

![Searching for screen marks the word in a browser, a terminal and an editor](docs/images/glint.png)

It runs on X11 and reads any language Tesseract supports. Nothing runs in the background.

## Install

You need Rust, curl, fontconfig, libxcb, libxkbcommon with X11 support, and Tesseract with its development files.

```
git clone https://github.com/saeeedhany/glint
cd glint
./install.sh
```

This installs to `~/.local`. Set `PREFIX` to install elsewhere, and run `./install.sh uninstall` to remove it. On Arch you can build a package instead:

```
cd packaging/arch && makepkg -si
```

Then bind a key. For sxhkd:

```
super + shift + f
    glint
```

## Use

![Typing a word, moving to a match with Tab, jumping to it with Enter and clicking it](docs/images/demo.gif)

1. Type to search. Part of a word is enough, and case is ignored.
2. Ctrl+W deletes a word, Ctrl+U clears back to the start, Ctrl+A and Ctrl+E jump to the ends, and Ctrl+Y pastes the selected text.
3. Tab and Shift+Tab move between the matches, and so do the up and down arrows. Enter moves the mouse pointer to the chosen one, ready to click.
4. Esc or a mouse click closes. So does Enter when nothing is chosen.

A filled mark is an exact match. An outline is a near match, one letter away from what you typed. The number on the right is the count. Once you choose a match, only that one is filled, and the count shows which one it is, like 2/8.

## Settings

Settings live in `~/.config/glint/config`, one `name = value` per line. Every line is optional. [config.example](config.example) lists them all with their defaults.

```
font = Hack:size=10
position = top-right
gap = 12
accent = #c8ad6e
languages = eng deu
```

Every setting is also a flag, for example `glint --position bottom`, and flags win over the file. A color can also be the name of an Xresources entry, such as `accent = st.color3`, so it follows your theme. See `man glint`.

## Compositors

If your compositor fades windows, the screen can dim for a moment when Glint opens and closes. Turn the fade off for Glint, for example in `picom.conf`:

```
fade-exclude = [ "class_g = 'glint'" ];
```

## Languages

Put your main language first. The others are tried where the main one is unsure, so each one adds a little time. Every language needs its Tesseract data, for example the package `tesseract-data-ara` on Arch.

## Privacy

Glint reads the screen only while it is open. It has no network code, writes nothing to disk, and turns off core dumps. It wipes its own copies of the screen and text when it closes. Tesseract also keeps private buffers that Glint cannot wipe, and the system reclaims those when the process ends, at most about two seconds after closing.

The install script downloads one English language file and checks it against a fixed checksum.

## Limits

1. Only what is visible can be found.
2. Very small, stylized or barely visible text can be misread, light text in a tight badge is often missed, and a few isolated Arabic phrases are not recognized.
3. The screen is frozen while Glint is open. It closes when a screen locker starts, or after two minutes without typing.
4. Wayland is not supported.

## Development

```
cargo test
cargo run --release --bin glint-bench
```

The overlay tests need Xvfb, xdotool, xrandr and setxkbmap. They run on private virtual displays. The benchmark needs English and Arabic data.

## License

MIT
