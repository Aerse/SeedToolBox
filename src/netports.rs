//! Which process owns which TCP and UDP port, and ending that process.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows::core::PWSTR;

const STATES: [&str; 13] = [
    "",
    "CLOSED",
    "LISTEN",
    "SYN_SENT",
    "SYN_RCVD",
    "ESTABLISHED",
    "FIN_WAIT1",
    "FIN_WAIT2",
    "CLOSE_WAIT",
    "CLOSING",
    "LAST_ACK",
    "TIME_WAIT",
    "DELETE_TCB",
];
const V4: u32 = 2;
const V6: u32 = 23;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PortRow {
    pub protocol: &'static str,
    pub local: String,
    pub port: u16,
    pub remote: String,
    pub state: &'static str,
    pub pid: u32,
    pub process: String,
    pub path: String,
}

impl PortRow {
    pub fn listening(&self) -> bool {
        self.state == "LISTEN" || self.protocol.starts_with("UDP")
    }

    /// `query` is a port, a PID or part of a process name or remote address.
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || self.port.to_string() == query
            || self.pid.to_string() == query
            || self.process.to_lowercase().contains(&query)
            || self.remote.to_lowercase().contains(&query)
    }

    pub fn line(&self) -> String {
        format!(
            "{}\t{}:{}\t{}\t{}\t{}\t{}",
            self.protocol, self.local, self.port, self.remote, self.state, self.pid, self.process
        )
    }
}

fn dword(row: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]])
}

/// The port sits big endian in the low half of its DWORD.
fn port(row: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([row[at], row[at + 1]])
}

fn v4(row: &[u8], at: usize) -> String {
    Ipv4Addr::new(row[at], row[at + 1], row[at + 2], row[at + 3]).to_string()
}

fn v6(row: &[u8], at: usize) -> String {
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&row[at..at + 16]);
    Ipv6Addr::from(bytes).to_string()
}

fn table(tcp: bool, family: u32) -> Result<Vec<u8>, String> {
    let mut size = 0u32;
    let mut buffer: Vec<u8> = Vec::new();
    for _ in 0..5 {
        let pointer = (!buffer.is_empty()).then(|| buffer.as_mut_ptr().cast());
        // SAFETY: the buffer holds `size` bytes, or is absent to ask for the size
        let code = unsafe {
            if tcp {
                GetExtendedTcpTable(
                    pointer,
                    &mut size,
                    false,
                    family,
                    TCP_TABLE_OWNER_PID_ALL,
                    0,
                )
            } else {
                GetExtendedUdpTable(pointer, &mut size, false, family, UDP_TABLE_OWNER_PID, 0)
            }
        };
        match code {
            0 if !buffer.is_empty() => return Ok(buffer),
            0 | 122 => {
                size += 4096;
                buffer = vec![0; size as usize];
            }
            code => return Err(std::io::Error::from_raw_os_error(code as i32).to_string()),
        }
    }
    Err("端口表不断变化".into())
}

fn parse(data: &[u8], tcp: bool, family: u32, rows: &mut Vec<PortRow>) {
    let width = match (tcp, family) {
        (true, V4) => 24,
        (true, _) => 56,
        (false, V4) => 12,
        (false, _) => 28,
    };
    let Some(count) = data.get(..4).map(|d| dword(d, 0) as usize) else {
        return;
    };
    for row in data[4..].chunks_exact(width).take(count) {
        let mut out = PortRow::default();
        if tcp {
            let (state, listen);
            if family == V4 {
                out.protocol = "TCP";
                state = dword(row, 0);
                out.local = v4(row, 4);
                out.port = port(row, 8);
                listen = state == 2;
                if !listen {
                    out.remote = format!("{}:{}", v4(row, 12), port(row, 16));
                }
                out.pid = dword(row, 20);
            } else {
                out.protocol = "TCPv6";
                state = dword(row, 48);
                out.local = v6(row, 0);
                out.port = port(row, 20);
                listen = state == 2;
                if !listen {
                    out.remote = format!("[{}]:{}", v6(row, 24), port(row, 44));
                }
                out.pid = dword(row, 52);
            }
            out.state = STATES.get(state as usize).copied().unwrap_or("");
        } else if family == V4 {
            out.protocol = "UDP";
            out.local = v4(row, 0);
            out.port = port(row, 4);
            out.pid = dword(row, 8);
        } else {
            out.protocol = "UDPv6";
            out.local = v6(row, 0);
            out.port = port(row, 20);
            out.pid = dword(row, 24);
        }
        rows.push(out);
    }
}

pub(crate) struct Process(pub(crate) HANDLE);

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenProcess and is closed once
        drop(unsafe { CloseHandle(self.0) });
    }
}

impl Process {
    pub(crate) fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> windows::core::Result<Self> {
        // SAFETY: plain call, the result is owned by the wrapper
        unsafe { OpenProcess(access, false, pid) }.map(Self)
    }

    pub(crate) fn started(&self) -> u64 {
        let mut times = [FILETIME::default(); 4];
        let [a, b, c, d] = &mut times;
        // SAFETY: four valid out pointers
        if unsafe { GetProcessTimes(self.0, a, b, c, d) }.is_err() {
            return 0;
        }
        (a.dwHighDateTime as u64) << 32 | a.dwLowDateTime as u64
    }

