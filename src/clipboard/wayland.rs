use std::io::{self, Write};
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1,
    ext_data_control_source_v1,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1, zwlr_data_control_manager_v1, zwlr_data_control_offer_v1,
    zwlr_data_control_source_v1,
};
use zeroize::Zeroizing;

pub const MIME_TYPES: &[&str] = &[
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
];

pub fn pick_mime(offers: &[String]) -> Option<String> {
    MIME_TYPES.iter().find_map(|wanted| offers.iter().find(|o| o.as_str() == *wanted).cloned())
}

pub fn write_all_fd(fd: std::os::fd::OwnedFd, data: &[u8]) {
    let mut file = std::fs::File::from(fd);
    let mut written = 0;
    while written < data.len() {
        match file.write(&data[written..]) {
            Ok(0) => break,
            Ok(n) => written += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => break,
        }
    }
    let _ = file.flush();
}

pub fn sanitize_paste(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.lines().next().unwrap_or_default().replace(char::is_control, " ")
}

struct HoldState {
    text: Zeroizing<Vec<u8>>,
    seat: Option<wl_seat::WlSeat>,
    ext_mgr: Option<ext_data_control_manager_v1::ExtDataControlManagerV1>,
    wlr_mgr: Option<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1>,
    cancelled: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for HoldState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "ext_data_control_manager_v1" => {
                    state.ext_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "zwlr_data_control_manager_v1" => {
                    state.wlr_mgr = Some(registry.bind(name, version.min(2), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for HoldState {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ext_data_control_manager_v1::ExtDataControlManagerV1, ()> for HoldState {
    fn event(
        _: &mut Self,
        _: &ext_data_control_manager_v1::ExtDataControlManagerV1,
        _: ext_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ext_data_control_device_v1::ExtDataControlDeviceV1, ()> for HoldState {
    fn event(
        _: &mut Self,
        _: &ext_data_control_device_v1::ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_device_v1::Event::DataOffer { id } = event {
            id.destroy();
        }
    }

    wayland_client::event_created_child!(HoldState, ext_data_control_device_v1::ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ext_data_control_offer_v1::ExtDataControlOfferV1, ()),
    ]);
}
impl Dispatch<ext_data_control_offer_v1::ExtDataControlOfferV1, ()> for HoldState {
    fn event(
        _: &mut Self,
        _: &ext_data_control_offer_v1::ExtDataControlOfferV1,
        _: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ext_data_control_source_v1::ExtDataControlSourceV1, ()> for HoldState {
    fn event(
        state: &mut Self,
        _: &ext_data_control_source_v1::ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { fd, .. } => {
                write_all_fd(fd, &state.text);
            }
            ext_data_control_source_v1::Event::Cancelled => state.cancelled = true,
            _ => {}
        }
    }
}
impl Dispatch<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1, ()> for HoldState {
    fn event(
        _: &mut Self,
        _: &zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
        _: zwlr_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<zwlr_data_control_device_v1::ZwlrDataControlDeviceV1, ()> for HoldState {
    fn event(
        _: &mut Self,
        _: &zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_device_v1::Event::DataOffer { id } = event {
            id.destroy();
        }
    }

    wayland_client::event_created_child!(HoldState, zwlr_data_control_device_v1::ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (zwlr_data_control_offer_v1::ZwlrDataControlOfferV1, ()),
    ]);
}
impl Dispatch<zwlr_data_control_offer_v1::ZwlrDataControlOfferV1, ()> for HoldState {
    fn event(
        _: &mut Self,
        _: &zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
        _: zwlr_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<zwlr_data_control_source_v1::ZwlrDataControlSourceV1, ()> for HoldState {
    fn event(
        state: &mut Self,
        _: &zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { fd, .. } => {
                write_all_fd(fd, &state.text);
            }
            zwlr_data_control_source_v1::Event::Cancelled => state.cancelled = true,
            _ => {}
        }
    }
}

pub fn should_stop_on_poll(revents: i16) -> bool {
    (revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
}

fn is_transient_wayland_err(err: &wayland_client::backend::WaylandError) -> bool {
    matches!(
        err,
        wayland_client::backend::WaylandError::Io(e)
            if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
    )
}

pub fn hold() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Read as _;
    let mut text = Zeroizing::new(Vec::with_capacity(1 << 16));
    io::stdin().take(1 << 16).read_to_end(&mut text)?;
    unsafe {
        libc::setsid();
        libc::prctl(libc::PR_SET_NAME, c"ayn".as_ptr(), 0, 0, 0);
    }
    let conn = Connection::connect_to_env()?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = HoldState {
        text,
        seat: None,
        ext_mgr: None,
        wlr_mgr: None,
        cancelled: false,
    };
    conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state)?;
    let seat = state.seat.as_ref().ok_or("no Wayland seat available")?;
    let _ext_keep;
    let _wlr_keep;
    if let Some(mgr) = state.ext_mgr.as_ref() {
        let device = mgr.get_data_device(seat, &qh, ());
        let source = mgr.create_data_source(&qh, ());
        for mime in MIME_TYPES {
            source.offer((*mime).to_string());
        }
        device.set_selection(Some(&source));
        _ext_keep = Some((device, source));
        _wlr_keep = None;
    } else if let Some(mgr) = state.wlr_mgr.as_ref() {
        let device = mgr.get_data_device(seat, &qh, ());
        let source = mgr.create_data_source(&qh, ());
        for mime in MIME_TYPES {
            source.offer((*mime).to_string());
        }
        device.set_selection(Some(&source));
        _ext_keep = None;
        _wlr_keep = Some((device, source));
    } else {
        return Err("compositor lacks ext_data_control_manager_v1 and zwlr_data_control_manager_v1".into());
    }
    queue.roundtrip(&mut state)?;
    if state.cancelled {
        return Err("another program took the clipboard".into());
    }
    let mut out = io::stdout();
    out.write_all(b"\n")?;
    out.flush()?;
    while !state.cancelled && !crate::overlay::shutdown_requested() {
        let deadline = Instant::now() + Duration::from_secs(1);
        queue.dispatch_pending(&mut state)?;
        if let Err(err) = conn.flush()
            && !is_transient_wayland_err(&err)
        {
            break;
        }
        if let Some(guard) = queue.prepare_read() {
            use std::os::fd::AsRawFd;
            let wait = deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let n = unsafe { libc::poll(&mut pfd, 1, wait) };
            if n < 0 {
                drop(guard);
                if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                    break;
                }
            } else if n > 0 && (pfd.revents & libc::POLLIN) != 0 {
                if let Err(err) = guard.read()
                    && !is_transient_wayland_err(&err)
                {
                    break;
                }
            } else {
                drop(guard);
                if n > 0 && should_stop_on_poll(pfd.revents) {
                    break;
                }
            }
        }
        if crate::overlay::shutdown_requested() {
            break;
        }
        queue.dispatch_pending(&mut state)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_utf8_mime_first() {
        let offers = vec!["STRING".into(), "text/plain;charset=utf-8".into()];
        assert_eq!(pick_mime(&offers).as_deref(), Some("text/plain;charset=utf-8"));
        assert_eq!(pick_mime(&["image/png".into()]), None);
    }

    #[test]
    fn sanitizes_pasted_text_to_one_line() {
        assert_eq!(sanitize_paste(b"hello\tworld\nsecond"), "hello world");
        assert_eq!(sanitize_paste("مرحبا\x07!".as_bytes()), "مرحبا !");
    }

    #[test]
    fn stops_on_hangup_or_poll_error() {
        assert!(!should_stop_on_poll(0));
        assert!(!should_stop_on_poll(libc::POLLIN));
        assert!(should_stop_on_poll(libc::POLLHUP));
        assert!(should_stop_on_poll(libc::POLLERR));
        assert!(should_stop_on_poll(libc::POLLNVAL));
        assert!(should_stop_on_poll(libc::POLLIN | libc::POLLHUP));
    }
}
