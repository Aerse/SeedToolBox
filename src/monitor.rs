//! What the server monitor reads from /proc and friends.

pub const COMMAND: &str = "head -1 /proc/stat; echo ---; cat /proc/meminfo; echo ---; cat /proc/net/dev; echo ---; \
df -hP -x tmpfs -x devtmpfs -x overlay -x squashfs 2>/dev/null; echo ---; \
ps -eo pid,user,pcpu,pmem,comm --sort=-pcpu 2>/dev/null | head -40; echo ---; cat /proc/loadavg; echo ---; cat /proc/uptime";

#[derive(Default)]
pub struct Sample {
    pub cpu_busy: u64,
    pub cpu_total: u64,
    pub mem_total: u64,
    pub mem_available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    pub rx: u64,
    pub tx: u64,
    pub load: String,
    pub uptime: String,
    pub disks: Vec<Disk>,
    pub processes: Vec<Process>,
}

pub struct Disk {
    pub mount: String,
    pub size: String,
    pub used: String,
    pub percent: String,
}

#[derive(Clone)]
pub struct Process {
    pub pid: u32,
    pub user: String,
    pub cpu: String,
    pub mem: String,
    pub command: String,
}

pub fn parse(text: &str) -> Sample {
    let text = text.replace('\r', "");
    let parts: Vec<&str> = text.split("\n---\n").collect();
    let part = |i: usize| parts.get(i).copied().unwrap_or("");
    let number = |v: &str| v.parse::<u64>().unwrap_or(0);
    let mut s = Sample::default();

    let cpu: Vec<&str> = part(0).split_whitespace().collect();
    if cpu.len() > 4 && cpu[0] == "cpu" {
        let values: Vec<u64> = cpu.iter().skip(1).take(8).map(|v| number(v)).collect();
        s.cpu_total = values.iter().sum();
        // Waiting for the disk counts as idle.
        let idle = values[3] + values.get(4).copied().unwrap_or(0);
        s.cpu_busy = s.cpu_total - idle;
    }
    for line in part(1).lines() {
        let mut words = line.split([':', ' ']).filter(|w| !w.is_empty());
        let (Some(name), Some(value)) = (words.next(), words.next()) else {
            continue;
        };
        let bytes = number(value) * 1024;
        match name {
            "MemTotal" => s.mem_total = bytes,
            "MemAvailable" => s.mem_available = bytes,
            "SwapTotal" => s.swap_total = bytes,
            "SwapFree" => s.swap_free = bytes,
            _ => {}
        }
    }
    for line in part(2).lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if name.trim() != "lo" && fields.len() >= 9 {
            s.rx += number(fields[0]);
            s.tx += number(fields[8]);
        }
    }
    for line in part(3).lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() >= 6 {
            s.disks.push(Disk {
                mount: f[5..].join(" "),
                size: f[1].into(),
                used: f[2].into(),
                percent: f[4].into(),
            });
        }
    }
    for line in part(4).lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() >= 5
            && let Ok(pid) = f[0].parse()
        {
            s.processes.push(Process {
                pid,
                user: f[1].into(),
                cpu: f[2].into(),
                mem: f[3].into(),
                command: f[4..].join(" "),
            });
        }
    }
    let load: Vec<&str> = part(5).split_whitespace().take(3).collect();
    if load.len() == 3 {
        s.load = load.join(" ");
    }
    if let Some(Ok(seconds)) = part(6).split_whitespace().next().map(str::parse::<f64>) {
        let minutes = seconds as u64 / 60;
        let (days, hours) = (minutes / 1440, minutes / 60 % 24);
        s.uptime = if days > 0 {
            format!("{days} 天 {hours} 小时")
        } else {
            format!("{hours} 小时 {} 分", minutes % 60)
        };
    }
    s
}

/// A round of output, as a server would send it.
#[cfg(test)]
pub fn example(tick: u64) -> String {
    format!(
        "cpu  {} 0 100 {} 50 0 0 0\n---\nMemTotal:  8000000 kB\nMemAvailable: {} kB\n\
         SwapTotal: 1000000 kB\nSwapFree: 750000 kB\n---\nInter-| Receive\n face |bytes\n    lo: 9 0 0 0 0 0 0 0 9 0\n  \
         eth0: {} 0 0 0 0 0 0 0 {} 0\n---\nFilesystem Size Used Avail Use% Mounted on\n\
         /dev/sda1 100G 40G 60G 40% /\n---\n  PID USER %CPU %MEM COMMAND\n    1 root 12.5 0.1 systemd\n  \
         842 www 3.0 2.5 nginx worker\n---\n0.10 0.20 0.30 1/100 999\n---\n90061.5 1000.0\n",
        100 + tick * 100,
        1000 + tick * 100,
        6_000_000 - (tick % 20) * 100_000,
        tick * 500_000,
        tick * 100_000,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_every_part() {
        let s = super::parse(&super::example(1).replace('\n', "\r\n"));
        assert_eq!((s.cpu_total, s.cpu_busy), (1450, 300));
        assert_eq!(s.mem_total - s.mem_available, 2_100_000 * 1024);
        assert_eq!((s.swap_total, s.swap_free), (1_024_000_000, 768_000_000));
        assert_eq!((s.rx, s.tx), (500_000, 100_000));
        assert_eq!(
            (s.disks[0].mount.as_str(), s.disks[0].percent.as_str()),
            ("/", "40%")
        );
        assert_eq!(s.processes.len(), 2);
        assert_eq!(s.processes[1].command, "nginx worker");
        assert_eq!(s.load, "0.10 0.20 0.30");
        assert_eq!(s.uptime, "1 天 1 小时");
    }
}
