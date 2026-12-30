# Glint implementation plan

**Goal:** a hotkey opens a search box over the frozen screen and highlights every visible match as you type.

**Architecture:** one Rust process. The main thread owns X11, input and drawing. Worker threads read horizontal strips of the capture with Tesseract and send lines back over a channel. The matcher is pure logic over those lines.

**Stack:** Rust 1.100, x11rb 0.14 (shm, xkb), xkbcommon 0.9 (x11), tiny-skia 0.12, cosmic-text 0.19, crossbeam-channel 0.5, zeroize 1.9, libc, system Tesseract 5.5.6.

**Spec:** `docs/design/2026-12-30-screen-find-design.md`

## Global constraints

1. No network code, no root, no screen content on disk or in logs.
2. Errors never include text that was read or typed.
3. Languages: `eng` and `ara`.
4. Targets: overlay under 100 ms, first highlights under 500 ms, full read under 1.5 s, keystroke under 16 ms.
5. No code comments.
6. No Tesseract binding crates, because they need libclang. Declare the needed functions from `tesseract/capi.h` by hand.
7. The repository starts on `main`, with one commit per finished task.

## Review focus

1. Text taller than a strip overlap, such as a big heading: still found (task 3).
2. The same line seen by two strips: highlighted and counted once (task 3).
3. Alt+Shift layout switch while the box is open: Arabic typing works (task 5).
4. A query of only spaces: no highlights, no shake (task 1).
5. Closing while reading is still running: closes at once and frees the keyboard (task 6).

## Files

1. `Cargo.toml`, `build.rs`: dependencies, linking to tesseract and gomp.
2. `src/lib.rs`: module list and shared types.
3. `src/matcher.rs`: normalizing and finding.
4. `src/tess.rs`: safe wrapper over the C interface, the only file with Tesseract unsafe code.
5. `src/reader.rs`: strips, ordering, workers, duplicate removal.
6. `src/capture.rs`: shared memory screen capture.
7. `src/scene.rs`: drawing and animation, with no X11 knowledge.
8. `src/overlay.rs`: window, keyboard, event loop.
9. `src/main.rs`: startup, hardening, shutdown.
10. `src/bin/glint-bench.rs`: speed and accuracy report.
11. `tests/`: `reader.rs`, `overlay.rs`, `common/mod.rs`.

## Shared types (`src/lib.rs`)

```rust
pub struct Rect { pub x: i32, pub y: i32, pub w: i32, pub h: i32 }
pub struct Glyph { pub text: String, pub rect: Rect, pub space_before: bool }
pub struct Line { pub glyphs: Vec<Glyph>, pub rect: Rect }
pub struct Match { pub rect: Rect, pub near: bool }
pub struct Frame { pub width: u32, pub height: u32, pub bgrx: Vec<u8> }
```

All coordinates are screen pixels.

## Task 1: matcher

**Produces:** `normalize(&str) -> String`, `find(lines: &[Line], query: &str) -> Vec<Match>`

1. Create the crate, the shared types, and these failing unit tests:
   1. `ignores_case`: "commit" finds "Commit".
   2. `matches_part_of_word`: "mit" in "commit" returns a rectangle covering only the last three letters.
   3. `matches_phrase_across_words`: "git commit" gives one match spanning both words.
   4. `arabic_forms`: "احمد" finds "أَحْمَد", and tatweel is ignored.
   5. `near_match`: "commit" finds "commlt" with `near == true`, and "cat" does not find "cut".
   6. `exact_beats_near`: overlapping hits return only the exact one.
   7. `blank_query`: "" and "   " return nothing.
2. Run `cargo test matcher` and see them fail.
3. Implement. Normalizing lowercases, drops U+064B to U+0652, U+0670 and U+0640, and maps أ إ آ ٱ to ا. Keep a map from each normalized character to its glyph. Near matching is a sliding edit distance of at most 1, used only for queries of five or more normalized letters.
4. Run again and see them pass. Add `large_input_is_fast`: 5000 words search in under 5 ms in a release build.

## Task 2: Tesseract wrapper

**Produces:** `Engine::new(data_dir: Option<&Path>, langs: &str) -> Result<Engine, EngineError>`, `Engine::read(&mut self, gray: &[u8], w: u32, h: u32) -> Vec<Line>`

1. Add `tests/common/mod.rs` with `render(text, size, dark) -> Frame`, drawn through cosmic-text using Noto Sans and Noto Sans Arabic.
2. Write failing tests: `reads_english` finds "commit" in rendered text, `reads_arabic` finds "مرحبا", `boxes_are_close` places the match within 4 pixels of where it was drawn, `missing_language_is_reported` names the language in the error.
3. Implement with the LSTM engine mode, page mode 11, and symbol level iteration. Call `omp_set_num_threads(1)` in each worker thread so workers do not compete. Discard words under confidence 40.
4. Run `cargo test --test reader` and see them pass.

