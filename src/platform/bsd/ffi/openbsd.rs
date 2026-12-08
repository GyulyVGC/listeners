use super::SocketInfo;
use super::sysctl::{c_chars_to_string, elem_size, sysctl_array};
use crate::{Protocol, SocketState};
use std::{
    collections::HashSet,
    ffi::c_int,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

#[derive(Debug, Clone, Eq, PartialEq, Hash)]
pub(in crate::platform::bsd) struct ProcessInfo {
    pub(in crate::platform::bsd) pid: i32,
    pub(in crate::platform::bsd) name: String,
}

impl From<&libc::kinfo_proc> for ProcessInfo {
    fn from(proc: &libc::kinfo_proc) -> Self {
        ProcessInfo {
            pid: proc.p_pid,
            name: c_chars_to_string(&proc.p_comm),
        }
    }
}

pub(in crate::platform::bsd) fn get_all_processes() -> io::Result<HashSet<ProcessInfo>> {
    let mib = [
        libc::CTL_KERN,
        libc::KERN_PROC,
        libc::KERN_PROC_ALL,
        0,
        elem_size::<libc::kinfo_proc>()?,
        c_int::MAX,
    ];

    // SAFETY: KERN_PROC returns kinfo_proc records of the size specified in the MIB.
    let procs = unsafe { sysctl_array::<libc::kinfo_proc>(&mib) }?;

    Ok(procs.iter().map(ProcessInfo::from).collect())
}

pub(in crate::platform::bsd) fn get_sockets(pid: i32) -> io::Result<Vec<SocketInfo>> {
    let mib = [
        libc::CTL_KERN,
        libc::KERN_FILE,
        libc::KERN_FILE_BYPID,
        pid,
        elem_size::<libc::kinfo_file>()?,
        c_int::MAX,
    ];

    // SAFETY: KERN_FILE returns kinfo_file records of the size specified in the MIB.
    let files = unsafe { sysctl_array::<libc::kinfo_file>(&mib) }?;

    Ok(files.iter().filter_map(socket_info).collect())
}

/// Converts a `kinfo_file` entry into a [`SocketInfo`].
///
/// Returns `None` for anything that is not an IPv4/IPv6 TCP or UDP socket.
fn socket_info(file: &libc::kinfo_file) -> Option<SocketInfo> {
    if i32::try_from(file.f_type) != Ok(libc::DTYPE_SOCKET) {
        return None;
    }

    let (protocol, state) = match i32::try_from(file.so_protocol) {
        Ok(libc::IPPROTO_TCP) => (
            Protocol::TCP,
            SocketState::from_bsd(i32::try_from(file.t_state).unwrap_or(-1)),
        ),
        Ok(libc::IPPROTO_UDP) => (Protocol::UDP, SocketState::Unknown),
        _ => return None,
    };

    let ip = match i32::try_from(file.so_family) {
        Ok(libc::AF_INET) => IpAddr::V4(Ipv4Addr::from(file.inp_laddru[0].to_ne_bytes())),
        Ok(libc::AF_INET6) => IpAddr::V6(Ipv6Addr::from(ipv6_octets(&file.inp_laddru))),
        _ => return None,
    };

    // The kernel stores the 16-bit port, in network byte order, in a 32-bit field.
    let port = u16::from_be(u16::try_from(file.inp_lport).ok()?);

    Some(SocketInfo {
        address: SocketAddr::new(ip, port),
        protocol,
        state,
    })
}

/// Rebuilds the 16 address bytes from the four 32-bit words the kernel copies them into.
///
/// The words hold the address in memory order, so their native-endian bytes are the octets.
fn ipv6_octets(words: &[u32; 4]) -> [u8; 16] {
    let mut octets = [0u8; 16];
    for (chunk, word) in octets.chunks_exact_mut(4).zip(words) {
        chunk.copy_from_slice(&word.to_ne_bytes());
    }
    octets
}
