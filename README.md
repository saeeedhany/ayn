# Ayn

[![AUR version](https://img.shields.io/aur/version/ayn?label=aur&labelColor=23282c&color=c8ad6e)](https://aur.archlinux.org/packages/ayn)
[![Tests](https://img.shields.io/github/actions/workflow/status/saeeedhany/ayn/test.yml?branch=main&label=tests&labelColor=23282c)](https://github.com/saeeedhany/ayn/actions/workflows/test.yml)
[![License](https://img.shields.io/github/license/saeeedhany/ayn?label=license&labelColor=23282c&color=c8ad6e)](LICENSE)

Find any word on your screen. Press a key, type, and every place it appears lights up, in any program and even inside pictures.

![Typing license marks the word in a browser, a terminal and an editor. Tab moves to the link in the browser, Enter brings the pointer there, and a click opens it.](docs/demo.webp)

It reads the screen the way you see it, so nothing needs to support it. It opens at once, starts finding words in about half a second, and leaves nothing running when it closes, apart from holding text you copied.

The name is two Arabic words at once: عين, the eye that looks, and أين, the question "where?"

## Install

Ayn needs Linux with X11 or Wayland (wlroots/ext compositors such as Hyprland, Sway, labwc, river or niri). GNOME is not supported because it lacks `wlr-layer-shell`.

On Arch, from the AUR:

    yay -S ayn

On any other system, build it from source. You need Rust, curl, fontconfig, libxkbcommon, and Tesseract with its development files (plus libxcb and libxkbcommon-x11 for X11 support).

    git clone https://github.com/saeeedhany/ayn
    cd ayn
    ./install.sh

This installs to `~/.local` and fetches the English language data. Set `PREFIX` to install elsewhere. `./install.sh uninstall` removes it.

Then bind `ayn` to a key. For sxhkd:

    super + slash
        ayn

For Hyprland:

    bind = SUPER, slash, exec, ayn

## Use

    type            search, part of a word is enough
    Tab             next match, Shift+Tab goes back
    Enter           move the pointer to the match, ready to click
    Ctrl+Enter      move there and click
    Ctrl+C          copy the match, Ctrl+Shift+C copies its whole line
    Ctrl+R          turn patterns on and off
    Ctrl+O          search your other windows too
    Esc             close

The arrow keys move between matches too, and a click closes. Ctrl+W, Ctrl+U, Ctrl+A and Ctrl+E edit the text as in a terminal, and Ctrl+Y pastes the selected text.

A filled mark is an exact match. An outline is a near match, one letter away from what you typed. Once you choose a match, only that one stays filled, and the count shows where you are, like 2/8.

## Patterns

Ctrl+R searches with regular expressions, and `.*` shows next to the count while they are on.

![Typing a pattern marks every link in a browser and two terminals. Tab moves to one of them, Ctrl+C copies it, and it is pasted into a terminal.](docs/patterns.webp)

    https?://\S+              every link
    \d+\.\d+\.\d+\.\d+        every IP address
    error|failed              either word

Each match stays within one line, and there are no near matches. Set `regex = yes` to start with patterns on.

## Other windows

Ctrl+O also reads the windows you cannot see, on other desktops or behind other windows, and lists the ones that have your word. Tab moves through the list, and Enter goes to that window with the word marked.

This needs a compositor such as picom, and a window manager that keeps hidden windows open and switches when a program like Ayn asks it to. Minimized windows are not read. Set `windows = no` to turn this off.

## Settings

Settings go in `~/.config/ayn/config`. Every line is optional.

    font = Hack:size=10
    position = top-right
    gap = 12
    accent = #c8ad6e
    languages = eng deu

[config.example](config.example) lists them all with their defaults. Each one is also a flag, such as `ayn --position bottom`. A color can name an Xresources entry, such as `accent = st.color3`, so it follows your theme. `man ayn` explains the rest.

**Languages.** Ayn reads any language Tesseract has data for, such as the package `tesseract-data-ara` on Arch. Put your main language first. The others are tried where the first is unsure, so each one adds a little time.

**Fading.** If your compositor fades windows, the screen can dim when Ayn opens. In `picom.conf`, turn that off for Ayn:

    fade-exclude = [ "class_g = 'ayn'" ];

## Privacy

Ayn sees the screen only while it is open, and other windows only after you press Ctrl+O. It has no network code, writes nothing to disk and turns off core dumps.

It wipes its own copies of the screen, the windows and the text when it closes. Tesseract and the pattern search keep some memory that Ayn cannot wipe. The system takes those back when the process ends, at most about two seconds later.

Copied text is the one thing that stays. A small helper that never sees the screen holds it for pasting, and ends when you copy something else. If you use a clipboard manager, it can keep the text too.

## Limits

1. It finds only text that is showing in a window, not what you would have to scroll to. On X11, the picture is frozen while Ayn is open; on Wayland, the overlay is transparent so the screen stays live.
2. Very small or barely visible text can be misread. A few words in tight badges and a few short Arabic phrases are missed.
3. On X11, it closes when a screen locker starts (not implemented on Wayland). On both, it closes after two minutes without typing.
4. On Wayland, `Ctrl+O` (other windows) and Xresources color names are not supported. Compositors must support `zwlr_layer_shell_v1` and `zwlr_screencopy_manager_v1` (or `ext_image_copy_capture_manager_v1`). Going to a match also needs `zwlr_virtual_pointer_manager_v1`.
5. On Wayland, when the screen changes while Ayn is open, it reads the screen again but not the part under its own bar.

## Development

    cargo test
    cargo run --release --bin ayn-bench

The tests need Xvfb, xdotool, xrandr and setxkbmap, and run on private virtual displays. The benchmark needs English and Arabic data.

## License

MIT
