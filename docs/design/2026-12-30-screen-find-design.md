# Glint: find any word on the screen

Status: approved. Glint is a working name.

## Intent

Press a hotkey, type a word, and see every place it appears on the screen light up, in any app, including text inside images and paused video. It should be as fast as possible, smooth, alive, secure and lightweight.

## Goals

1. The overlay appears at once and accepts typing before reading has finished.
2. Highlights appear progressively, then filter instantly on every keystroke.
3. English and Arabic both work.
4. Nothing runs between uses.
5. Screen content never leaves memory.

## Not goals

1. Clicking, copying or jumping to a match.
2. Finding text that is scrolled away, covered, or on another dwm tag.
3. Wayland support.
4. Search history or screen history.

## What would make it a failure

1. It feels like waiting for a scan.
2. It leaves the keyboard locked after a crash or an error.
3. It stores or sends anything it read.

## Constraints

The target is Arch Linux with dwm on Xorg, picom, sxhkd and one 1920x1080 display. Tesseract 5.5.6 is installed with English and Arabic.

Measured on the real screen with the Tesseract command line, about 500 words:

1. Whole screen, English: 1.3 s
2. Whole screen, English and Arabic: 3.1 s
3. Enlarged 2x, 12 parallel tiles, English and Arabic: 2.3 s

## Approaches

A. Read when the hotkey is pressed. No idle cost and no lasting copy of the screen. The last matches can arrive a moment after opening. **Chosen**, because it best fits secure and lightweight, and typing hides much of the reading time.

B. Read continuously in a background daemon. Usually ready on open, but it costs battery, adds complexity, and always holds the text of the screen in memory.

Asking apps for their text through the accessibility system was ruled out: many terminals and lightweight apps do not support it, and it cannot see text in images.

## Experience

Revised after first use: it should look and behave like dmenu, plain and calm.

```
                                 +------------------------+
                                 | commit|              2 |
                                 +------------------------+
   $ git [commit] -m      undo a [commit]
```

1. The bar looks like dmenu. Its font, place, size, border, marks and languages are settings, and unset colors come from Xresources.
2. The screen keeps its normal look. There is no dimming, glow, animation or progress line.
3. Exact matches get a flat fill in the dwm accent color. Near matches get a thin outline.
4. The count sits on the right. A problem, such as a missing language, is written there instead.
5. The bar opens on the monitor in use, and moves to the other edge only when it would hide a match.
6. Typing and editing use the dmenu keys. Esc, Enter or a click closes.

## Settings

Order, strongest first: flags, `~/.config/glint/config`, Xresources for colors, built in defaults. A mistake in the file is reported with its line number and does not stop Glint. A mistake in a flag does.

A file was chosen over a compiled `config.h` so nobody has to rebuild, and over flags alone so hotkey lines stay short.

## Matching

1. Case is ignored, and part of a word matches. The highlight covers only the matching letters.
2. A phrase matches across words on the same line.
3. Arabic ignores diacritics and tatweel, and treats the forms of alef as one letter.
4. For queries of five letters or more, one wrong letter is tolerated, because reading is imperfect. These near matches get an outline instead of a fill.

## Structure

One Rust binary with five parts, each testable alone:

1. **capture**: takes the screen into shared memory through X11.
2. **reader**: prepares tiles and runs Tesseract through its library, with one engine per worker thread. It emits letters with their positions.
3. **matcher**: pure logic. Takes letters and a query, returns rectangles.
4. **overlay**: a fullscreen X11 window that draws the frozen capture, the marks and the bar. It needs no transparency from picom and is not managed by dwm.
5. **app**: connects the parts through channels and owns startup and shutdown.

Flow: capture, show the overlay, read tiles in parallel, send each result to the matcher, redraw only what changed.

## Speed

Targets, to be verified by a benchmark:

1. Hotkey to visible overlay: under 100 ms
2. First highlights possible: under 500 ms
3. Whole screen read, both languages: under 1.5 s
4. Keystroke to updated highlights: under 16 ms

Means:

1. Tiles overlap so no word is cut, and duplicates are removed.
2. Blank tiles are skipped.
3. Tiles nearest the mouse pointer are read first.
4. The number of workers and the enlargement factor are chosen by benchmark.
5. The lighter English model is compared with the installed one, and adopted only if accuracy holds.

If target 3 is missed, report the numbers and decide together before adding complexity.

## Security

1. No network code in the program.
2. No screen content on disk or in logs. Errors never include text that was read or typed.
3. Core dumps are disabled, and capture and text buffers are wiped on normal exit.
4. No root access.
5. If a screen locker or another program holds the keyboard, Glint exits without showing anything.
6. If the lighter model is adopted, it is downloaded once during setup and checked against a fixed checksum.

## Errors

1. Keyboard capture is retried briefly, since sxhkd may still hold the key, then Glint exits cleanly.
2. If a tile fails, the others continue.
3. If a language model is missing, Glint says which one in the box and uses the other.
4. Only one copy runs at a time. A second launch exits quietly, since the open one already holds the keyboard.
5. If a screen locker starts, Glint closes at once so the lock can take the keyboard. It also closes after two minutes without typing.
6. X11 releases the keyboard when the process ends, including after a crash.

## Testing

1. Matcher: unit tests for case, phrases, Arabic forms and near matches.
2. Reader: generated images with known text, in light and dark themes, both languages and small sizes, with an accuracy score.
3. Overlay: runs in a nested X server to check typing, closing and keyboard release.
4. Benchmark: reports the four speed targets.

## Setup

One entry in the sxhkd config. The hotkey is Super+Shift+F, because Super+F is the floating layout in dwm. The existing config is backed up before the change.

## Left to the builder

Crate choices, exact colors, tile sizes and worker count.
