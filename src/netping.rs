//! ICMP echo, used by ping and traceroute. Blocking calls.

use std::net::{IpAddr, Ipv6Addr, ToSocketAddrs};

use windows::Win32::NetworkManagement::IpHelper::{
    ICMP_ECHO_REPLY, ICMPV6_ECHO_REPLY_LH, IP_OPTION_INFORMATION, Icmp6CreateFile, Icmp6SendEcho2,
    IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
};
use windows::Win32::Networking::WinSock::{AF_INET6, SOCKADDR_IN6};

pub struct Reply {
    pub from: IpAddr,
    pub ms: u32,
    pub ttl: Option<u8>,
    /// IP_STATUS: 0 is success, 11013 means the TTL ran out on the way
    pub status: u32,
}

pub const TTL_EXPIRED: u32 = 11013;

pub fn status_text(status: u32) -> String {
    match status {
        11002 => "目标网络不可达".into(),
        11003 => "目标主机不可达".into(),
        11010 => "请求超时".into(),
        TTL_EXPIRED | 11014 => "TTL 过期".into(),
        other => format!("错误 {other}"),
    }
}

/// IPv4 is preferred, as the old tool did.
pub fn resolve(host: &str) -> Result<IpAddr, String> {
    let host = host.trim();
    if let Ok(ip) = host.parse() {
        return Ok(ip);
    }
    let found: Vec<IpAddr> = (host, 0)
        .to_socket_addrs()
        .map_err(|e| format!("无法解析 {host}：{e}"))?
        .map(|a| a.ip())
        .collect();
    found
        .iter()
        .find(|a| a.is_ipv4())
        .or(found.first())
        .copied()
        .ok_or_else(|| format!("无法解析 {host}"))
}

pub fn echo(target: IpAddr, ttl: u8, timeout: u32) -> Result<Reply, u32> {
    let data = [b'a'; 32];
    let options = IP_OPTION_INFORMATION {
        Ttl: ttl,
        ..Default::default()
    };
    // u64 storage keeps the reply record aligned
    let mut buffer = [0u64; 128];
    let size = size_of_val(&buffer) as u32;
    let last = || {
        // SAFETY: reads the error of the call just made
        unsafe { windows::Win32::Foundation::GetLastError() }.0
    };
    match target {
        IpAddr::V4(v4) => {
            // SAFETY: handle closed below, buffers and lengths match
            unsafe {
                let handle = IcmpCreateFile().map_err(|_| last())?;
                let count = IcmpSendEcho(
                    handle,
                    u32::from_ne_bytes(v4.octets()),
                    data.as_ptr().cast(),
                    data.len() as u16,
                    Some(&options),
                    buffer.as_mut_ptr().cast(),
                    size,
                    timeout,
                );
                let error = if count == 0 { last() } else { 0 };
                drop(IcmpCloseHandle(handle));
                if count == 0 {
                    return Err(error);
                }
                let reply = &*buffer.as_ptr().cast::<ICMP_ECHO_REPLY>();
                Ok(Reply {
                    from: IpAddr::from(reply.Address.to_ne_bytes()),
                    ms: reply.RoundTripTime,
                    ttl: Some(reply.Options.Ttl),
                    status: reply.Status,
                })
            }
        }
        IpAddr::V6(v6) => {
            let source = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                ..Default::default()
            };
            let mut to = source;
            to.sin6_addr.u.Byte = v6.octets();
            // SAFETY: as above, synchronous call without event or callback
            unsafe {
                let handle = Icmp6CreateFile().map_err(|_| last())?;
                let count = Icmp6SendEcho2(
                    handle,
                    None,
                    None,
                    None,
                    &source,
                    &to,
                    data.as_ptr().cast(),
                    data.len() as u16,
                    Some(&options),
                    buffer.as_mut_ptr().cast(),
                    size,
                    timeout,
                );
                let error = if count == 0 { last() } else { 0 };
                drop(IcmpCloseHandle(handle));
                if count == 0 {
                    return Err(error);
                }
                let reply =
                    std::ptr::read_unaligned(buffer.as_ptr().cast::<ICMPV6_ECHO_REPLY_LH>());
                let words = reply.Address.sin6_addr;
                let mut bytes = [0u8; 16];
                for (pair, word) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(words) {
                    *pair = word.to_ne_bytes();
                }
                Ok(Reply {
                    from: Ipv6Addr::from(bytes).into(),
                    ms: reply.RoundTripTime,
                    ttl: None,
                    status: reply.Status,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn loopback_answers() {
        for address in ["127.0.0.1", "::1"] {
            let target = address.parse().unwrap();
            let Ok(reply) = super::echo(target, 128, 1000) else {
                panic!("no reply from {address}");
            };
            assert_eq!((reply.status, reply.from), (0, target));
        }
        assert!(super::resolve("localhost").unwrap().is_ipv4());
    }
}