    pub(crate) fn path(&self) -> String {
        let mut text = [0u16; 1024];
        let mut length = text.len() as u32;
        // SAFETY: the length passed matches the buffer
        let result = unsafe {
            QueryFullProcessImageNameW(
                self.0,
                PROCESS_NAME_WIN32,
                PWSTR(text.as_mut_ptr()),
                &mut length,
            )
        };
        match result {
            Ok(()) => String::from_utf16_lossy(&text[..length as usize]),
            Err(_) => String::new(),
        }
    }
}

fn stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Names of all running processes, for the ones that cannot be opened.
fn snapshot() -> HashMap<u32, String> {
    let mut names = HashMap::new();
    // SAFETY: the snapshot handle is owned by the wrapper, the entry carries its size
    unsafe {
        let Ok(handle) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return names;
        };
        let handle = Process(handle);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = Process32FirstW(handle.0, &mut entry);
        while next.is_ok() {
            let length = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&entry.szExeFile[..length]);
            names.insert(entry.th32ProcessID, stem(&name));
            next = Process32NextW(handle.0, &mut entry);
        }
    }
    names
}

/// Name, image path and start time of one process.
fn describe(pid: u32, names: &HashMap<u32, String>) -> (String, String, u64) {
    let named = || {
        names
            .get(&pid)
            .cloned()
            .unwrap_or_else(|| "（已退出）".into())
    };
    match pid {
        0 => return ("System Idle".into(), String::new(), 0),
        4 => return ("System".into(), String::new(), 0),
        _ => {}
    }
    let Ok(process) = Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return (named(), String::new(), 0);
    };
    let path = process.path();
    let name = if path.is_empty() {
        named()
    } else {
        stem(&path)
    };
    (name, path, process.started())
}

/// All endpoints, ordered by port then protocol.
pub fn list() -> Result<Vec<PortRow>, String> {
    let mut rows = Vec::new();
    for (tcp, family) in [(true, V4), (true, V6), (false, V4), (false, V6)] {
        parse(&table(tcp, family)?, tcp, family, &mut rows);
    }
    let names = snapshot();
    let mut cache: HashMap<u32, (String, String, u64)> = HashMap::new();
    for row in &mut rows {
        let (name, path, _) = cache
            .entry(row.pid)
            .or_insert_with(|| describe(row.pid, &names));
        row.process.clone_from(name);
        row.path.clone_from(path);
    }
    rows.sort_by_key(|r| (r.port, r.protocol));
    Ok(rows)
}

/// Ends `pid` if it is still the process the user saw as `name`.
pub fn kill(pid: u32, name: &str) -> Result<(), String> {
    if pid <= 4 {
        return Err("这是系统进程，不能结束".into());
    }
    if pid == std::process::id() {
        return Err("这是 SeedToolBox 自己".into());
    }
    let denied = |_| "结束失败：拒绝访问，请以管理员身份运行".to_string();
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
    let process = Process::open(pid, access).map_err(denied)?;
    // The open handle keeps the PID from being reused between this check and the kill
    let path = process.path();
    let current = if path.is_empty() {
        snapshot().remove(&pid).unwrap_or_default()
    } else {
        stem(&path)
    };
    if !current.eq_ignore_ascii_case(name) {
        return Err(format!("PID {pid} 已不是 {name}，未结束任何进程"));
    }
    // SAFETY: the handle was opened with terminate and synchronize access
    unsafe {
        TerminateProcess(process.0, 1).map_err(denied)?;
        if WaitForSingleObject(process.0, 3000) != WAIT_OBJECT_0 {
            return Err(format!("{name}（PID {pid}）尚未退出"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, UdpSocket};

    #[test]
    fn own_sockets_are_listed() {
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let tcp6 = TcpListener::bind("[::1]:0").unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let client = std::net::TcpStream::connect(tcp.local_addr().unwrap()).unwrap();
        let rows = super::list().unwrap();
        let me = std::process::id();
        let find = |protocol: &str, port: u16| {
            rows.iter()
                .find(|r| r.protocol == protocol && r.port == port && r.pid == me)
                .unwrap_or_else(|| panic!("{protocol} {port} missing"))
        };
        // The pending connection shares this port and pid, so ask for the listener
        let port = tcp.local_addr().unwrap().port();
        find("TCP", port);
        let listen = rows
            .iter()
            .find(|r| r.protocol == "TCP" && r.port == port && r.state == "LISTEN")
            .expect("listener");
        assert_eq!(
            (listen.state, listen.local.as_str()),
            ("LISTEN", "127.0.0.1")
        );
        assert!(listen.remote.is_empty() && listen.listening());
        assert!(
            listen.process.starts_with("seedtoolbox"),
            "{}",
            listen.process
        );
        assert_eq!(
            find("TCPv6", tcp6.local_addr().unwrap().port()).local,
            "::1"
        );
        assert!(find("UDP", udp.local_addr().unwrap().port()).listening());
        let out = find("TCP", client.local_addr().unwrap().port());
        assert_eq!(out.state, "ESTABLISHED");
        assert_eq!(out.remote, tcp.local_addr().unwrap().to_string());
    }

    #[test]
    fn kill_checks_the_name() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assert!(
            super::kill(child.id(), "notepad")
                .unwrap_err()
                .contains("已不是")
        );
        assert!(child.try_wait().unwrap().is_none());
        super::kill(child.id(), "PING").unwrap();
        assert!(child.try_wait().unwrap().is_some());
        assert!(super::kill(4, "System").is_err());
    }
}
