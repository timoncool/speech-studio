//! Overlapped Windows directory notifications. Arm on the same long-lived thread
//! that consumes events; a zero-byte result means evidence was lost.
use std::{cell::UnsafeCell, fs::File, io, os::windows::io::AsRawHandle};
use windows_sys::Win32::Foundation::{HANDLE, ERROR_IO_INCOMPLETE, ERROR_OPERATION_ABORTED, ERROR_NOT_FOUND};

#[repr(C)]
#[derive(Default, Debug)]
struct Overlapped {
    internal: usize,
    transferred: usize,
    offset: [u32; 2],
    event: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ReadDirectoryChangesW(dir: HANDLE, buffer: *mut u32, size: u32, subtree: i32, filter: u32,
        returned: *mut u32, request: *mut Overlapped, callback: *const ()) -> i32;
    fn GetOverlappedResult(dir: HANDLE, request: *mut Overlapped, bytes: *mut u32, wait: i32) -> i32;
    fn CancelIoEx(dir: HANDLE, request: *mut Overlapped) -> i32;
}

// The kernel owns both allocations from issue until completion. Drop cancels
// and joins the outstanding read before either allocation can be freed.
#[derive(Debug)]
pub(crate) struct Reader {
    directory: std::fs::File,
    request: Box<UnsafeCell<Overlapped>>,
    buffer: Box<UnsafeCell<[u32; 8192]>>,
    pending: bool,
    filter: u32,
}

impl Reader {
    pub(crate) fn new(directory: File, filter: u32) -> io::Result<Self> {
        let mut reader = Self {
            directory, filter,
            request: Box::new(UnsafeCell::new(Overlapped::default())),
            buffer: Box::new(UnsafeCell::new([0; 8192])),
            pending: false,
        };
        reader.issue()?;
        Ok(reader)
    }

    pub(crate) fn directory(&self) -> &File {
        &self.directory
    }

    fn issue(&mut self) -> io::Result<()> {
        *self.request.get_mut() = Overlapped::default();
        let size = std::mem::size_of_val(self.buffer.get_mut()) as u32;
        let ok = unsafe {
            ReadDirectoryChangesW(self.directory.as_raw_handle(), self.buffer.get().cast(), size,
                0, self.filter, std::ptr::null_mut(), self.request.get(), std::ptr::null())
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        self.pending = true;
        Ok(())
    }

    pub(crate) fn drain(&mut self, mut accept: impl FnMut(u32, &str) -> io::Result<bool>) -> io::Result<bool> {
        while self.pending {
            let mut bytes = 0;
            if unsafe { GetOverlappedResult(self.directory.as_raw_handle(), self.request.get(), &mut bytes, 0) } == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(ERROR_IO_INCOMPLETE as i32) {
                    return Ok(true);
                }
                return Err(error);
            }
            self.pending = false;
            // Zero bytes means the notification queue overflowed; the snapshot is no longer provable.
            let words = self.buffer.get_mut();
            let mut offset = 0;
            loop {
                if offset + 12 > bytes as usize {
                    return Ok(false);
                }
                let index = offset / 4;
                let next = words[index] as usize;
                let length = words[index + 2] as usize;
                if length % 2 != 0 || offset + 12 + length > bytes as usize {
                    return Ok(false);
                }
                // FILE_NOTIFY_INFORMATION contains a counted, non-terminated UTF-16 filename.
                let name = unsafe { std::slice::from_raw_parts(words.as_ptr().add(index + 3).cast::<u16>(), length / 2) };
                if !accept(words[index + 1], &String::from_utf16_lossy(name))? {
                    return Ok(false);
                }
                if next == 0 {
                    break;
                }
                if next < 12 + length || !next.is_multiple_of(4) || next > bytes as usize - offset {
                    return Ok(false);
                }
                offset += next;
            }
            self.issue()?;
        }
        Ok(false)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if !self.pending {
            return;
        }
        let dir = self.directory.as_raw_handle();
        if unsafe { CancelIoEx(dir, self.request.get()) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NOT_FOUND as i32) {
                tracing::error!("Windows directory cancellation: {error}");
            }
        }
        let mut bytes = 0;
        if unsafe { GetOverlappedResult(dir, self.request.get(), &mut bytes, 1) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_OPERATION_ABORTED as i32) {
                tracing::error!("Windows directory notification: {error}");
            }
        }
    }
}
