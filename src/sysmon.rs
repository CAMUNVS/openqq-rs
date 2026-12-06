//! 本机采样：信息台和进程监控共用一份快照。
//!
//! 采样在独立线程里每秒跑一次，UI 只读快照，不在渲染线程里枚举进程。
//! 只读系统信息，不提供杀进程之类会改系统状态的操作。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sysinfo::{CpuRefreshKind, Disks, Networks, ProcessesToUpdate, System};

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
    /// sysinfo 的 ProcessStatus Debug 名，界面负责翻成中文
    pub status: String,
    pub cpu: f32,
    pub mem: u64,
    /// 本次刷新间隔内的磁盘读写，单位字节/秒
    pub disk_read: u64,
    pub disk_write: u64,
    pub exe: String,
}

#[derive(Clone, Default)]
pub(crate) struct Snapshot {
    /// 0–100
    pub cpu: f32,
    /// 每个核心的占用，画小柱状用
    pub cores: Vec<f32>,
    pub cpu_brand: String,
    /// 当前频率（MHz），取第一个逻辑核
    pub cpu_freq: u64,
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
    /// 按 CPU 降序，最多 400 条
    pub procs: Vec<ProcInfo>,
    /// (cpu, mem 百分比) 历史
    pub hist: VecDeque<(f32, f32)>,
    /// 每个逻辑核的占用历史，CPU 详情页的「内核」网格用
    pub core_hist: Vec<VecDeque<f32>>,
    /// 主磁盘读写速率历史（字节/秒）
    pub disk_hist: VecDeque<f32>,
    /// 当前所有进程磁盘读写合计（字节/秒）
    pub disk_rate: u64,
    /// (接收, 发送) 字节/秒历史
    pub net_hist: VecDeque<(f32, f32)>,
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
    let mut core_hist: Vec<VecDeque<f32>> = Vec::new();
    let mut disk_hist: VecDeque<f32> = VecDeque::with_capacity(HIST);
    let mut net_hist: VecDeque<(f32, f32)> = VecDeque::with_capacity(HIST);
    let mut slow = 0u32;

    loop {
        let t0 = Instant::now();
        sys.refresh_cpu_specifics(CpuRefreshKind::nothing().with_cpu_usage().with_frequency());
        sys.refresh_memory();
        sys.refresh_processes(ProcessesToUpdate::All, true);

        nets.refresh(false);
        if slow % 5 == 0 {
            disks.refresh(true);
        }
        let first_sample = slow == 0;
        slow = slow.wrapping_add(1);

        let now = Instant::now();
        let dt = now.duration_since(last_at).as_secs_f32().max(0.05);
        last_at = now;

        let rx: u64 = nets.list().values().map(|n| n.total_received()).sum();
        let tx: u64 = nets.list().values().map(|n| n.total_transmitted()).sum();
        let d_rx = if first_sample {
            0
        } else {
            rx.saturating_sub(last_rx)
        };
        let d_tx = if first_sample {
            0
        } else {
            tx.saturating_sub(last_tx)
        };
        last_rx = rx;
        last_tx = tx;
        let rx_rate = (d_rx as f32 / dt) as u64;
        let tx_rate = (d_tx as f32 / dt) as u64;

        let mem_used = sys.used_memory();
        let mem_total = sys.total_memory().max(1);
        let cpu = sys.global_cpu_usage();
        let cores: Vec<f32> = sys.cpus().iter().map(|c| c.cpu_usage()).collect();
        if core_hist.len() != cores.len() {
            core_hist = cores.iter().map(|_| VecDeque::with_capacity(HIST)).collect();
        }
        if !first_sample {
            for (i, c) in cores.iter().enumerate() {
                core_hist[i].push_back(*c);
                while core_hist[i].len() > HIST {
                    core_hist[i].pop_front();
                }
            }
        }

        let mut procs: Vec<ProcInfo> = sys
            .processes()
            .iter()
            .map(|(pid, p)| {
                let (disk_read, disk_write) = if first_sample {
                    (0, 0)
                } else {
                    let du = p.disk_usage();
                    (
                        (du.read_bytes as f32 / dt) as u64,
                        (du.written_bytes as f32 / dt) as u64,
                    )
                };
                ProcInfo {
                    pid: pid.as_u32(),
                    name: p.name().to_string_lossy().into_owned(),
                    status: format!("{:?}", p.status()),
                    cpu: p.cpu_usage() / cores.len().max(1) as f32,
                    mem: p.memory(),
                    disk_read,
                    disk_write,
                    exe: p
                        .exe()
                        .map(|e| e.display().to_string())
                        .unwrap_or_default(),
                }
            })
            .collect();
        procs.sort_by(|a, b| {
            b.cpu
                .partial_cmp(&a.cpu)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.mem.cmp(&a.mem))
        });
        let proc_count = procs.len();
        let disk_rate = procs
            .iter()
            .map(|p| p.disk_read.saturating_add(p.disk_write))
            .sum::<u64>();
        procs.truncate(400);

        let pct = mem_used as f32 / mem_total as f32 * 100.0;
        if !first_sample {
            hist.push_back((cpu, pct));
            while hist.len() > HIST {
                hist.pop_front();
            }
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

        disk_hist.push_back(disk_rate as f32);
        while disk_hist.len() > HIST {
            disk_hist.pop_front();
        }
        if !first_sample {
            net_hist.push_back((rx_rate as f32, tx_rate as f32));
            while net_hist.len() > HIST {
                net_hist.pop_front();
            }
        }

        let snap_new = Snapshot {
            cpu,
            cores: cores.clone(),
            cpu_brand: sys
                .cpus()
                .first()
                .map(|c| c.brand().trim().to_string())
                .unwrap_or_default(),
            cpu_freq: sys.cpus().first().map(|c| c.frequency()).unwrap_or(0),
            mem_used,
            mem_total,
            swap_used: sys.used_swap(),
            swap_total: sys.total_swap(),
            disks: dk,
            net_rx: rx_rate,
            net_tx: tx_rate,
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
            core_hist: core_hist.clone(),
            disk_hist: disk_hist.clone(),
            disk_rate,
            net_hist: net_hist.clone(),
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
