use std::collections::HashSet;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_region, wl_registry, wl_seat,
    wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1,
};
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1;
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1, wp_fractional_scale_v1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1, zwlr_data_control_manager_v1, zwlr_data_control_offer_v1,
};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1;
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1, zwlr_virtual_pointer_v1,
};
use xkbcommon::xkb;

use super::selection::OfferHandle;
use crate::overlay::{Key, decode_key};

pub const BTN_RIGHT: u32 = 0x111;
const EVDEV_ESC: u32 = 1;

#[derive(Clone, Debug)]
pub struct OutputInfo {
    pub output: wl_output::WlOutput,
    pub name: Option<String>,
    pub scale: i32,
    pub transform: wl_output::Transform,
    pub width: i32,
    pub height: i32,
}

#[derive(Default)]
pub struct RepeatState {
    pub rate: i32,
    pub delay_ms: i32,
    pub current: Option<(xkb::Keycode, Instant)>,
}

pub struct AppState {
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub shm: Option<wl_shm::WlShm>,
    pub seat: Option<wl_seat::WlSeat>,
    pub layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    pub screencopy: Option<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1>,
    pub ext_capture: Option<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1>,
    pub ext_source: Option<ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1>,
    pub viewporter: Option<wp_viewporter::WpViewporter>,
    pub frac_scale_mgr: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    pub virtual_pointer_mgr: Option<zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1>,
    pub ext_data_mgr: Option<ext_data_control_manager_v1::ExtDataControlManagerV1>,
    pub wlr_data_mgr: Option<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1>,
    pub outputs: Vec<OutputInfo>,

    pub keyboard: Option<wl_keyboard::WlKeyboard>,
    pub pointer: Option<wl_pointer::WlPointer>,
    pub xkb_state: Option<xkb::State>,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_held: bool,
    pub pressed: HashSet<u32>,
    pub repeat: RepeatState,
    pub pending_keys: Vec<Key>,

    pub configured: bool,
    pub logical_size: Option<(u32, u32)>,
    pub preferred_scale_120: Option<u32>,
    pub entered_output: Option<wl_output::WlOutput>,

    pub should_close: bool,
    pub resized: bool,
    pub buf_busy: [bool; 2],

