use std::{io, ptr, slice};

use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::shm::{self, ConnectionExt as _};
use zeroize::Zeroize;

pub struct Shm {
    pub seg: shm::Seg,
    data: *mut u8,
    len: usize,
}

impl Shm {
    pub fn new(conn: &impl Connection, len: usize) -> Result<Self, ReplyOrIdError> {
        let seg = conn.generate_id()?;
        let (id, data) = unsafe {
            let id = libc::shmget(libc::IPC_PRIVATE, len, libc::IPC_CREAT | 0o600);
            if id < 0 {
                return Err(io_error());
            }
            let data = libc::shmat(id, ptr::null(), 0);
            if data as isize == -1 {
                let error = io_error();
                libc::shmctl(id, libc::IPC_RMID, ptr::null_mut());
                return Err(error);
            }
            (id, data as *mut u8)
        };
        let buffer = Self { seg, data, len };
        let attached = conn
            .shm_attach(seg, id as u32, false)
            .map_err(ReplyOrIdError::from)
            .and_then(|c| c.check().map_err(ReplyOrIdError::from));
        unsafe { libc::shmctl(id, libc::IPC_RMID, ptr::null_mut()) };
        attached.map(|_| buffer)
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        unsafe { slice::from_raw_parts_mut(self.data, self.len) }
    }
}

fn io_error() -> ReplyOrIdError {
    ReplyOrIdError::ConnectionError(io::Error::last_os_error().into())
}

impl Drop for Shm {
    fn drop(&mut self) {
        self.bytes().zeroize();
        unsafe { libc::shmdt(self.data as *const libc::c_void) };
    }
}
