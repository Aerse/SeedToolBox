//! Network adapters and their addresses.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_GATEWAYS, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ADDRESS,
};

#[derive(Default)]
struct Adapter {
    name: String,
    description: String,
    kind: u32,
    up: bool,
    mac: String,
    speed: u64,
    v4: Vec<String>,
    v6: Vec<String>,
    gateways: Vec<String>,
    dns: Vec<String>,
    dhcp: bool,
}

/// # Safety
/// `address` must be one filled in by GetAdaptersAddresses and still alive.
unsafe fn ip(address: &SOCKET_ADDRESS) -> Option<IpAddr> {
    let pointer = address.lpSockaddr;
    if pointer.is_null() {
        return None;
    }
    // SAFETY: the family says which structure sits behind the pointer
    unsafe {
        match (*pointer).sa_family {
            AF_INET => {
                let v4 = &*pointer.cast::<SOCKADDR_IN>();
                Some(Ipv4Addr::from(v4.sin_addr.S_un.S_addr.to_ne_bytes()).into())
            }
            AF_INET6 => {
                let v6 = &*pointer.cast::<SOCKADDR_IN6>();
                Some(Ipv6Addr::from(v6.sin6_addr.u.Byte).into())
            }
            _ => None,
        }
    }
}

fn collect() -> Result<Vec<Adapter>, String> {
    let mut size = 16 * 1024u32;
    for _ in 0..5 {
        // u64 storage keeps the records aligned
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: the buffer holds at least `size` bytes
        let code = unsafe {
            GetAdaptersAddresses(0, GAA_FLAG_INCLUDE_GATEWAYS, None, Some(first), &mut size)
        };
        match code {
            // SAFETY: the list lives inside `buffer`, which outlives the walk
            0 => return Ok(unsafe { walk(first) }),
            111 => size += 4096,
            232 => return Ok(Vec::new()),
            code => return Err(std::io::Error::from_raw_os_error(code as i32).to_string()),
        }
    }
    Err("网卡列表不断变化".into())
}

/// # Safety
/// `next` must be the head of a list filled in by GetAdaptersAddresses.
unsafe fn walk(mut next: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<Adapter> {
    let mut adapters = Vec::new();
    // SAFETY: every pointer followed belongs to the same list
    unsafe {
        while let Some(a) = next.as_ref() {
            next = a.Next;
            // 24 is the loopback interface type
            if a.IfType == 24 {
                continue;
            }
            let length = (a.PhysicalAddressLength as usize).min(8);
            let mut out = Adapter {
                name: a.FriendlyName.to_string().unwrap_or_default(),
                description: a.Description.to_string().unwrap_or_default(),
                kind: a.IfType,
                up: a.OperStatus.0 == 1,
                mac: a.PhysicalAddress[..length]
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join("-"),
                speed: a.TransmitLinkSpeed,
                // Bit 2 of the flags is Dhcpv4Enabled
                dhcp: a.Anonymous2.Flags & 0x4 != 0,
                ..Default::default()
            };
            let mut unicast = a.FirstUnicastAddress;
            while let Some(u) = unicast.as_ref() {
                unicast = u.Next;
                match ip(&u.Address) {
                    Some(IpAddr::V4(v4)) => {
                        out.v4.push(format!("{v4}/{}", u.OnLinkPrefixLength));
                    }
                    Some(IpAddr::V6(v6)) => out.v6.push(v6.to_string()),
                    None => {}
                }
            }
            let mut gateway = a.FirstGatewayAddress;
            while let Some(g) = gateway.as_ref() {
                gateway = g.Next;
                out.gateways.extend(ip(&g.Address).map(|g| g.to_string()));
            }
            let mut dns = a.FirstDnsServerAddress;
            while let Some(d) = dns.as_ref() {
                dns = d.Next;
                out.dns.extend(ip(&d.Address).map(|d| d.to_string()));
            }
            adapters.push(out);
        }
    }
    adapters
}

fn kind(kind: u32) -> String {
    match kind {
        6 => "以太网".into(),
        71 => "无线网络".into(),
        131 => "隧道".into(),
        23 => "PPP".into(),
        other => format!("类型 {other}"),
    }
}

fn speed(bits: u64) -> String {
    if bits == 0 || bits == u64::MAX {
        return "未知".into();
    }
    let (value, unit) = if bits >= 1_000_000_000 {
        (bits as f64 / 1e9, "Gbps")
    } else {
        (bits as f64 / 1e6, "Mbps")
    };
    let text = format!("{value:.1}");
    format!("{} {unit}", text.trim_end_matches(".0"))
}

pub fn report() -> String {
    let computer = std::env::var("COMPUTERNAME").unwrap_or_default();
    let mut text = format!("计算机名：{computer}\n");
    let mut adapters = match collect() {
        Ok(adapters) => adapters,
        Err(error) => return format!("{text}读取网卡失败：{error}"),
    };
    adapters.sort_by_key(|a| (!a.up, a.gateways.is_empty()));
    for a in adapters {
        let state = if a.up { "已连接" } else { "未连接" };
        text += &format!("\n■ {}（{state}）\n", a.name);
        let mut line = |label: &str, value: &str| {
            if !value.is_empty() {
                text += &format!("    {label}：{value}\n");
            }
        };
        line("描述", &a.description);
        line("类型", &kind(a.kind));
        line("MAC", &a.mac);
        if a.up {
            line("速率", &speed(a.speed));
        }
        line("IPv4", &a.v4.join("、"));
        line("IPv6", &a.v6.join("、"));
        line("网关", &a.gateways.join("、"));
        line("DNS", &a.dns.join("、"));
        line("DHCP", if a.dhcp { "是" } else { "否" });
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn lists_adapters() {
        let text = super::report();
        assert!(text.contains("■ ") && text.contains("MAC："), "{text}");
    }
}
