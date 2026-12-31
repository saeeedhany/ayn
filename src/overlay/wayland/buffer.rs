use wayland_client::protocol::{wl_buffer, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection, EventQueue, QueueHandle};

use super::state::AppState;
use crate::overlay::{OverlayError, shutdown_requested};
use crate::shm::memfd::Memfd;
use crate::{Frame, Rect};

fn wl_err(e: impl std::fmt::Display) -> OverlayError {
    OverlayError::Wayland(e.to_string())
}

pub struct DoubleBuffer {
    mems: [Memfd; 2],
    pools: [wl_shm_pool::WlShmPool; 2],
    buffers: [wl_buffer::WlBuffer; 2],
    pending: [Vec<Rect>; 2],
    width: u32,
    height: u32,
}

impl DoubleBuffer {
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn new(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<AppState>,
        width: u32,
        height: u32,
    ) -> Result<Self, OverlayError> {
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .filter(|&n| n > 0 && n <= i32::MAX as usize)
            .ok_or_else(|| OverlayError::Wayland("frame size overflow".into()))?;
        let stride = (width * 4) as i32;
        let m0 = Memfd::new(len).map_err(wl_err)?;
        let m1 = Memfd::new(len).map_err(wl_err)?;
        let p0 = shm.create_pool(m0.fd(), len as i32, qh, ());
        let p1 = shm.create_pool(m1.fd(), len as i32, qh, ());
        let b0 = p0.create_buffer(0, width as i32, height as i32, stride, wl_shm::Format::Argb8888, qh, 0);
        let b1 = p1.create_buffer(0, width as i32, height as i32, stride, wl_shm::Format::Argb8888, qh, 1);
        Ok(Self {
            mems: [m0, m1],
            pools: [p0, p1],
            buffers: [b0, b1],
            pending: [Vec::new(), Vec::new()],
            width,
            height,
        })
    }

    pub fn present(
        &mut self,
        conn: &Connection,
        queue: &mut EventQueue<AppState>,
        state: &mut AppState,
        surface: &wl_surface::WlSurface,
        frame: &Frame,
        areas: &[Rect],
    ) -> Result<(), OverlayError> {
        if areas.is_empty() {
            return Ok(());
        }
        self.pending[0].extend_from_slice(areas);
        self.pending[1].extend_from_slice(areas);
        let slot = loop {
            if state.should_close || shutdown_requested() {
                return Ok(());
            }
            if !state.buf_busy[0] {
                break 0;
            }
            if !state.buf_busy[1] {
                break 1;
            }
            if let Err(e) = queue.blocking_dispatch(state) {
                if state.should_close || shutdown_requested() {
                    return Ok(());
                }
                return Err(wl_err(e));
            }
        };
        let stride = self.width as usize * 4;
        let dirty = std::mem::take(&mut self.pending[slot]);
        let dst = self.mems[slot].bytes_mut();
        for r in &dirty {
            let x0 = r.x.max(0) as usize;
            let y0 = r.y.max(0) as usize;
            let x1 = r.right().min(self.width as i32).max(0) as usize;
            let y1 = r.bottom().min(self.height as i32).max(0) as usize;
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            for y in y0..y1 {
                let span = y * stride + x0 * 4..y * stride + x1 * 4;
                dst[span.clone()].copy_from_slice(&frame.bgrx[span]);
            }
        }
        surface.attach(Some(&self.buffers[slot]), 0, 0);
        for r in &dirty {
            surface.damage_buffer(r.x.max(0), r.y.max(0), r.w.max(0), r.h.max(0));
        }
        surface.commit();
        state.buf_busy[slot] = true;
        conn.flush().map_err(wl_err)?;
        Ok(())
    }
}

impl Drop for DoubleBuffer {
    fn drop(&mut self) {
        for b in &self.buffers {
            b.destroy();
        }
        for p in &self.pools {
            p.destroy();
        }
    }
}