## Task 3: reader

**Consumes:** `Engine`, `Frame`, `Line`

**Produces:** `read_all(frame: Arc<Frame>, pointer_y: i32, cfg: ReaderConfig, stop: Arc<AtomicBool>) -> Receiver<ReadEvent>`, where `ReadEvent` is `Lines(Vec<Line>)`, `Progress { done: usize, total: usize }`, `MissingLanguage(String)` or `Done`. `ReaderConfig` holds `workers`, `strips`, `scale` and `data_dir`.

1. Strips are full width, so phrases are never cut sideways. They overlap by 40 pixels, and a strip keeps only lines whose vertical center falls in its own part.
2. One extra pass reads the whole screen at half size and keeps only lines taller than 36 pixels, to catch large text.
3. Write failing tests: `finds_words_on_every_strip`, `line_on_boundary_appears_once`, `finds_large_heading` with 120 pixel text, `dark_theme` for light text on dark, `blank_screen_finishes` with zero lines, `nearest_strip_first`, `stop_ends_early`, `one_bad_strip_does_not_stop_others`, `missing_arabic_still_reads_english`.
4. Implement. Duplicates are lines overlapping by more than half with the same normalized text. Strips with almost no brightness variation are skipped. Gray buffers are wiped after use.
5. Run the tests and see them pass.

## Task 4: benchmark and tuning

**Produces:** default values for `ReaderConfig`

1. Build `glint-bench`. It reads generated screens with known text (light, dark, small, Arabic, mixed) and prints time to first lines, total time, and the percentage of words found. With `--live` it captures the real screen and prints only timings and counts.
2. Compare workers 6, 8, 12 and 16, scales 1, 1.5 and 2, and strips 8, 12 and 16.
3. Compare the installed English model with the lighter official `tessdata_fast` one, pinned to a release and a checksum. Adopt it only if words found drops by no more than 1 point.
4. Set the defaults to the fastest combination that stays within 1 point of the most accurate one. If the full read is over 1.5 s, stop and report the numbers.

## Task 5: capture, scene and overlay

**Consumes:** `find`, `read_all`, `ReadEvent`

**Produces:** `capture(conn, screen) -> Result<Frame, CaptureError>`, `Scene::new(Arc<Frame>)`, `Scene::set_query`, `Scene::set_matches`, `Scene::set_progress`, `Scene::draw(&mut self, now: Instant) -> Vec<Rect>` returning changed regions, `overlay::run(cfg) -> Result<(), OverlayError>`

1. Write failing scene tests: `match_area_is_bright` after 120 ms while the rest is dimmed, `near_match_is_dimmer`, `box_moves_when_covering_match`, `idle_scene_draws_nothing`, `shake_only_when_done_and_empty`, `count_is_shown`.
2. Implement the scene. Dimming fades in over 120 ms to 45 percent brightness, matches ease out over 120 ms, the shake lasts 200 ms, and frames are drawn only while something is changing. Fonts load on their own thread so they never delay the first frame.
3. Write failing overlay tests that run in a private Xvfb with xdotool: `typing_highlights`, `escape_closes`, `click_closes`, `ctrl_u_clears`, `arabic_layout_types_arabic`, `exits_when_keyboard_is_held`, `second_launch_exits`.
4. Implement. The order is: take the single copy lock (ownership of an X selection, so it disappears with the process), grab the keyboard on the root window with retries for 300 ms, capture, map the fullscreen window, start reading. Follow layout changes through XKB state events.
5. Run the tests and see them pass.

## Task 6: hardening and shutdown

1. Write failing tests: `closes_during_reading` exits within 100 ms and the keyboard can be grabbed again, `killed_process_frees_keyboard`, `no_core_dump` checks the process is not dumpable, `writes_no_files` samples `/proc/PID/fd` while running and sees no regular file open for writing, and `opens_no_internet_socket` checks the same list for internet sockets.
2. Implement in `main.rs`: turn off dumping and set the core limit to 0 before anything else. On close, set `stop`, wipe the capture, lines and query, then exit without waiting for workers.
3. The wipe covers buffers Glint owns. Tesseract keeps private buffers that cannot be wiped, and the kernel reclaims those when the process exits. State this in the README.

## Task 7: install and real use

1. Release build with link time optimization and stripped symbols. Install to `~/.local/bin/glint`.
2. Back up the sxhkd config, append the `super + shift + f` entry, and reload sxhkd with SIGUSR1.
3. Check on the real screen: hotkey opens it, picom adds no unwanted shadow or fade, all four targets measured. If picom interferes, propose an exclusion rule before touching its config.
4. Write a short `README.md`: what it does, keys, build steps, limits.
