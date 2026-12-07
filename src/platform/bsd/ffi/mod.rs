use std::net::SocketAddr;
#[cfg(target_os = "freebsd")]
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::{Protocol, SocketState};

#[cfg(target_os = "freebsd")]
type KvAddr = usize;
#[cfg(target_os = "netbsd")]
type KvAddr = u64;

#[cfg(target_os = "freebsd")]
pub(super) mod freebsd;
#[cfg(target_os = "netbsd")]
pub(super) mod netbsd;
#[cfg(target_os = "openbsd")]
pub(super) mod openbsd;

#[cfg(any(target_os = "openbsd", target_os = "netbsd"))]
mod sysctl;

#[derive(Debug, Clone, Eq, PartialEq)]
pub(super) struct SocketInfo {
    pub(super) address: SocketAddr,
    pub(super) protocol: Protocol,
    pub(super) state: SocketState,
    #[cfg(any(target_os = "freebsd", target_os = "netbsd"))]
    pub(super) kvaddr: KvAddr,
}

// The C types below mirror `src/platform/bsd/native/common.h`. OpenBSD and NetBSD no longer use
// the C shim, so they are only needed on FreeBSD.

#[cfg(target_os = "freebsd")]
#[repr(C)]
pub(super) union CAddress {
    ipv4: [u8; 4],
    ipv6: [u8; 16],
}

#[cfg(target_os = "freebsd")]
#[repr(C)]
pub(super) struct CSocketAddress {
    addr: CAddress,
    family: i32,
}

#[cfg(target_os = "freebsd")]
#[repr(C)]
pub(super) struct CSocketInfo {
    address: CSocketAddress,
    kvaddr: KvAddr,
    protocol: i32,
    port: u16,
    state: i32,
}

#[cfg(target_os = "freebsd")]
impl From<&CSocketInfo> for SocketInfo {
    fn from(value: &CSocketInfo) -> Self {
        let c_sock_addr = &value.address;
        let ip = if c_sock_addr.family == libc::AF_INET {
            let octets = unsafe { c_sock_addr.addr.ipv4 };
            IpAddr::V4(Ipv4Addr::from(octets))
        } else {
            let octets = unsafe { c_sock_addr.addr.ipv6 };
            IpAddr::V6(Ipv6Addr::from(octets))
        };

        SocketInfo {
            kvaddr: value.kvaddr,
            address: SocketAddr::new(ip, value.port),
            protocol: match value.protocol {
                libc::IPPROTO_TCP => Protocol::TCP,
                _ => Protocol::UDP,
            },
            state: SocketState::from_bsd(value.state),
        }
    }
}

#[cfg(target_os = "freebsd")]
pub(super) fn socket_info_list(list: *mut CSocketInfo, nentries: usize) -> Vec<SocketInfo> {
    let mut sockets = Vec::new();

    if nentries > 0 && !list.is_null() {
        unsafe {
            let c_sockets = std::slice::from_raw_parts(list, nentries);

            for c_socket in c_sockets {
                sockets.push(c_socket.into());
            }

            libc::free(list.cast::<libc::c_void>());
        }
    }

    sockets
}
