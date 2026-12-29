//! CPU, memory, GPU and network readings, taken once a second on their own threads.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures::channel::mpsc;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2};
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::w;

/// Percentages are 0–100; `gpu` is -1 when it cannot be read.
#[derive(Clone, Copy, Default)]
pub struct Sample {
    pub cpu: f64,
    pub memory: f64,
    pub memory_used: u64,
    pub memory_total: u64,
    pub gpu: f64,
    pub down: f64,
    pub up: f64,
}

pub fn rate(bytes: f64) -> String {
    if bytes >= (1u64 << 30) as f64 {
        format!("{:.1} GB/s", bytes / (1u64 << 30) as f64)
    } else if bytes >= (1u64 << 20) as f64 {
        format!("{:.1} MB/s", bytes / (1u64 << 20) as f64)
    } else {
        format!("{:.0} KB/s", bytes / 1024.)
    }
}

pub fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
}

/// Starts sampling; it stops when the receiver is dropped.
pub fn start() -> mpsc::UnboundedReceiver<Sample> {
    let (sender, receiver) = mpsc::unbounded();
    // Reading the GPU counters can take long with many processes, so it has its own thread.
    let gpu = Arc::new(AtomicU64::new((-1f64).to_bits()));
    let shown = gpu.clone();
    std::thread::spawn(move || {
        let Some(counters) = Gpu::open() else { return };
        // The sampling thread holds the other reference.
        while Arc::strong_count(&gpu) > 1 {
            std::thread::sleep(Duration::from_secs(1));
            gpu.store(counters.read().to_bits(), Ordering::Relaxed);
        }
    });
    std::thread::spawn(move || {
        let mut cpu = times();
        let mut net = (traffic(), Instant::now());
        while !sender.is_closed() {
            std::thread::sleep(Duration::from_secs(1));
            let next = times();
            let traffic = traffic();
            let seconds = net.1.elapsed().as_secs_f64().max(0.001);
            let mut sample = Sample {
                cpu: busy(cpu, next),
                gpu: f64::from_bits(shown.load(Ordering::Relaxed)),
                down: traffic.0.saturating_sub(net.0.0) as f64 / seconds,
                up: traffic.1.saturating_sub(net.0.1) as f64 / seconds,
                ..Default::default()
            };
            (cpu, net) = (next, (traffic, Instant::now()));
            let mut memory = MEMORYSTATUSEX {
                dwLength: size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            // SAFETY: the structure is a local with its length set.
            if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() {
                sample.memory = f64::from(memory.dwMemoryLoad);
                sample.memory_total = memory.ullTotalPhys;
                sample.memory_used = memory.ullTotalPhys - memory.ullAvailPhys;
            }
            if sender.unbounded_send(sample).is_err() {
                break;
            }
        }
    });
    receiver
}

/// (idle, kernel including idle, user)
fn times() -> (u64, u64, u64) {
    let mut t = [FILETIME::default(); 3];
    let [idle, kernel, user] = &mut t;
    // SAFETY: the three pointers are distinct locals.
    let _ = unsafe { GetSystemTimes(Some(idle), Some(kernel), Some(user)) };
    let value = |f: FILETIME| u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime);
    (value(t[0]), value(t[1]), value(t[2]))
}

fn busy(last: (u64, u64, u64), next: (u64, u64, u64)) -> f64 {
    let total = next.1.saturating_sub(last.1) + next.2.saturating_sub(last.2);
    if total == 0 {
        return 0.;
    }
    let idle = next.0.saturating_sub(last.0);
    (100. * total.saturating_sub(idle) as f64 / total as f64).clamp(0., 100.)
}

/// Bytes received and sent by the interfaces that are up.
fn traffic() -> (u64, u64) {
    let mut table = std::ptr::null_mut();
    let mut total = (0, 0);
    // SAFETY: the table is read within its count and freed once.
    unsafe {
        if GetIfTable2(&mut table).is_err() || table.is_null() {
            return total;
        }
        let rows =
            std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        for row in rows {
            // 24 is loopback, 131 tunnel; filter drivers repeat their adapter's traffic.
            let filter = row.InterfaceAndOperStatusFlags._bitfield & 2 != 0;
            if row.OperStatus.0 != 1 || row.Type == 24 || row.Type == 131 || filter {
                continue;
            }
            total.0 += row.InOctets;
            total.1 += row.OutOctets;
        }
        FreeMibTable(table as *const _);
    }
    total
}

struct Gpu {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl Gpu {
    fn open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: the out pointers are locals; the query is closed on drop.
        unsafe {
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let mut gpu = Self {
                query,
                counter: PDH_HCOUNTER::default(),
            };
            let path = w!("\\GPU Engine(*)\\Utilization Percentage");
            if PdhAddEnglishCounterW(query, path, 0, &mut gpu.counter) != 0 {
                return None;
            }
            PdhCollectQueryData(query);
            Some(gpu)
        }
    }

    /// Like Task Manager: each engine's use summed over processes, and the busiest one counts.
    fn read(&self) -> f64 {
        let (mut bytes, mut count) = (0u32, 0u32);
        // SAFETY: the first call asks for the size; the buffer of u64 is large and aligned enough.
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return -1.;
            }
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut bytes,
                &mut count,
                None,
            );
            if bytes == 0 {
                return 0.;
            }
            let mut buffer = vec![0u64; (bytes as usize).div_ceil(8)];
            let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let status = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut bytes,
                &mut count,
                Some(items),
            );
            if status != 0 {
                return -1.;
            }
            let mut engines: HashMap<String, f64> = HashMap::new();
            for item in std::slice::from_raw_parts(items, count as usize) {
                let name = item.szName.to_string().unwrap_or_default();
                if let (0 | 1, Some(engine)) = (item.FmtValue.CStatus, engine_of(&name)) {
                    *engines.entry(engine.to_string()).or_default() +=
                        item.FmtValue.Anonymous.doubleValue;
                }
            }
            engines.values().fold(0., |a: f64, b| a.max(*b)).min(100.)
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: the query was opened by `open` and is closed once.
        unsafe { PdhCloseQuery(self.query) };
    }
}

/// "pid_12_luid_0x0_0x1_phys_0_eng_3_engtype_3D" → "luid_0x0_0x1_phys_0_eng_3".
fn engine_of(instance: &str) -> Option<&str> {
    let start = instance.find("luid_")?;
    let end = instance.find("_engtype_")?;
    instance.get(start..end)
}

#[cfg(test)]
mod tests {
    #[test]
    fn formats_and_parses() {
        assert_eq!(super::rate(2048.), "2 KB/s");
        assert_eq!(super::rate(3. * 1048576.), "3.0 MB/s");
        assert_eq!(super::busy((0, 0, 0), (25, 50, 50)), 75.);
        assert_eq!(
            super::engine_of("pid_1_luid_0x0_0x1_phys_0_eng_3_engtype_3D"),
            Some("luid_0x0_0x1_phys_0_eng_3")
        );
    }
}
