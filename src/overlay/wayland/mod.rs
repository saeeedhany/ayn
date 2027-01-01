mod buffer;
mod hyprland;
mod lock;
mod selection;
mod state;

use std::io::ErrorKind;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use wayland_client::protocol::{
    wl_compositor, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface,
};
use wayland_client::backend::WaylandError;
use wayland_client::{Connection, EventQueue, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1, wp_fractional_scale_v1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1, zwlr_virtual_pointer_v1,
};
use zeroize::Zeroizing;

use self::buffer::DoubleBuffer;
use self::hyprland::{HyprEventKind, HyprWatcher, hyprland_focused_monitor};
use self::lock::InstanceLock;
use self::selection::{frame_changed, mask_rect, paste_from_offer};
use self::state::{AppState, OutputInfo};
use crate::capture::wayland::{capture_output_ext, capture_output_wlr};
use crate::clipboard;
use crate::config::Config;
use crate::input::{Edit, Input};
use crate::matcher::Query;
use crate::others::Others;
use crate::overlay::{Key, OverlayError, Session, shutdown_requested};
use crate::reader::{ReadEvent, ReaderConfig, read_all};
use crate::scene::Scene;
use crate::shm::memfd::Memfd;
use crate::text::TextRenderer;
use crate::{Frame, Rect};

const READ_POLL: i32 = 15;
const LINGER: Duration = Duration::from_secs(2);
const RELEASE_LIMIT: Duration = Duration::from_secs(2);
const RESCAN_DEBOUNCE: Duration = Duration::from_millis(180);
const WORKSPACE_RESCAN_DELAY: Duration = Duration::from_millis(280);
const CAPTURE_RETRIES: u32 = 2;
const PUMP_WAIT: i32 = 100;
const BTN_LEFT: u32 = 0x110;

fn wl_err(e: impl std::fmt::Display) -> OverlayError {
    OverlayError::Wayland(e.to_string())
}

fn capture_target(
    conn: &Connection,
    state: &AppState,
    output: &OutputInfo,
) -> Result<Frame, OverlayError> {
    let shm = state.shm.as_ref().ok_or_else(|| OverlayError::Wayland("missing wl_shm".into()))?;
    if let Some(wlr) = state.screencopy.as_ref() {
        Ok(capture_output_wlr(conn, shm, wlr, &output.output, output.transform)?)
    } else if let (Some(ext_mgr), Some(ext_src)) = (state.ext_capture.as_ref(), state.ext_source.as_ref()) {
        Ok(capture_output_ext(conn, shm, ext_mgr, ext_src, &output.output)?)
    } else {
        Err(OverlayError::Wayland(
            "compositor does not support zwlr_screencopy_manager_v1 or ext_image_copy_capture_manager_v1".into(),
        ))
    }
}

fn choose_output_idx(state: &AppState) -> Option<usize> {
    if state.outputs.is_empty() {
        return None;
    }
    if state.outputs.len() == 1 {
        return Some(0);
    }
    if let Some(focused) = hyprland_focused_monitor()
        && let Some(idx) = state.outputs.iter().position(|o| o.name.as_deref() == Some(focused.as_str()))
    {
        return Some(idx);
    }
    None
}

struct OverlaySurface {
    surface: wl_surface::WlSurface,
    layer_surface: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    frac: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    viewport: Option<wp_viewport::WpViewport>,
}

impl OverlaySurface {
    fn create(
        compositor: &wl_compositor::WlCompositor,
        layer_shell: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        frac_mgr: Option<&wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
        viewporter: Option<&wp_viewporter::WpViewporter>,
        output: Option<&wl_output::WlOutput>,
        qh: &QueueHandle<AppState>,
    ) -> Self {
        let surface = compositor.create_surface(qh, ());
        let layer_surface = layer_shell.get_layer_surface(
            &surface,
            output,
            zwlr_layer_shell_v1::Layer::Overlay,
            "ayn".into(),
            qh,
            (),
        );
        layer_surface.set_anchor(zwlr_layer_surface_v1::Anchor::all());
        layer_surface.set_size(0, 0);
        layer_surface.set_exclusive_zone(-1);
        layer_surface.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
        let frac = frac_mgr.map(|m| m.get_fractional_scale(&surface, qh, ()));
        let viewport = viewporter.map(|m| m.get_viewport(&surface, qh, ()));
        surface.commit();
        Self { surface, layer_surface, frac, viewport }
    }

