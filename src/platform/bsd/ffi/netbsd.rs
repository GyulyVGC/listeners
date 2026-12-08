use super::SocketInfo;
use super::sysctl::{c_chars_to_string, elem_size, sysctl_array};
use crate::{Protocol, SocketState};
use std::{
    collections::HashMap,
    ffi::{CStr, c_int, c_uint},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    ptr,
};

/// `MAXPATHLEN` on NetBSD.
const PATH_BUF_LEN: usize = 1024;

pub(in crate::platform::bsd) fn get_tcp_sockets() -> io::Result<Vec<SocketInfo>> {
    fetch_sockets(c"net.inet.tcp.pcblist")
}

pub(in crate::platform::bsd) fn get_tcp6_sockets() -> io::Result<Vec<SocketInfo>> {
    fetch_sockets(c"net.inet6.tcp6.pcblist")
}

pub(in crate::platform::bsd) fn get_udp_sockets() -> io::Result<Vec<SocketInfo>> {
    fetch_sockets(c"net.inet.udp.pcblist")
}

pub(in crate::platform::bsd) fn get_udp6_sockets() -> io::Result<Vec<SocketInfo>> {
    fetch_sockets(c"net.inet6.udp6.pcblist")
}

/// Maps each socket's kernel address to the PID of a process holding it.
pub(in crate::platform::bsd) fn get_kvaddr_to_pid_table() -> io::Result<HashMap<u64, i32>> {
    let mib = [
        libc::CTL_KERN,
        libc::KERN_FILE2,
        libc::KERN_FILE_BYPID,
        0,
        elem_size::<libc::kinfo_file>()?,
        c_int::MAX,
    ];

    // SAFETY: KERN_FILE2 returns kinfo_file records of the size specified in the MIB.
    let files = unsafe { sysctl_array::<libc::kinfo_file>(&mib) }?;

    Ok(files
        .iter()
        .filter(|file| i32::try_from(file.ki_ftype) == Ok(libc::DTYPE_SOCKET))
        .filter_map(|file| Some((file.ki_fdata, i32::try_from(file.ki_pid).ok()?)))
        .collect())
}

pub(in crate::platform::bsd) fn get_process_name(pid: i32) -> io::Result<String> {
    let mib = [
        libc::CTL_KERN,
        libc::KERN_PROC2,
        libc::KERN_PROC_PID,
        pid,
        elem_size::<libc::kinfo_proc2>()?,
        1,
    ];

    // SAFETY: KERN_PROC2 returns kinfo_proc2 records of the size specified in the MIB.
    let procs = unsafe { sysctl_array::<libc::kinfo_proc2>(&mib) }?;

    // The kernel returns no entry, not an error, for a PID that no longer exists.
    procs
        .first()
        .map(|proc| c_chars_to_string(&proc.p_comm))
        .ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH))
}

pub(in crate::platform::bsd) fn get_process_path(pid: i32) -> io::Result<String> {
    let mib = [
        libc::CTL_KERN,
        libc::KERN_PROC_ARGS,
        pid,
        libc::KERN_PROC_PATHNAME,
    ];
    let mib_len =
        c_uint::try_from(mib.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;

    let mut buf = [0u8; PATH_BUF_LEN];
    let mut len: libc::size_t = buf.len();

    // SAFETY: `buf` has room for `len` bytes. The kernel writes at most that many and stores the
    // number of bytes written back into `len`.
    let rc = unsafe {
        libc::sysctl(
            mib.as_ptr(),
            mib_len,
            buf.as_mut_ptr().cast(),
            &raw mut len,
            ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }

    let written = &buf[..len.min(buf.len())];
    let end = written
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(written.len());

    Ok(String::from_utf8_lossy(&written[..end]).into_owned())
}

/// Reads the PCB list behind the sysctl `name` (for example `net.inet.tcp.pcblist`).
fn fetch_sockets(name: &CStr) -> io::Result<Vec<SocketInfo>> {
    let mib = pcblist_mib(name)?;
    // SAFETY: The protocol pcblist query returns kinfo_pcb records of the size specified in the MIB.
    let pcbs = unsafe { sysctl_array::<libc::kinfo_pcb>(&mib) }?;

    Ok(pcbs.iter().filter_map(socket_info).collect())
}

/// Resolves a PCB list sysctl name to its MIB and appends the list arguments
/// (`PCB_ALL`, no argument, element size, element count).
fn pcblist_mib(name: &CStr) -> io::Result<Vec<c_int>> {
    let suffix = [
        libc::PCB_ALL,
        0,
        elem_size::<libc::kinfo_pcb>()?,
        c_int::MAX,
    ];

    let capacity = usize::try_from(libc::CTL_MAXNAME)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut mib = vec![0; capacity];
    // In: room left for the name, keeping space for the suffix. Out: entries written.
    let mut len: libc::size_t = capacity - suffix.len();

    // SAFETY: `name` is NUL-terminated, and `mib` has room for at least `len` entries.
    if unsafe { libc::sysctlnametomib(name.as_ptr(), mib.as_mut_ptr(), &raw mut len) } != 0 {
        return Err(io::Error::last_os_error());
    }

    mib.truncate(len);
    mib.extend(suffix);

    Ok(mib)
}

/// Converts a `kinfo_pcb` entry into a [`SocketInfo`].
///
/// Returns `None` for anything that is not an IPv4/IPv6 TCP or UDP socket.
fn socket_info(pcb: &libc::kinfo_pcb) -> Option<SocketInfo> {
    let (protocol, state) = match i32::try_from(pcb.ki_protocol) {
        Ok(libc::IPPROTO_TCP) => (Protocol::TCP, SocketState::from_bsd(pcb.ki_tstate)),
        Ok(libc::IPPROTO_UDP) => (Protocol::UDP, SocketState::Unknown),
        _ => return None,
    };

    Some(SocketInfo {
        address: local_addr(pcb)?,
        protocol,
        state,
        kvaddr: pcb.ki_sockaddr,
    })
}

/// Reads the local address stored in `ki_s`, which holds a `sockaddr_in` or `sockaddr_in6`
/// depending on `ki_family`.
fn local_addr(pcb: &libc::kinfo_pcb) -> Option<SocketAddr> {
    let src = &raw const pcb.ki_s;

    match i32::try_from(pcb.ki_family) {
        Ok(libc::AF_INET) => {
            // SAFETY: `ki_s` is 264 bytes, larger than `sockaddr_in`, and holds one for
            // `AF_INET`. The read is unaligned because the union only guarantees byte alignment.
            let sin = unsafe { ptr::read_unaligned(src.cast::<libc::sockaddr_in>()) };
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::from(sin.sin_addr.s_addr.to_ne_bytes())),
                u16::from_be(sin.sin_port),
            ))
        }
        Ok(libc::AF_INET6) => {
            // SAFETY: as above, for `sockaddr_in6` and `AF_INET6`.
            let sin6 = unsafe { ptr::read_unaligned(src.cast::<libc::sockaddr_in6>()) };
            Some(SocketAddr::new(
                IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.s6_addr)),
                u16::from_be(sin6.sin6_port),
            ))
        }
        _ => None,
    }
}
