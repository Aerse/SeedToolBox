//! Reverse lookup and console codepage decoding.

use std::net::{IpAddr, SocketAddr};

use windows::Win32::Globalization::{CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
use windows::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, GetNameInfoW, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6, socklen_t,
};

/// Empty when the address has no name. Blocking.
pub fn reverse(ip: IpAddr) -> String {
    // Makes sure Winsock is started
    drop(std::net::UdpSocket::bind("127.0.0.1:0"));
    let mut name = [0u16; 1025];
    let code = match SocketAddr::new(ip, 0) {
        SocketAddr::V4(a) => {
            let mut raw = SOCKADDR_IN {
                sin_family: AF_INET,
                ..Default::default()
            };
            raw.sin_addr.S_un.S_addr = u32::from_ne_bytes(a.ip().octets());
            // SAFETY: the length matches the structure behind the pointer
            unsafe {
                GetNameInfoW(
                    std::ptr::from_ref(&raw).cast::<SOCKADDR>(),
                    socklen_t(size_of::<SOCKADDR_IN>() as i32),
                    Some(&mut name),
                    None,
                    4, // NI_NAMEREQD
                )
            }
        }
        SocketAddr::V6(a) => {
            let mut raw = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                ..Default::default()
            };
            raw.sin6_addr.u.Byte = a.ip().octets();
            // SAFETY: as above
            unsafe {
                GetNameInfoW(
                    std::ptr::from_ref(&raw).cast::<SOCKADDR>(),
                    socklen_t(size_of::<SOCKADDR_IN6>() as i32),
                    Some(&mut name),
                    None,
                    4,
                )
            }
        }
    };
    if code != 0 {
        return String::new();
    }
    let length = name.iter().position(|&c| c == 0).unwrap_or(0);
    String::from_utf16_lossy(&name[..length])
}

/// Text written by a console program in the OEM codepage.
pub fn oem(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let mut wide = vec![0u16; bytes.len()];
    // SAFETY: a byte never becomes more than one UTF-16 unit
    let length = unsafe {
        MultiByteToWideChar(
            CP_OEMCP,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut wide),
        )
    };
    String::from_utf16_lossy(&wide[..length.max(0) as usize])
}