    fn destroy(self) {
        if let Some(v) = self.viewport {
            v.destroy();
        }
        if let Some(f) = self.frac {
            f.destroy();
        }
        self.layer_surface.destroy();
        self.surface.destroy();
    }
}

fn wait_events(
    conn: &Connection,
    queue: &mut EventQueue<AppState>,
    extra_fd: Option<RawFd>,
    timeout_ms: i32,
) {
    if let Some(guard) = queue.prepare_read() {
        let mut pfds = [
            libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: extra_fd.unwrap_or(-1),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let nfds = if extra_fd.is_some() { 2 } else { 1 };
        let n = unsafe { libc::poll(pfds.as_mut_ptr(), nfds, timeout_ms) };
        if n > 0 && (pfds[0].revents & libc::POLLIN) != 0 {
            let _ = guard.read();
        } else {
            drop(guard);
        }
    }
    let _ = conn.flush();
}

fn pump(
    conn: &Connection,
    queue: &mut EventQueue<AppState>,
    state: &mut AppState,
) -> Result<(), OverlayError> {
    if queue.dispatch_pending(state).map_err(wl_err)? == 0 {
        match conn.flush() {
            Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
            other => other.map_err(wl_err)?,
        }
        wait_events(conn, queue, None, PUMP_WAIT);
        queue.dispatch_pending(state).map_err(wl_err)?;
    }
    Ok(())
}

fn wait_configured(
    conn: &Connection,
    queue: &mut EventQueue<AppState>,
    state: &mut AppState,
) -> Result<bool, OverlayError> {
    while !state.configured && !state.should_close && !shutdown_requested() {
        pump(conn, queue, state)?;
    }
    Ok(state.configured && !state.should_close && !shutdown_requested())
}

fn not_shown() -> Result<(), OverlayError> {
    if shutdown_requested() {
        Ok(())
    } else {
        Err(OverlayError::Wayland("the compositor closed the overlay".into()))
    }
}

struct PointerAction {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    click: bool,
    time: u32,
}

fn send_virtual_pointer(
    conn: &Connection,
    mgr: &zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    seat: &wl_seat::WlSeat,
    output: &wl_output::WlOutput,
    qh: &QueueHandle<AppState>,
    action: PointerAction,
) {
    let vptr: zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1 =
        mgr.create_virtual_pointer_with_output(Some(seat), Some(output), qh, ());
    vptr.motion_absolute(action.time, action.x, action.y, action.width, action.height);
    vptr.frame();
    if action.click {
        vptr.button(action.time, BTN_LEFT, wl_pointer::ButtonState::Pressed);
        vptr.frame();
        vptr.button(action.time, BTN_LEFT, wl_pointer::ButtonState::Released);
        vptr.frame();
    }
    let _ = conn.roundtrip();
    vptr.destroy();
    let _ = conn.flush();
}

fn compute_scale(state: &AppState, frame: &Frame, output: &OutputInfo) -> f32 {
    if let Some((lw, _)) = state.logical_size {
        frame.width as f32 / lw.max(1) as f32
    } else if let Some(s120) = state.preferred_scale_120 {
        s120 as f32 / 120.0
    } else {
        output.scale.max(1) as f32
    }
}

fn set_input_region(
    compositor: &wl_compositor::WlCompositor,
    surface: &wl_surface::WlSurface,
    qh: &QueueHandle<AppState>,
    bar: Rect,
    scale: f32,
) {
    let region = compositor.create_region(qh, ());
    let x0 = (bar.x as f32 / scale).floor() as i32;
    let y0 = (bar.y as f32 / scale).floor() as i32;
    let x1 = (bar.right() as f32 / scale).ceil() as i32;
    let y1 = (bar.bottom() as f32 / scale).ceil() as i32;
    region.add(x0, y0, (x1 - x0).max(1), (y1 - y0).max(1));
    surface.set_input_region(Some(&region));
    region.destroy();
}

pub fn run(config: Config) -> Result<(), OverlayError> {
    let begun = Instant::now();
    let display = std::env::var("WAYLAND_DISPLAY")
        .map_err(|_| OverlayError::Wayland("WAYLAND_DISPLAY is not set".into()))?;
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    let lock = InstanceLock::acquire(runtime_dir.as_deref(), &display)?;
    let fonts = config.fonts.clone();
    let text_thread = thread::spawn(move || TextRenderer::new(&fonts));

    let conn = Connection::connect_to_env().map_err(wl_err)?;
    let mut queue: EventQueue<AppState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = AppState::new();
    conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state).map_err(wl_err)?;
    queue.roundtrip(&mut state).map_err(wl_err)?;

    let compositor = state
        .compositor
        .clone()
        .ok_or_else(|| OverlayError::Wayland("missing wl_compositor".into()))?;
    let shm = state.shm.clone().ok_or_else(|| OverlayError::Wayland("missing wl_shm".into()))?;
    let seat = state.seat.clone().ok_or_else(|| OverlayError::Wayland("missing wl_seat".into()))?;
    let layer_shell = state
        .layer_shell
        .clone()
        .ok_or_else(|| OverlayError::Wayland("compositor does not support zwlr_layer_shell_v1".into()))?;

    let _ext_dev = state.ext_data_mgr.as_ref().map(|m| m.get_data_device(&seat, &qh, ()));
    let _wlr_dev = if _ext_dev.is_none() {
        state.wlr_data_mgr.as_ref().map(|m| m.get_data_device(&seat, &qh, ()))
    } else {
        None
    };

    let (mut target_output, mut probe) = match choose_output_idx(&state) {
        Some(idx) => (state.outputs[idx].clone(), None),
        None => {
            if state.outputs.is_empty() {
                return Err(OverlayError::Wayland("no outputs available".into()));
            }
            let created = OverlaySurface::create(
                &compositor,
                &layer_shell,
                state.frac_scale_mgr.as_ref(),
                state.viewporter.as_ref(),
                None,
                &qh,
            );
            if !wait_configured(&conn, &mut queue, &mut state)? {
                return not_shown();
            }
            let tiny = Memfd::new(4).map_err(wl_err)?;
            let tiny_pool = shm.create_pool(tiny.fd(), 4, &qh, ());
            let tiny_buf = tiny_pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, &qh, 0);
            created.surface.attach(Some(&tiny_buf), 0, 0);
            created.surface.damage_buffer(0, 0, 1, 1);
            created.surface.commit();
            let probe_deadline = Instant::now() + Duration::from_millis(250);
            while state.entered_output.is_none()
                && Instant::now() < probe_deadline
                && !shutdown_requested()
            {
                let _ = queue.dispatch_pending(&mut state);
                let _ = conn.flush();
                wait_events(&conn, &mut queue, None, 20);
                let _ = queue.dispatch_pending(&mut state);
            }
            tiny_buf.destroy();
            tiny_pool.destroy();
            drop(tiny);
            let picked = state
                .entered_output
                .as_ref()
                .and_then(|eo| state.outputs.iter().find(|o| &o.output == eo).cloned())
                .unwrap_or_else(|| state.outputs[0].clone());
            (picked, Some(created))
        }
    };

    let mut frame = Arc::new(capture_target(&conn, &state, &target_output)?);

    let mut overlay = match probe.take() {
        Some(existing) => existing,
        None => {
            state.configured = false;
            let created = OverlaySurface::create(
                &compositor,
                &layer_shell,
                state.frac_scale_mgr.as_ref(),
                state.viewporter.as_ref(),
                Some(&target_output.output),
                &qh,
            );
            if !wait_configured(&conn, &mut queue, &mut state)? {
                return not_shown();
            }
            created
        }
    };

    if let (Some(vp), Some((lw, lh))) = (overlay.viewport.as_ref(), state.logical_size) {
        vp.set_destination(lw as i32, lh as i32);
    }

    let mut scale = compute_scale(&state, &frame, &target_output);
    let mut dpi = 96.0 * scale;

    let mut dbuf = DoubleBuffer::new(&shm, &qh, frame.width, frame.height)?;
    let mut stop = Arc::new(AtomicBool::new(false));
    let text = text_thread.join().ok().filter(TextRenderer::has_fonts).ok_or(OverlayError::Fonts)?;
    let style = config.style("");
    let idle = config.idle;
    let regex = config.regex;
    let reader = ReaderConfig { langs: config.languages.clone(), ..Default::default() };
    let monitor = frame.bounds();
    let mut session = Session {
        scene: Scene::new_transparent(frame.clone(), monitor, text, config, style, dpi),
        lines: Vec::new(),
        input: Input::default(),
        query: Query::words(""),
        regex,
        others: Others::default(),
    };
    let mut last_bar = session.scene.bar_outer();
    set_input_region(&compositor, &overlay.surface, &qh, last_bar, scale);
    let areas = session.scene.take_damage();
    dbuf.present(&conn, &mut queue, &mut state, &overlay.surface, session.scene.pixels(), &areas)?;
    if std::env::var_os("AYN_TIMING").is_some() {
        eprintln!("visible after {} ms", begun.elapsed().as_millis());
    }
    let mut events = read_all(frame.clone(), (frame.height / 2) as i32, reader.clone(), stop.clone());

    let mut reading = true;
    let mut open = true;
    let mut touched = Instant::now();
    let mut target = None;
    let mut clicks = false;
    let mut copied: Option<Zeroizing<String>> = None;
    let mut rescan_at: Option<Instant> = None;
    let mut pending_start_ocr = false;
    let mut force_rescan = false;
    let mut failures = 0;
    let mut monitor_switch = false;
    let mut hypr = HyprWatcher::connect();

    while open && !state.should_close && !shutdown_requested() {
        queue.dispatch_pending(&mut state).map_err(wl_err)?;
        state.fire_repeat();

        if let Some(watcher) = hypr.as_mut() {
            match watcher.poll_events() {
                HyprEventKind::MonitorChanged => {
                    stop.store(true, Ordering::Relaxed);
                    reading = false;
                    pending_start_ocr = false;
                    session.lines.clear();
                    session.refresh();
                    force_rescan = true;
                    monitor_switch = true;
                    rescan_at = Some(Instant::now() + WORKSPACE_RESCAN_DELAY);
                }
                HyprEventKind::ClearAndRescan => {
                    stop.store(true, Ordering::Relaxed);
                    reading = false;
                    pending_start_ocr = false;
                    session.lines.clear();
                    session.refresh();
                    force_rescan = true;
                    rescan_at = Some(Instant::now() + WORKSPACE_RESCAN_DELAY);
                }
                HyprEventKind::CheckRescan => {
                    let soon = Instant::now() + RESCAN_DEBOUNCE;
                    rescan_at = Some(rescan_at.map_or(soon, |old| old.max(soon)));
                }
                HyprEventKind::Ignore => {}
            }
            if watcher.closed {
                hypr = None;
            }
        }

        if std::mem::take(&mut state.resized) {
            if let (Some(vp), Some((lw, lh))) = (overlay.viewport.as_ref(), state.logical_size) {
                vp.set_destination(lw as i32, lh as i32);
            }
            scale = compute_scale(&state, &frame, &target_output);
            dpi = 96.0 * scale;
            set_input_region(&compositor, &overlay.surface, &qh, last_bar, scale);
            overlay.surface.commit();
            stop.store(true, Ordering::Relaxed);
            reading = false;
            pending_start_ocr = false;
            session.lines.clear();
            session.refresh();
            force_rescan = true;
            rescan_at = Some(Instant::now() + WORKSPACE_RESCAN_DELAY);
        }

        for key in std::mem::take(&mut state.pending_keys) {
            touched = Instant::now();
            match key {
                Key::Close => open = false,
                Key::Go { .. }
                    if session.scene.chosen().is_some() && state.virtual_pointer_mgr.is_none() =>
                {
                    session.scene.add_notice("this compositor does not let Ayn move the pointer".into());
                    session.refresh();
                }
                Key::Go { click } => {
                    target = session.scene.chosen();
                    clicks = click && target.is_some();
                    open = false;
                }
                Key::Copy { line } => {
                    copied = session.copied(line);
                    open = false;
                }
                Key::Pattern => session.switch(),
                Key::Others => {
                    session.scene.add_notice("other windows are not supported on Wayland".into());
                    session.refresh();
                }
                Key::Choose { back } => session.choose(back),
                Key::Edit(edit) => {
                    session.edit(edit);
                }
                Key::Paste { clipboard } => {
                    let offer = if clipboard { state.selection.as_ref() } else { state.primary.as_ref() };
                    if let Some(pasted) = paste_from_offer(&conn, offer) {
                        session.edit(Edit::Insert(pasted.to_string()));
                    }
                }
                Key::Other => {}
            }
        }

        if let Some(when) = rescan_at
            && Instant::now() >= when
        {
            rescan_at = None;
            let next = monitor_switch.then(|| choose_output_idx(&state)).flatten();
            let current = || state.outputs.iter().position(|o| o.output == target_output.output);
            let wanted =
                next.or_else(current).map_or_else(|| target_output.clone(), |i| state.outputs[i].clone());
            let switched_output = wanted.output != target_output.output;

            let hidden = session.scene.has_matches().then(|| session.hide_matches());
            last_bar = session.scene.bar_outer();
            set_input_region(&compositor, &overlay.surface, &qh, last_bar, scale);
            let areas = session.scene.take_damage();
            dbuf.present(&conn, &mut queue, &mut state, &overlay.surface, session.scene.pixels(), &areas)?;

            let captured = capture_target(&conn, &state, &wanted);
            if captured.is_ok() {
                monitor_switch = false;
                failures = 0;
            } else if failures < CAPTURE_RETRIES {
                failures += 1;
                rescan_at = Some(Instant::now() + WORKSPACE_RESCAN_DELAY);
            } else {
                failures = 0;
                session.scene.add_notice("could not read the screen".into());
                session.refresh();
            }
            let changed = captured.ok().filter(|new| {
                force_rescan || switched_output || frame_changed(&frame, new, last_bar)
            });
            if let Some(mut new_frame) = changed {
                target_output = wanted;
                if !switched_output {
                    mask_rect(&mut new_frame, last_bar);
                }
                force_rescan = false;
                stop.store(true, Ordering::Relaxed);
                reading = false;
                frame = Arc::new(new_frame);
                session.lines.clear();

                if switched_output || frame.width != dbuf.size().0 || frame.height != dbuf.size().1 {
                    state.configured = false;
                    state.logical_size = None;
                    state.preferred_scale_120 = None;
                    state.buf_busy = [false, false];
                    let old_overlay = std::mem::replace(
                        &mut overlay,
                        OverlaySurface::create(
                            &compositor,
                            &layer_shell,
                            state.frac_scale_mgr.as_ref(),
                            state.viewporter.as_ref(),
                            Some(&target_output.output),
                            &qh,
                        ),
                    );
                    old_overlay.destroy();
                    wait_configured(&conn, &mut queue, &mut state)?;
                    if let (Some(vp), Some((lw, lh))) = (overlay.viewport.as_ref(), state.logical_size) {
                        vp.set_destination(lw as i32, lh as i32);
                    }
                    scale = compute_scale(&state, &frame, &target_output);
                    dpi = 96.0 * scale;
                    dbuf = DoubleBuffer::new(&shm, &qh, frame.width, frame.height)?;
                }

                let monitor = frame.bounds();
                session.scene.reset_frame(frame.clone(), monitor, dpi);
                session.ask();
                last_bar = session.scene.bar_outer();
                set_input_region(&compositor, &overlay.surface, &qh, last_bar, scale);
                let _ = session.scene.take_damage();
                dbuf.present(
                    &conn,
                    &mut queue,
                    &mut state,
                    &overlay.surface,
                    session.scene.pixels(),
                    &[monitor],
                )?;
                pending_start_ocr = true;
            } else if let Some(hidden) = hidden {
                session.show_matches(hidden);
            }
        }

        // Prevent overlapping Tesseract worker pools: only start the next OCR batch once the
        // previous stopped batch has finished draining its channel.
        if pending_start_ocr {
            let drained = loop {
                match events.try_recv() {
                    Ok(ReadEvent::Done) | Err(crossbeam_channel::TryRecvError::Disconnected) => break true,
                    Ok(_) => continue,
                    Err(crossbeam_channel::TryRecvError::Empty) => break false,
                }
            };
            if drained {
                pending_start_ocr = false;
                stop = Arc::new(AtomicBool::new(false));
                events = read_all(frame.clone(), (frame.height / 2) as i32, reader.clone(), stop.clone());
                reading = true;
            }
        }

        if reading {
            reading = session.drain(&events);
        }

        let bar_outer = session.scene.bar_outer();
        if bar_outer != last_bar {
            last_bar = bar_outer;
            set_input_region(&compositor, &overlay.surface, &qh, last_bar, scale);
        }
        let areas = session.scene.take_damage();
        if !areas.is_empty() {
            dbuf.present(&conn, &mut queue, &mut state, &overlay.surface, session.scene.pixels(), &areas)?;
        }
        if open && !state.should_close && !shutdown_requested() {
            let idle_left = idle.map(|i| i.saturating_sub(touched.elapsed()).as_millis() as i32 + 1);
            let busy = reading || pending_start_ocr;
            let mut timeout = if busy { READ_POLL } else { idle_left.unwrap_or(-1) };
            if let Some(rep) = state.repeat_timeout_ms() {
                timeout = if timeout < 0 { rep } else { timeout.min(rep) };
            }
            if let Some(when) = rescan_at {
                let left = when.saturating_duration_since(Instant::now()).as_millis() as i32 + 1;
                timeout = if timeout < 0 { left } else { timeout.min(left) };
            }
            conn.flush().map_err(wl_err)?;
            wait_events(&conn, &mut queue, hypr.as_ref().map(HyprWatcher::fd), timeout);
            open = idle.is_none_or(|i| touched.elapsed() < i);
        }
    }

    stop.store(true, Ordering::Relaxed);
    if clicks && !shutdown_requested() {
        let deadline = Instant::now() + RELEASE_LIMIT;
        while !state.pressed.is_empty()
            && Instant::now() < deadline
            && !state.should_close
            && !shutdown_requested()
        {
            queue.dispatch_pending(&mut state).map_err(wl_err)?;
            if state.pressed.is_empty() {
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
            wait_events(&conn, &mut queue, None, left.min(20));
        }
        clicks = state.pressed.is_empty();
    }

    overlay.destroy();
    drop(dbuf);
    let _ = conn.roundtrip();

    let (fw, fh) = (frame.width, frame.height);
    let last_time = state.last_time;
    drop(session);
    drop(frame);

    let sent = copied.is_none_or(|text| clipboard::give_with(&text, clipboard::HOLD_WAYLAND).is_ok());

    if let Some(r) = target
        && let Some(mgr) = state.virtual_pointer_mgr.as_ref()
        && !shutdown_requested()
    {
        let action = PointerAction {
            x: (r.x + r.w / 2).clamp(0, fw as i32 - 1) as u32,
            y: (r.y + r.h / 2).clamp(0, fh as i32 - 1) as u32,
            width: fw,
            height: fh,
            click: clicks,
            time: last_time,
        };
        send_virtual_pointer(&conn, mgr, &seat, &target_output.output, &qh, action);
    }

    drop(lock);
    let deadline = Instant::now() + LINGER;
    while events.recv_deadline(deadline).is_ok_and(|e| !matches!(e, ReadEvent::Done)) {}
    if sent { Ok(()) } else { Err(OverlayError::Copy) }
}
