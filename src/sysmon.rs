//! 本机采样：信息台和进程监控共用一份快照。
//!
//! 采样在独立线程里每秒跑一次，UI 只读快照，不在渲染线程里枚举进程。
//! 只读系统信息，不提供杀进程之类会改系统状态的操作。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sysinfo::{Disks, Networks, ProcessesToUpdate, System};

/// 曲线保留的采样点数（1 秒一个，约 90 秒）
pub(crate) const HIST: usize = 90;

#[derive(Clone, Default)]
pub(crate) struct DiskInfo {
    pub name: String,
    pub mount: String,
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Default)]
pub(crate) struct ProcInfo {
    pub pid: u32,
    pub name: String,
    pub cpu: f32,
    pub mem: u64,
    pub exe: String,
}

#[derive(Clone, Default)]
pub(crate) struct Snapshot {
    /// 0–100
    pub cpu: f32,
    /// 每个核心的占用，画小柱状用
    pub cores: Vec<f32>,
    pub cpu_brand: String,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub disks: Vec<DiskInfo>,
    /// 每秒收发字节
    pub net_rx: u64,
    pub net_tx: u64,
    pub net_rx_total: u64,
    pub net_tx_total: u64,
    pub uptime: u64,
    pub host: String,
    pub os: String,
    pub kernel: String,
    pub proc_count: usize,
    /// 按 CPU 降序，最多 200 条
    pub procs: Vec<ProcInfo>,
    /// (cpu, mem 百分比) 历史
    pub hist: VecDeque<(f32, f32)>,
    pub at: Option<Instant>,
}

#[derive(Clone)]
pub(crate) struct Monitor {
    pub snap: Arc<Mutex<Snapshot>>,
}

impl Monitor {
    pub(crate) fn snapshot(&self) -> Snapshot {
        self.snap.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

/// 起采样线程。只起一次，进程活着就一直采。
pub(crate) fn start() -> Monitor {
    let snap = Arc::new(Mutex::new(Snapshot::default()));
    let s2 = snap.clone();
    std::thread::Builder::new()
        .name("sysmon".into())
        .spawn(move || sampler(s2))
        .expect("sysmon thread");
    Monitor { snap }
}

fn sampler(snap: Arc<Mutex<Snapshot>>) {
    let mut sys = System::new();
    let mut nets = Networks::new_with_refreshed_list();
    let mut disks = Disks::new_with_refreshed_list();
    let mut last_at = Instant::now();
    let mut last_rx: u64 = nets.list().values().map(|n| n.total_received()).sum();
    let mut last_tx: u64 = nets.list().values().map(|n| n.total_transmitted()).sum();
    let mut hist: VecDeque<(f32, f32)> = VecDeque::with_capacity(HIST);
    let mut slow = 0u32;

    loop {
        let t0 = Instant::now();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        sys.refresh_processes(ProcessesToUpdate::All, true);

        if slow % 5 == 0 {
            nets.refresh(true);
            disks.refresh(true);
        }
        slow = slow.wrapping_add(1);

        let now = Instant::now();
        let dt = now.duration_since(last_at).as_secs_f32().max(0.05);
        last_at = now;

        let rx: u64 = nets.list().values().map(|n| n.total_received()).sum();
        let tx: u64 = nets.list().values().map(|n| n.total_transmitted()).sum();
        let d_rx = rx.saturating_sub(last_rx);
        let d_tx = tx.saturating_sub(last_tx);
        last_rx = rx;
        last_tx = tx;

        let mem_used = sys.used_memory();
        let mem_total = sys.total_memory().max(1);
        let cpu = sys.global_cpu_usage();

        let mut procs: Vec<ProcInfo> = sys
            .processes()
            .iter()
            .map(|(pid, p)| ProcInfo {
                pid: pid.as_u32(),
                name: p.name().to_string_lossy().into_owned(),
                cpu: p.cpu_usage(),
                mem: p.memory(),
                exe: p
                    .exe()
                    .map(|e| e.display().to_string())
                    .unwrap_or_default(),
            })
            .collect();
        procs.sort_by(|a, b| {
            b.cpu
                .partial_cmp(&a.cpu)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.mem.cmp(&a.mem))
        });
        let proc_count = procs.len();
        procs.truncate(200);

        let pct = mem_used as f32 / mem_total as f32 * 100.0;
        hist.push_back((cpu, pct));
        while hist.len() > HIST {
            hist.pop_front();
        }

        let dk: Vec<DiskInfo> = disks
            .list()
            .iter()
            .map(|d| DiskInfo {
                name: d.name().to_string_lossy().into_owned(),
                mount: d.mount_point().display().to_string(),
                total: d.total_space(),
                free: d.available_space(),
            })
            .collect();

        let snap_new = Snapshot {
            cpu,
            cores: sys.cpus().iter().map(|c| c.cpu_usage()).collect(),
            cpu_brand: sys
                .cpus()
                .first()
                .map(|c| c.brand().trim().to_string())
                .unwrap_or_default(),
            mem_used,
            mem_total,
            swap_used: sys.used_swap(),
            swap_total: sys.total_swap(),
            disks: dk,
            net_rx: (d_rx as f32 / dt) as u64,
            net_tx: (d_tx as f32 / dt) as u64,
            net_rx_total: rx,
            net_tx_total: tx,
            uptime: System::uptime(),
            host: System::host_name().unwrap_or_default(),
            os: format!(
                "{} {}",
                System::name().unwrap_or_default(),
                System::os_version().unwrap_or_default()
            )
            .trim()
            .to_string(),
            kernel: System::kernel_version().unwrap_or_default(),
            proc_count,
            procs,
            hist: hist.clone(),
            at: Some(now),
        };
        if let Ok(mut s) = snap.lock() {
            *s = snap_new;
        }

        let spent = t0.elapsed();
        let wait = Duration::from_millis(1000).saturating_sub(spent);
        std::thread::sleep(wait);
    }
}

/// 字节数变人类可读（1.4 GB / 320 MB）
pub(crate) fn human_bytes(v: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut f = v as f64;
    let mut i = 0;
    while f >= 1024.0 && i < UNITS.len() - 1 {
        f /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{} B", v)
    } else if f >= 100.0 {
        format!("{f:.0} {}", UNITS[i])
    } else {
        format!("{f:.1} {}", UNITS[i])
    }
}

/// 速率：1.2 MB/s
pub(crate) fn human_rate(v: u64) -> String {
    format!("{}/s", human_bytes(v))
}

/// 秒变 3 天 04:12:33
pub(crate) fn human_uptime(secs: u64) -> String {
    let d = secs / 86400;
    let h = secs % 86400 / 3600;
    let m = secs % 3600 / 60;
    let s = secs % 60;
    if d > 0 {
        format!("{d} 天 {h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}")
    }
}
