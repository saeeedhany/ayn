use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::{io, ptr, slice};

use zeroize::Zeroize;

pub struct Memfd {
    fd: OwnedFd,
    data: *mut u8,
    len: usize,
}

impl Memfd {
    pub fn new(len: usize) -> io::Result<Self> {
        if len == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "zero-sized memfd"));
        }
        let raw = unsafe { libc::memfd_create(c"ayn-shm".as_ptr(), libc::MFD_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let resized = unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) };
        if resized < 0 {
            return Err(io::Error::last_os_error());
        }
        let data = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if data == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd, data: data.cast(), len })
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn bytes(&self) -> &[u8] {
        unsafe { slice::from_raw_parts(self.data, self.len) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { slice::from_raw_parts_mut(self.data, self.len) }
    }
}

impl Drop for Memfd {
    fn drop(&mut self) {
        self.bytes_mut().zeroize();
        unsafe {
            libc::munmap(self.data.cast(), self.len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memfd_creates_writes_and_reads() {
        let mut mem = Memfd::new(64).unwrap();
        assert_eq!(mem.len(), 64);
        assert!(!mem.is_empty());
        mem.bytes_mut()[..4].copy_from_slice(&[1, 2, 3, 4]);
        assert_eq!(&mem.bytes()[..4], &[1, 2, 3, 4]);
        let fd = mem.fd().as_raw_fd();
        assert!(fd >= 0);
    }

    #[test]
    fn memfd_rejects_zero_length() {
        assert!(Memfd::new(0).is_err());
    }
}
