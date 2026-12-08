//! Helpers around `sysctl(3)` shared by the BSD backends.

use std::{
    ffi::{c_char, c_int, c_uint},
    io, ptr,
};

/// How many times to retry a sysctl read when the data grows between the size query and the read.
const SYSCTL_RETRIES: usize = 3;

/// Reads a sysctl that returns an array of `T`.
///
/// Queries the required size first, then reads into a buffer of that size. If the data grew
/// in between and the kernel reports `ENOMEM`, it retries up to [`SYSCTL_RETRIES`] times.
///
/// # Safety
///
/// `mib` must select a query that writes initialized, valid `T` records using
/// the same layout and element size as `T`.
pub(super) unsafe fn sysctl_array<T: Copy>(mib: &[c_int]) -> io::Result<Vec<T>> {
    let elem_size = size_of::<T>();
    let mib_len =
        c_uint::try_from(mib.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;

    for _ in 0..SYSCTL_RETRIES {
        let mut needed: libc::size_t = 0;

        // SAFETY: a null `oldp` asks the kernel only for the required size, which it writes to
        // `needed`. `mib` is valid for `mib_len` elements.
        let rc = unsafe {
            libc::sysctl(
                mib.as_ptr(),
                mib_len,
                ptr::null_mut(),
                &raw mut needed,
                ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }

        if needed == 0 || elem_size == 0 {
            return Ok(Vec::new());
        }

        let capacity = needed.div_ceil(elem_size);
        let buf_bytes = capacity * elem_size;
        let mut buf: Vec<T> = Vec::with_capacity(capacity);
        let mut len_bytes: libc::size_t = buf_bytes;

        // SAFETY: `buf` has room for `len_bytes` bytes. The kernel writes at most that many and
        // stores the number of bytes it wrote (or needed) back into `len_bytes`.
        let rc = unsafe {
            libc::sysctl(
                mib.as_ptr(),
                mib_len,
                buf.as_mut_ptr().cast(),
                &raw mut len_bytes,
                ptr::null_mut(),
                0,
            )
        };

        if rc == 0 {
            // Never trust the reported length beyond what the buffer holds.
            let written = len_bytes.min(buf_bytes);
            // SAFETY: the kernel initialized the first `written` bytes, which never exceeds the
            // capacity. The caller guarantees that each complete record is a valid `T`.
            unsafe { buf.set_len(written / elem_size) };
            return Ok(buf);
        }

        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ENOMEM) {
            return Err(err);
        }
    }

    Err(io::Error::from_raw_os_error(libc::EOVERFLOW))
}

/// Returns `size_of::<T>()` as a `c_int`, for use as a sysctl element size.
pub(super) fn elem_size<T>() -> io::Result<c_int> {
    c_int::try_from(size_of::<T>()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

/// Converts a fixed-size C character array to a `String`.
///
/// Stops at the first NUL, or uses the whole array if it has none, so it never reads past the array.
pub(super) fn c_chars_to_string(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars
        .iter()
        .map(|c| c.to_ne_bytes()[0])
        .take_while(|&b| b != 0)
        .collect();

    String::from_utf8_lossy(&bytes).into_owned()
}
