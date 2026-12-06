//! The buffers a stream that offers GPU buffers allocates itself.
//!
//! A stream started with [`crate::CastBuffers`] connects with `ALLOC_BUFFERS`: PipeWire allocates no memory for it, and
//! the stream's `add_buffer` callback fills each buffer's one data plane. A consumer that took the format with the
//! buffers' modifier is handed one of the caller's dmabufs; one that took the shared-memory format is handed a memfd this
//! module creates and maps. pipewire 0.10 passes those callbacks a raw `pw_buffer`, so this module alone allows
//! `unsafe_code` (the crate denies it): every access goes through the pointer the callback was given, during the
//! callback, on the thread that runs the stream's loop.
#![allow(unsafe_code)]

use std::os::fd::{AsRawFd as _, BorrowedFd, OwnedFd, RawFd};
use std::ptr::NonNull;

use pipewire::spa::sys as spa_sys;
use pipewire::sys as pw_sys;

/// The one data plane of `buffer`, while the callback that was handed it runs.
///
/// # Safety
///
/// `buffer` is the pointer an `add_buffer` or `remove_buffer` callback was given, and the callback has not returned.
unsafe fn plane<'a>(buffer: *mut pw_sys::pw_buffer) -> Option<&'a mut spa_sys::spa_data> {
    // SAFETY: the caller's promise: `buffer` and the spa_buffer it points at live for the callback.
    let spa = unsafe { buffer.as_ref() }?.buffer;
    // SAFETY: as above; `datas` holds `n_datas` entries, and the first is taken only when there is one.
    let spa = unsafe { spa.as_ref() }?;
    if spa.n_datas == 0 {
        return None;
    }
    // SAFETY: `datas` points at `n_datas` (>= 1) initialised entries the buffer owns.
    unsafe { spa.datas.as_mut() }
}

/// Hands `buffer` the dmabuf plane `fd` (`size` bytes from `offset`, rows `stride` apart) and marks it as the caller's
/// buffer `index`. Answers whether the buffer has a plane to fill.
pub(crate) fn attach_dmabuf(buffer: *mut pw_sys::pw_buffer, fd: BorrowedFd<'_>, size: u32, index: usize) -> bool {
    // SAFETY: called from the stream's `add_buffer` callback with the pointer it was given.
    let Some(data) = (unsafe { plane(buffer) }) else {
        return false;
    };
    data.type_ = spa_sys::SPA_DATA_DmaBuf;
    data.flags = spa_sys::SPA_DATA_FLAG_READABLE;
    data.fd = i64::from(fd.as_raw_fd());
    data.mapoffset = 0;
    data.maxsize = size;
    data.data = std::ptr::null_mut();
    // SAFETY: as above. The user data is a number, never dereferenced: the buffer's index plus one, so a buffer this
    // module did not mark reads as none.
    unsafe { (*buffer).user_data = (index + 1) as *mut std::ffi::c_void };
    true
}

/// The index [`attach_dmabuf`] marked `buffer` with.
pub(crate) fn dmabuf_index(buffer: *mut pw_sys::pw_buffer) -> Option<usize> {
    // SAFETY: called from the stream's `remove_buffer` callback with the pointer it was given.
    let marked = unsafe { buffer.as_ref() }?.user_data as usize;
    marked.checked_sub(1)
}

/// A memfd mapped into this process, the plane of one shared-memory buffer. Dropping it unmaps it and closes the fd.
#[derive(Debug)]
pub(crate) struct Memfd {
    fd: OwnedFd,
    map: NonNull<std::ffi::c_void>,
    size: usize,
}

impl Memfd {
    /// The buffer it is the plane of, as the stream's callbacks name buffers.
    pub(crate) fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

impl Drop for Memfd {
    fn drop(&mut self) {
        // SAFETY: `map` is the mapping `attach_memfd` made of `size` bytes, and nothing reads it once the stream
        // removed the buffer it was the plane of.
        let _ = unsafe { rustix::mm::munmap(self.map.as_ptr(), self.size) };
    }
}

/// Creates a memfd of `size` bytes, maps it, and hands it to `buffer` as its plane. [`None`] when the buffer has no
/// plane or the memory cannot be made; the buffer is then left as PipeWire gave it.
pub(crate) fn attach_memfd(buffer: *mut pw_sys::pw_buffer, size: u32) -> Option<Memfd> {
    let length = usize::try_from(size).ok().filter(|length| *length > 0)?;
    let fd = rustix::fs::memfd_create("gnoblin-cast", rustix::fs::MemfdFlags::CLOEXEC).ok()?;
    rustix::fs::ftruncate(&fd, u64::from(size)).ok()?;
    // SAFETY: a fresh shared mapping of a file this function owns, sized to the file; `Memfd` unmaps it.
    let map = unsafe {
        rustix::mm::mmap(
            std::ptr::null_mut(),
            length,
            rustix::mm::ProtFlags::READ | rustix::mm::ProtFlags::WRITE,
            rustix::mm::MapFlags::SHARED,
            &fd,
            0,
        )
    }
    .ok()?;
    let memfd = Memfd {
        map: NonNull::new(map)?,
        fd,
        size: length,
    };
    // SAFETY: called from the stream's `add_buffer` callback with the pointer it was given.
    let data = unsafe { plane(buffer) }?;
    data.type_ = spa_sys::SPA_DATA_MemFd;
    data.flags = spa_sys::SPA_DATA_FLAG_READWRITE;
    data.fd = i64::from(memfd.raw_fd());
    data.mapoffset = 0;
    data.maxsize = size;
    data.data = memfd.map.as_ptr();
    Some(memfd)
}

/// The fd of `buffer`'s plane, which names the memfd [`attach_memfd`] gave it.
pub(crate) fn plane_fd(buffer: *mut pw_sys::pw_buffer) -> Option<RawFd> {
    // SAFETY: called from the stream's `remove_buffer` callback with the pointer it was given.
    let data = unsafe { plane(buffer) }?;
    RawFd::try_from(data.fd).ok()
}

/// Reads `length` bytes at `offset` of the file `fd` names: what a test consumer sees of a plane handed over as an fd
/// that the daemon does not map.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn read_plane(fd: RawFd, offset: u64, length: usize) -> Option<Vec<u8>> {
    // SAFETY: `fd` is a plane of a buffer the caller holds dequeued, so it stays open while it is read.
    let fd = unsafe { BorrowedFd::borrow_raw(fd) };
    let mut bytes = vec![0; length];
    let read = rustix::io::pread(fd, &mut bytes, offset).ok()?;
    (read == length).then_some(bytes)
}
