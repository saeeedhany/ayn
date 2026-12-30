# Glint

Find any word on your screen. Press a key, type, and every place it appears lights up, in any program and even inside pictures.

![Typing license marks the word in a browser, a terminal and an editor. Tab moves to the link in the browser, Enter brings the pointer there, and a click opens it.](docs/demo.webp)

It reads the screen the way you see it, so nothing needs to support it. It opens at once, starts finding words in about half a second, and closes without leaving anything running.

## Install

Glint needs Linux with X11. To build it you need Rust, curl, fontconfig, libxcb, libxkbcommon with X11 support, and Tesseract with its development files.

    git clone https://github.com/saeeedhany/glint
    cd glint
    ./install.sh

This installs to `~/.local` and fetches the English language data. Set `PREFIX` to install elsewhere. `./install.sh uninstall` removes it.

On Arch you can build a package instead:

    cd packaging/arch
    makepkg -si

Then bind `glint` to a key. For sxhkd:

    super + shift + f
        glint

## Use

    type            search, part of a word is enough
    Tab             next match, Shift+Tab goes back
    Enter           move the pointer to the match, ready to click
    Esc             close

The arrow keys move between matches too, and a click closes. Ctrl+W, Ctrl+U, Ctrl+A and Ctrl+E edit the text as in a terminal, and Ctrl+Y pastes the selected text.

A filled mark is an exact match. An outline is a near match, one letter away from what you typed. Once you choose a match, only that one stays filled, and the count shows where you are, like 2/8.

## Settings

Settings go in `~/.config/glint/config`. Every line is optional.

    font = Hack:size=10
    position = top-right
    gap = 12
    accent = #c8ad6e
    languages = eng deu

[config.example](config.example) lists them all with their defaults. Each one is also a flag, such as `glint --position bottom`. A color can name an Xresources entry, such as `accent = st.color3`, so it follows your theme. `man glint` explains the rest.

**Languages.** Glint reads any language Tesseract has data for, such as the package `tesseract-data-ara` on Arch. Put your main language first. The others are tried where the first is unsure, so each one adds a little time.

**Fading.** If your compositor fades windows, the screen can dim when Glint opens. In `picom.conf`, turn that off for Glint:

    fade-exclude = [ "class_g = 'glint'" ];

## Privacy

Glint sees the screen only while it is open. It has no network code, writes nothing to disk and turns off core dumps.

It wipes its own copies of the screen and the text when it closes. Tesseract keeps some buffers that Glint cannot wipe. The system takes those back when the process ends, at most about two seconds later.

## Limits

1. It finds only what is visible, and the picture is frozen while Glint is open.
2. Very small or barely visible text can be misread. Light text in a tight badge is often missed, and so are a few short Arabic phrases.
3. It closes when a screen locker starts, or after two minutes without typing.
4. Wayland is not supported.

## Development

    cargo test
    cargo run --release --bin glint-bench

The tests need Xvfb, xdotool, xrandr and setxkbmap, and run on private virtual displays. The benchmark needs English and Arabic data.

## License

MIT