    ext_offers: Vec<(ext_data_control_offer_v1::ExtDataControlOfferV1, Vec<String>)>,
    wlr_offers: Vec<(zwlr_data_control_offer_v1::ZwlrDataControlOfferV1, Vec<String>)>,
    pub selection: Option<OfferHandle>,
    pub primary: Option<OfferHandle>,
    pub last_time: u32,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            compositor: None,
            shm: None,
            seat: None,
            layer_shell: None,
            screencopy: None,
            ext_capture: None,
            ext_source: None,
            viewporter: None,
            frac_scale_mgr: None,
            virtual_pointer_mgr: None,
            ext_data_mgr: None,
            wlr_data_mgr: None,
            outputs: Vec::new(),
            keyboard: None,
            pointer: None,
            xkb_state: None,
            ctrl: false,
            alt: false,
            shift: false,
            super_held: false,
            pressed: HashSet::new(),
            repeat: RepeatState::default(),
            pending_keys: Vec::new(),
            configured: false,
            logical_size: None,
            preferred_scale_120: None,
            entered_output: None,
            should_close: false,
            resized: false,
            buf_busy: [false, false],
            ext_offers: Vec::new(),
            wlr_offers: Vec::new(),
            selection: None,
            primary: None,
            last_time: 0,
        }
    }

    fn take_ext_offer(
        &mut self,
        offer: Option<ext_data_control_offer_v1::ExtDataControlOfferV1>,
    ) -> Option<OfferHandle> {
        let Some(offer) = offer else {
            self.prune_ext_offers();
            return None;
        };
        let pos = self.ext_offers.iter().position(|(o, _)| o == &offer);
        let mimes = pos.map(|i| self.ext_offers.swap_remove(i).1).unwrap_or_default();
        self.prune_ext_offers();
        Some(OfferHandle::Ext { offer, mimes })
    }

    fn take_wlr_offer(
        &mut self,
        offer: Option<zwlr_data_control_offer_v1::ZwlrDataControlOfferV1>,
    ) -> Option<OfferHandle> {
        let Some(offer) = offer else {
            self.prune_wlr_offers();
            return None;
        };
        let pos = self.wlr_offers.iter().position(|(o, _)| o == &offer);
        let mimes = pos.map(|i| self.wlr_offers.swap_remove(i).1).unwrap_or_default();
        self.prune_wlr_offers();
        Some(OfferHandle::Wlr { offer, mimes })
    }

    fn prune_ext_offers(&mut self) {
        if self.ext_offers.len() > 4 {
            for (offer, _) in self.ext_offers.drain(..) {
                offer.destroy();
            }
        }
    }

    fn prune_wlr_offers(&mut self) {
        if self.wlr_offers.len() > 4 {
            for (offer, _) in self.wlr_offers.drain(..) {
                offer.destroy();
            }
        }
    }

    fn release_keys(&mut self) {
        self.repeat.current = None;
        self.pressed.clear();
        self.ctrl = false;
        self.alt = false;
        self.shift = false;
        self.super_held = false;
    }

    fn set_logical_size(&mut self, size: (u32, u32)) {
        self.resized |= self.logical_size.is_some_and(|old| old != size);
        self.logical_size = Some(size);
    }

    pub fn repeat_timeout_ms(&self) -> Option<i32> {
        let (_, when) = self.repeat.current.as_ref()?;
        Some(when.saturating_duration_since(Instant::now()).as_millis() as i32)
    }

    pub fn fire_repeat(&mut self) {
        let Some((code, when)) = self.repeat.current else {
            return;
        };
        if Instant::now() < when || self.repeat.rate <= 0 {
            return;
        }
        if let Some(xkb) = self.xkb_state.as_ref() {
            let key = decode_key(xkb, code, self.ctrl, self.alt, self.shift, self.super_held);
            if matches!(key, Key::Edit(_) | Key::Choose { .. }) {
                self.pending_keys.push(key);
                let step = Duration::from_secs_f64(1.0 / self.repeat.rate.max(1) as f64);
                self.repeat.current = Some((code, Instant::now() + step));
            } else {
                self.repeat.current = None;
            }
        }
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        if let Some(o) = self.selection.take() {
            o.destroy();
        }
        if let Some(o) = self.primary.take() {
            o.destroy();
        }
        for (o, _) in self.ext_offers.drain(..) {
            o.destroy();
        }
        for (o, _) in self.wlr_offers.drain(..) {
            o.destroy();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for AppState {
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
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(6), qh, ()));
                }
                "wl_shm" => state.shm = Some(registry.bind(name, version.min(1), qh, ())),
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.layer_shell = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "zwlr_screencopy_manager_v1" => {
                    state.screencopy = Some(registry.bind(name, version.min(3), qh, ()));
                }
                "ext_image_copy_capture_manager_v1" => {
                    state.ext_capture = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "ext_output_image_capture_source_manager_v1" => {
                    state.ext_source = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "wp_viewporter" => {
                    state.viewporter = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "wp_fractional_scale_manager_v1" => {
                    state.frac_scale_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "zwlr_virtual_pointer_manager_v1" => {
                    state.virtual_pointer_mgr = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "ext_data_control_manager_v1" => {
                    state.ext_data_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "zwlr_data_control_manager_v1" => {
                    state.wlr_data_mgr = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "wl_output" => {
                    let idx = state.outputs.len();
                    let output = registry.bind(name, version.min(4), qh, idx);
                    state.outputs.push(OutputInfo {
                        output,
                        name: None,
                        scale: 1,
                        transform: wl_output::Transform::Normal,
                        width: 0,
                        height: 0,
                    });
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, usize> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(info) = state.outputs.get_mut(*idx) else { return };
        match event {
            wl_output::Event::Name { name } => info.name = Some(name),
            wl_output::Event::Geometry { transform: WEnum::Value(t), .. } => info.transform = t,
            wl_output::Event::Scale { factor } => info.scale = factor.max(1),
            wl_output::Event::Mode { flags, width, height, .. } => {
                if let WEnum::Value(f) = flags
                    && f.contains(wl_output::Mode::Current)
                {
                    info.width = width;
                    info.height = height;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for AppState {
    fn event(_: &mut Self, _: &wl_compositor::WlCompositor, _: wl_compositor::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_region::WlRegion, ()> for AppState {
    fn event(_: &mut Self, _: &wl_region::WlRegion, _: wl_region::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_shm::WlShm, ()> for AppState {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for AppState {
    fn event(_: &mut Self, _: &wl_shm_pool::WlShmPool, _: wl_shm_pool::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_buffer::WlBuffer, usize> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        slot: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_buffer::Event::Release)
            && let Some(b) = state.buf_busy.get_mut(*slot)
        {
            *b = false;
        }
    }
}
impl Dispatch<wl_surface::WlSurface, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::Enter { output } = event {
            state.entered_output = Some(output);
        }
    }
}
impl Dispatch<zwlr_layer_shell_v1::ZwlrLayerShellV1, ()> for AppState {
    fn event(_: &mut Self, _: &zwlr_layer_shell_v1::ZwlrLayerShellV1, _: zwlr_layer_shell_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for AppState {
    fn event(
        state: &mut Self,
        layer_surface: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                layer_surface.ack_configure(serial);
                if width > 0 && height > 0 {
                    state.set_logical_size((width, height));
                }
                state.configured = true;
            }
            zwlr_layer_surface_v1::Event::Closed => state.should_close = true,
            _ => {}
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for AppState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event {
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1), fd, size } => {
                let len = size as usize;
                if len == 0 {
                    return;
                }
                let ptr = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        len,
                        libc::PROT_READ,
                        libc::MAP_PRIVATE,
                        fd.as_raw_fd(),
                        0,
                    )
                };
                if ptr == libc::MAP_FAILED {
                    return;
                }
                let raw = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len) };
                let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
                let text = String::from_utf8_lossy(&raw[..end]).into_owned();
                unsafe { libc::munmap(ptr, len) };
                let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
                if let Some(keymap) = xkb::Keymap::new_from_string(
                    &ctx,
                    text,
                    xkb::KEYMAP_FORMAT_TEXT_V1,
                    xkb::KEYMAP_COMPILE_NO_FLAGS,
                ) {
                    state.xkb_state = Some(xkb::State::new(&keymap));
                }
            }
            wl_keyboard::Event::Leave { .. } => state.release_keys(),
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb) = state.xkb_state.as_mut() {
                    xkb.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                    state.ctrl = xkb.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE);
                    state.alt = xkb.mod_name_is_active(xkb::MOD_NAME_ALT, xkb::STATE_MODS_EFFECTIVE);
                    state.shift = xkb.mod_name_is_active(xkb::MOD_NAME_SHIFT, xkb::STATE_MODS_EFFECTIVE);
                    state.super_held = xkb.mod_name_is_active(xkb::MOD_NAME_LOGO, xkb::STATE_MODS_EFFECTIVE);
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.repeat.rate = rate;
                state.repeat.delay_ms = delay;
            }
            wl_keyboard::Event::Key { time, key, state: WEnum::Value(key_state), .. } => {
                state.last_time = time;
                let code = xkb::Keycode::new(key + 8);
                match key_state {
                    wl_keyboard::KeyState::Pressed => {
                        state.pressed.insert(key);
                        if let Some(xkb) = state.xkb_state.as_ref() {
                            let decoded = decode_key(
                                xkb,
                                code,
                                state.ctrl,
                                state.alt,
                                state.shift,
                                state.super_held,
                            );
                            let repeatable = matches!(decoded, Key::Edit(_) | Key::Choose { .. });
                            state.pending_keys.push(decoded);
                            if repeatable && state.repeat.rate > 0 {
                                let delay = Duration::from_millis(state.repeat.delay_ms.max(0) as u64);
                                state.repeat.current = Some((code, Instant::now() + delay));
                            } else {
                                state.repeat.current = None;
                            }
                        } else if key == EVDEV_ESC {
                            state.pending_keys.push(Key::Close);
                        }
                    }
                    wl_keyboard::KeyState::Released => {
                        state.pressed.remove(&key);
                        if state.repeat.current.is_some_and(|(c, _)| c == code) {
                            state.repeat.current = None;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button {
            button: BTN_RIGHT,
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            state.should_close = true;
        }
    }
}
impl Dispatch<wp_viewporter::WpViewporter, ()> for AppState {
    fn event(_: &mut Self, _: &wp_viewporter::WpViewporter, _: wp_viewporter::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wp_viewport::WpViewport, ()> for AppState {
    fn event(_: &mut Self, _: &wp_viewport::WpViewport, _: wp_viewport::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, ()> for AppState {
    fn event(_: &mut Self, _: &wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, _: wp_fractional_scale_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.preferred_scale_120 = Some(scale);
        }
    }
}
impl Dispatch<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1, ()> for AppState {
    fn event(_: &mut Self, _: &zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1, _: zwlr_screencopy_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1, ()> for AppState {
    fn event(_: &mut Self, _: &ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1, _: ext_image_copy_capture_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1, ()> for AppState {
    fn event(_: &mut Self, _: &ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1, _: ext_output_image_capture_source_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, ()> for AppState {
    fn event(_: &mut Self, _: &zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, _: zwlr_virtual_pointer_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1, ()> for AppState {
    fn event(_: &mut Self, _: &zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1, _: zwlr_virtual_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ext_data_control_manager_v1::ExtDataControlManagerV1, ()> for AppState {
    fn event(_: &mut Self, _: &ext_data_control_manager_v1::ExtDataControlManagerV1, _: ext_data_control_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ext_data_control_device_v1::ExtDataControlDeviceV1, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &ext_data_control_device_v1::ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                state.ext_offers.push((id, Vec::new()));
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                if let Some(old) = state.selection.take() {
                    old.destroy();
                }
                state.selection = state.take_ext_offer(id);
            }
            ext_data_control_device_v1::Event::PrimarySelection { id } => {
                if let Some(old) = state.primary.take() {
                    old.destroy();
                }
                state.primary = state.take_ext_offer(id);
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(AppState, ext_data_control_device_v1::ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ext_data_control_offer_v1::ExtDataControlOfferV1, ()),
    ]);
}
impl Dispatch<ext_data_control_offer_v1::ExtDataControlOfferV1, ()> for AppState {
    fn event(
        state: &mut Self,
        offer: &ext_data_control_offer_v1::ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some((_, mimes)) = state.ext_offers.iter_mut().find(|(o, _)| o == offer)
        {
            mimes.push(mime_type);
        }
    }
}
impl Dispatch<zwlr_data_control_manager_v1::ZwlrDataControlManagerV1, ()> for AppState {
    fn event(_: &mut Self, _: &zwlr_data_control_manager_v1::ZwlrDataControlManagerV1, _: zwlr_data_control_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<zwlr_data_control_device_v1::ZwlrDataControlDeviceV1, ()> for AppState {
    fn event(
        state: &mut Self,
        _: &zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_device_v1::Event::DataOffer { id } => {
                state.wlr_offers.push((id, Vec::new()));
            }
            zwlr_data_control_device_v1::Event::Selection { id } => {
                if let Some(old) = state.selection.take() {
                    old.destroy();
                }
                state.selection = state.take_wlr_offer(id);
            }
            zwlr_data_control_device_v1::Event::PrimarySelection { id } => {
                if let Some(old) = state.primary.take() {
                    old.destroy();
                }
                state.primary = state.take_wlr_offer(id);
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(AppState, zwlr_data_control_device_v1::ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (zwlr_data_control_offer_v1::ZwlrDataControlOfferV1, ()),
    ]);
}
impl Dispatch<zwlr_data_control_offer_v1::ZwlrDataControlOfferV1, ()> for AppState {
    fn event(
        state: &mut Self,
        offer: &zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
        event: zwlr_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some((_, mimes)) = state.wlr_offers.iter_mut().find(|(o, _)| o == offer)
        {
            mimes.push(mime_type);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn losing_focus_releases_held_keys() {
        let mut state = AppState::new();
        state.repeat.rate = 25;
        state.repeat.current = Some((xkb::Keycode::new(38), Instant::now()));
        state.pressed.insert(30);
        state.ctrl = true;
        state.release_keys();
        assert_eq!(state.repeat_timeout_ms(), None);
        assert!(state.pressed.is_empty());
        assert!(!state.ctrl);
    }

    #[test]
    fn only_a_later_size_change_counts_as_resized() {
        let mut state = AppState::new();
        state.set_logical_size((1280, 720));
        state.set_logical_size((1280, 720));
        assert!(!state.resized);
        state.set_logical_size((640, 360));
        assert!(state.resized);
    }
}
