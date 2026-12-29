//! Subnet arithmetic and port list parsing.

use std::net::Ipv4Addr;

fn thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Four dotted decimal parts, nothing shorter.
fn address(text: &str) -> Option<u32> {
    text.trim().parse::<Ipv4Addr>().ok().map(u32::from)
}

fn kind(ip: u32) -> &'static str {
    let [a, b, ..] = ip.to_be_bytes();
    match (a, b) {
        (10, _) | (192, 168) | (172, 16..=31) => "私有地址",
        (127, _) => "回环地址",
        (169, 254) => "链路本地地址",
        (100, 64..=127) => "运营商级 NAT（CGNAT）",
        (224..=239, _) => "组播地址",
        (240.., _) => "保留地址",
        _ => "公网地址",
    }
}

fn binary(value: u32) -> String {
    value.to_be_bytes().map(|b| format!("{b:08b}")).join(".")
}

/// Accepts `a.b.c.d/24` and `a.b.c.d 255.255.255.0`; a bare address means /32.
pub fn subnet(input: &str) -> Result<String, &'static str> {
    let input = input.trim();
    let (ip, mask) = match input.split_once('/') {
        Some((ip, mask)) => (ip, Some(mask.trim())),
        None => match input.split_once(char::is_whitespace) {
            Some((ip, mask)) => (ip, Some(mask.trim())),
            None => (input, None),
        },
    };
    let ip = address(ip).ok_or("IP 地址格式不正确（只支持 IPv4）")?;
    let prefix = match mask {
        None => 32,
        Some(mask) if mask.contains('.') => {
            let mask = address(mask).ok_or("子网掩码不正确")?;
            if mask.leading_ones() + mask.trailing_zeros() != 32 && mask != 0 {
                return Err("子网掩码不正确");
            }
            mask.leading_ones()
        }
        Some(mask) => mask
            .parse::<u32>()
            .ok()
            .filter(|p| *p <= 32)
            .ok_or("前缀长度应为 0–32")?,
    };
    let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
    let network = ip & mask;
    let broadcast = network | !mask;
    let total = 1u64 << (32 - prefix);
    let (first, last, usable) = if prefix >= 31 {
        (network, broadcast, total)
    } else {
        (network + 1, broadcast - 1, total - 2)
    };
    let show = |v: u32| Ipv4Addr::from(v).to_string();
    let lines = [
        ("IP 地址", show(ip)),
        ("CIDR", format!("{}/{prefix}", show(network))),
        ("子网掩码", show(mask)),
        ("通配符掩码", show(!mask)),
        ("网络地址", show(network)),
        (
            "广播地址",
            if prefix >= 31 {
                "（无）".into()
            } else {
                show(broadcast)
            },
        ),
        ("可用主机范围", format!("{} – {}", show(first), show(last))),
        ("可用主机数", thousands(usable)),
        ("地址总数", thousands(total)),
        ("地址类别", kind(ip).into()),
        ("二进制掩码", binary(mask)),
        ("二进制 IP", binary(ip)),
    ];
    Ok(lines
        .iter()
        .map(|(label, value)| {
            // Pad by display width: a Chinese character takes two cells
            let width: usize = label
                .chars()
                .map(|c| if c.is_ascii() { 1 } else { 2 })
                .sum();
            format!("{label}{}{value}", " ".repeat(14 - width))
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

/// `1-1024` or `22,80,8000-8100`, at most 1024 distinct ports.
pub fn ports(input: &str) -> Result<Vec<u16>, String> {
    let mut found = std::collections::BTreeSet::new();
    for part in input.split([',', '，', ' ']).filter(|p| !p.is_empty()) {
        let bad = || format!("端口格式不正确：{part}");
        let (low, high) = part.split_once('-').unwrap_or((part, part));
        let low: u16 = low.parse().map_err(|_| bad())?;
        let high: u16 = high.parse().map_err(|_| bad())?;
        if low == 0 || high < low {
            return Err(bad());
        }
        if (high - low) as usize >= 1024 {
            return Err("一次最多扫描 1024 个端口".into());
        }
        found.extend(low..=high);
        if found.len() > 1024 {
            return Err("一次最多扫描 1024 个端口".into());
        }
    }
    if found.is_empty() {
        return Err("请输入端口".into());
    }
    Ok(found.into_iter().collect())
}

pub fn service(port: u16) -> &'static str {
    match port {
        21 => "  FTP",
        22 => "  SSH",
        23 => "  Telnet",
        25 => "  SMTP",
        53 => "  DNS",
        80 => "  HTTP",
        110 => "  POP3",
        135 => "  RPC",
        139 => "  NetBIOS",
        143 => "  IMAP",
        443 => "  HTTPS",
        445 => "  SMB",
        1433 => "  SQL Server",
        3306 => "  MySQL",
        3389 => "  远程桌面",
        5432 => "  PostgreSQL",
        6379 => "  Redis",
        8080 => "  HTTP 代理",
        27017 => "  MongoDB",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subnets() {
        let text = subnet("192.168.1.10/24").unwrap();
        assert!(text.contains("CIDR          192.168.1.0/24"), "{text}");
        assert!(text.contains("广播地址      192.168.1.255"));
        assert!(text.contains("可用主机范围  192.168.1.1 – 192.168.1.254"));
        assert!(text.contains("可用主机数    254"));
        assert!(text.contains("地址类别      私有地址"));
        assert!(text.contains("二进制掩码    11111111.11111111.11111111.00000000"));
        assert!(subnet("10.0.0.1 255.255.0.0").unwrap().contains("65,534"));
        assert!(subnet("8.8.8.8/31").unwrap().contains("（无）"));
        assert!(subnet("1.2.3.4/0").unwrap().contains("4,294,967,296"));
        assert_eq!(subnet("1.2.3/8"), Err("IP 地址格式不正确（只支持 IPv4）"));
        assert_eq!(subnet("1.2.3.4 255.0.255.0"), Err("子网掩码不正确"));
        assert_eq!(subnet("1.2.3.4/33"), Err("前缀长度应为 0–32"));
    }

    #[test]
    fn port_lists() {
        assert_eq!(
            ports("443,22 80，8000-8002,22").unwrap(),
            [22, 80, 443, 8000, 8001, 8002]
        );
        assert_eq!(ports("1-1024").unwrap().len(), 1024);
        assert!(ports("1-1025").is_err());
        assert!(ports("0").is_err() && ports("9-1").is_err() && ports("70000").is_err());
        assert_eq!(ports(" ").unwrap_err(), "请输入端口");
    }
}
