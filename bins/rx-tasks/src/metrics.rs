use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use core_arena::InlineStr;
use core_ui::WakeHandle;

pub const HISTORY_LEN: usize = 60;

pub fn push_history(buf: &mut [f32; HISTORY_LEN], val: f32) {
    buf.copy_within(1.., 0);
    buf[HISTORY_LEN - 1] = val;
}

#[derive(Clone, Debug)]
pub struct CpuMetrics {
    pub model: InlineStr<80>,
    pub usage_pct: f32,
    pub history: [f32; HISTORY_LEN],
    pub cur_ghz: f32,
    pub base_ghz: f32,
    pub processes: u32,
    pub threads: u32,
    pub uptime_secs: u64,
    pub sockets: u32,
    pub cores: u32,
    pub logical: u32,
    pub virtualization: bool,
    pub l1_cache: InlineStr<16>,
    pub l2_cache: InlineStr<16>,
    pub l3_cache: InlineStr<16>,
    prev_total: u64,
    prev_idle: u64,
}

impl Default for CpuMetrics {
    fn default() -> Self {
        Self {
            model: InlineStr::from_str_truncate("CPU"),
            usage_pct: 0.0,
            history: [0.0; HISTORY_LEN],
            cur_ghz: 0.0,
            base_ghz: 0.0,
            processes: 0,
            threads: 0,
            uptime_secs: 0,
            sockets: 1,
            cores: 1,
            logical: 1,
            virtualization: false,
            l1_cache: InlineStr::from_str_truncate("-"),
            l2_cache: InlineStr::from_str_truncate("-"),
            l3_cache: InlineStr::from_str_truncate("-"),
            prev_total: 0,
            prev_idle: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MemMetrics {
    pub total_kb: u64,
    pub used_kb: u64,
    pub avail_kb: u64,
    pub cached_kb: u64,
    pub buffers_kb: u64,
    pub slab_kb: u64,
    pub active_kb: u64,
    pub committed_kb: u64,
    pub commit_limit_kb: u64,
    pub swap_total_kb: u64,
    pub swap_used_kb: u64,
    pub usage_pct: f32,
    pub history: [f32; HISTORY_LEN],
}

impl Default for MemMetrics {
    fn default() -> Self {
        Self {
            total_kb: 0,
            used_kb: 0,
            avail_kb: 0,
            cached_kb: 0,
            buffers_kb: 0,
            slab_kb: 0,
            active_kb: 0,
            committed_kb: 0,
            commit_limit_kb: 0,
            swap_total_kb: 0,
            swap_used_kb: 0,
            usage_pct: 0.0,
            history: [0.0; HISTORY_LEN],
        }
    }
}

#[derive(Clone, Debug)]
pub struct DiskMetrics {
    pub dev: InlineStr<24>,
    pub model: InlineStr<48>,
    pub kind: InlineStr<8>,
    pub capacity_bytes: u64,
    pub is_system: bool,
    pub active_pct: f32,
    pub avg_resp_ms: f32,
    pub read_bps: f32,
    pub write_bps: f32,
    pub active_history: [f32; HISTORY_LEN],
    pub read_history: [f32; HISTORY_LEN],
    pub write_history: [f32; HISTORY_LEN],
    prev_read_sectors: u64,
    prev_write_sectors: u64,
    prev_io_ms: u64,
    prev_ios_completed: u64,
    prev_weighted_ms: u64,
}

#[cfg(test)]
impl DiskMetrics {
    pub fn from_test() -> Self {
        Self {
            dev: InlineStr::new(),
            model: InlineStr::new(),
            kind: InlineStr::new(),
            capacity_bytes: 0,
            is_system: false,
            active_pct: 0.0,
            avg_resp_ms: 0.0,
            read_bps: 0.0,
            write_bps: 0.0,
            active_history: [0.0; HISTORY_LEN],
            read_history: [0.0; HISTORY_LEN],
            write_history: [0.0; HISTORY_LEN],
            prev_read_sectors: 0,
            prev_write_sectors: 0,
            prev_io_ms: 0,
            prev_ios_completed: 0,
            prev_weighted_ms: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct NetMetrics {
    pub iface: InlineStr<24>,
    pub conn_type: InlineStr<16>,
    pub adapter: InlineStr<48>,
    pub operstate: InlineStr<16>,
    pub ipv4: InlineStr<32>,
    pub ipv6: InlineStr<64>,
    pub rx_bps: f32,
    pub tx_bps: f32,
    pub rx_history: [f32; HISTORY_LEN],
    pub tx_history: [f32; HISTORY_LEN],
    prev_rx_bytes: u64,
    prev_tx_bytes: u64,
}

#[cfg(test)]
impl NetMetrics {
    pub fn from_test() -> Self {
        Self {
            iface: InlineStr::new(),
            conn_type: InlineStr::new(),
            adapter: InlineStr::new(),
            operstate: InlineStr::new(),
            ipv4: InlineStr::new(),
            ipv6: InlineStr::new(),
            rx_bps: 0.0,
            tx_bps: 0.0,
            rx_history: [0.0; HISTORY_LEN],
            tx_history: [0.0; HISTORY_LEN],
            prev_rx_bytes: 0,
            prev_tx_bytes: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct GpuMetrics {
    pub index: u32,
    pub name: InlineStr<64>,
    pub driver: InlineStr<32>,
    pub pci_slot: InlineStr<24>,
    pub busy_pct: f32,
    pub copy_pct: f32,
    pub encode_pct: f32,
    pub decode_pct: f32,
    pub busy_history: [f32; HISTORY_LEN],
    pub copy_history: [f32; HISTORY_LEN],
    pub encode_history: [f32; HISTORY_LEN],
    pub decode_history: [f32; HISTORY_LEN],
    pub vram_used_bytes: u64,
    pub vram_total_bytes: u64,
    pub vram_history: [f32; HISTORY_LEN],
    pub shared_used_bytes: u64,
    pub shared_total_bytes: u64,
    pub shared_history: [f32; HISTORY_LEN],
    pub temp_c: Option<i32>,
}

#[derive(Clone)]
pub struct SystemTelemetry {
    pub cpu: CpuMetrics,
    pub mem: MemMetrics,
    pub disks: Vec<DiskMetrics>,
    pub nets: Vec<NetMetrics>,
    pub gpus: Vec<GpuMetrics>,
    has_nvidia_smi: bool,
    last_sample: Instant,
    tick_count: u64,
}

impl Default for SystemTelemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemTelemetry {
    pub fn new() -> Self {
        Self {
            cpu: CpuMetrics::default(),
            mem: MemMetrics::default(),
            disks: Vec::new(),
            nets: Vec::new(),
            gpus: Vec::new(),
            has_nvidia_smi: false,
            last_sample: Instant::now(),
            tick_count: 0,
        }
    }

    fn init_static(&mut self) {
        init_cpu_static(&mut self.cpu);
        self.disks = discover_disks();
        self.nets = discover_nets();
        self.gpus = discover_gpus();
        self.has_nvidia_smi = command_exists("nvidia-smi");
    }

    fn sample(&mut self) {
        let now = Instant::now();
        let dt_secs = if self.tick_count == 0 {
            1.0
        } else {
            now.duration_since(self.last_sample)
                .as_secs_f32()
                .clamp(0.1, 10.0)
        };
        let dt_ms = dt_secs * 1000.0;

        sample_cpu(&mut self.cpu);
        sample_mem(&mut self.mem);
        sample_disks(&mut self.disks, dt_secs, dt_ms, self.tick_count == 0);
        sample_nets(&mut self.nets, dt_secs, self.tick_count == 0);
        if self.tick_count.is_multiple_of(10) {
            refresh_net_ips(&mut self.nets);
        }
        sample_gpus(&mut self.gpus, &self.mem, self.has_nvidia_smi);

        self.last_sample = now;
        self.tick_count += 1;
    }
}

fn publish_snapshot(
    latest: &Arc<Mutex<Option<SystemTelemetry>>>,
    waker: &Arc<OnceLock<WakeHandle>>,
    snapshot: SystemTelemetry,
) {
    if let Ok(mut guard) = latest.lock() {
        *guard = Some(snapshot);
    }
    if let Some(w) = waker.get() {
        w.wake();
    }
}

pub struct TelemetryWorker {
    trigger_tx: mpsc::SyncSender<()>,
    latest: Arc<Mutex<Option<SystemTelemetry>>>,
    waker: Arc<OnceLock<WakeHandle>>,
}

impl TelemetryWorker {
    pub fn spawn(refresh_interval: Duration) -> Self {
        let (trigger_tx, trigger_rx) = mpsc::sync_channel(1);
        let latest = Arc::new(Mutex::new(None));
        let waker = Arc::new(OnceLock::<WakeHandle>::new());

        let worker_latest = Arc::clone(&latest);
        let worker_waker = Arc::clone(&waker);
        let run = move || {
            let mut telemetry = SystemTelemetry::new();
            telemetry.init_static();
            telemetry.sample();
            publish_snapshot(&worker_latest, &worker_waker, telemetry.clone());

            loop {
                match trigger_rx.recv_timeout(refresh_interval) {
                    Ok(()) => {
                        while trigger_rx.try_recv().is_ok() {}
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                telemetry.sample();
                publish_snapshot(&worker_latest, &worker_waker, telemetry.clone());
            }
        };

        if std::thread::Builder::new()
            .name("rx-tasks-metrics".to_string())
            .spawn(run)
            .is_err()
        {
            // El hilo se gestiona por cierre del canal; si falla por nombre, no bloqueamos el arranque.
        }

        Self {
            trigger_tx,
            latest,
            waker,
        }
    }

    pub fn set_waker(&self, waker: WakeHandle) {
        let _ = self.waker.set(waker.clone());
        waker.wake();
    }

    pub fn request_refresh(&self) {
        let _ = self.trigger_tx.try_send(());
    }

    pub fn poll(&self) -> Option<SystemTelemetry> {
        self.latest.lock().ok().and_then(|mut guard| guard.take())
    }

    #[cfg(test)]
    pub fn new_for_test() -> (Self, mpsc::Receiver<()>) {
        let (trigger_tx, trigger_rx) = mpsc::sync_channel(1);
        (
            Self {
                trigger_tx,
                latest: Arc::new(Mutex::new(None)),
                waker: Arc::new(OnceLock::new()),
            },
            trigger_rx,
        )
    }

    #[cfg(test)]
    pub fn push_test_snapshot(&self, snap: SystemTelemetry) {
        if let Ok(mut guard) = self.latest.lock() {
            *guard = Some(snap);
        }
    }
}

fn command_exists(bin: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(bin).is_file()))
        .unwrap_or(false)
}

pub fn parse_proc_stat_cpu(raw: &str) -> Option<(u64, u64)> {
    let first = raw.lines().next()?;
    if !first.starts_with("cpu ") && !first.starts_with("cpu\t") {
        return None;
    }
    let mut vals = first
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse::<u64>().ok());
    let user = vals.next()?;
    let nice = vals.next().unwrap_or(0);
    let sys = vals.next().unwrap_or(0);
    let idle = vals.next().unwrap_or(0);
    let iowait = vals.next().unwrap_or(0);
    let irq = vals.next().unwrap_or(0);
    let softirq = vals.next().unwrap_or(0);
    let steal = vals.next().unwrap_or(0);
    let total = user + nice + sys + idle + iowait + irq + softirq + steal;
    Some((total, idle + iowait))
}

fn init_cpu_static(cpu: &mut CpuMetrics) {
    if let Ok(raw) = fs::read_to_string("/proc/cpuinfo") {
        let mut phys_ids = HashSet::new();
        let mut core_pairs = HashSet::new();
        let mut logical_cnt = 0u32;
        let mut cur_phys = 0u32;
        let mut cur_core = 0u32;
        let mut mhz_sum = 0.0f32;
        let mut mhz_cnt = 0u32;

        for line in raw.lines() {
            if line.trim().is_empty() {
                core_pairs.insert((cur_phys, cur_core));
                continue;
            }
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "processor" => {
                    logical_cnt += 1;
                }
                "model name" | "Hardware" if cpu.model.as_str() == "CPU" => {
                    cpu.model = InlineStr::from_str_truncate(val);
                    if let Some(ghz) = parse_ghz_from_model(val) {
                        cpu.base_ghz = ghz;
                    }
                }
                "physical id" => {
                    cur_phys = val.parse().unwrap_or(0);
                    phys_ids.insert(cur_phys);
                }
                "core id" => {
                    cur_core = val.parse().unwrap_or(0);
                }
                "cpu MHz" => {
                    if let Ok(mhz) = val.parse::<f32>() {
                        mhz_sum += mhz;
                        mhz_cnt += 1;
                    }
                }
                "flags" if val.split_whitespace().any(|f| f == "vmx" || f == "svm") => {
                    cpu.virtualization = true;
                }
                _ => {}
            }
        }
        if logical_cnt > 0 {
            core_pairs.insert((cur_phys, cur_core));
            cpu.logical = logical_cnt;
            cpu.sockets = (phys_ids.len() as u32).max(1);
            cpu.cores = (core_pairs.len() as u32).max(1);
        }
        if cpu.base_ghz == 0.0 && mhz_cnt > 0 {
            cpu.base_ghz = (mhz_sum / mhz_cnt as f32) / 1000.0;
        }
    }

    if let Ok(raw) = fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/base_frequency") {
        if let Ok(khz) = raw.trim().parse::<f32>() {
            cpu.base_ghz = khz / 1_000_000.0;
        }
    } else if let Ok(raw) =
        fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")
    {
        if cpu.base_ghz == 0.0 {
            if let Ok(khz) = raw.trim().parse::<f32>() {
                cpu.base_ghz = khz / 1_000_000.0;
            }
        }
    }

    read_cpu_caches(cpu);
}

fn parse_ghz_from_model(model: &str) -> Option<f32> {
    for tok in model.split_whitespace() {
        if let Some(num) = tok.strip_suffix("GHz").or_else(|| tok.strip_suffix("ghz")) {
            if let Ok(v) = num.parse::<f32>() {
                return Some(v);
            }
        }
    }
    None
}

fn parse_cache_size_kb(s: &str) -> u64 {
    let t = s.trim();
    if let Some(k) = t.strip_suffix('K') {
        k.parse().unwrap_or(0)
    } else if let Some(m) = t.strip_suffix('M') {
        m.parse::<u64>().unwrap_or(0) * 1024
    } else {
        0
    }
}

fn format_cache_kb(kb: u64) -> InlineStr<16> {
    if kb == 0 {
        InlineStr::from_str_truncate("-")
    } else if kb >= 1024 {
        let mb = kb as f32 / 1024.0;
        InlineStr::from_str_truncate(&format!("{mb:.1} MB"))
    } else {
        InlineStr::from_str_truncate(&format!("{kb} KB"))
    }
}

fn read_cpu_caches(cpu: &mut CpuMetrics) {
    let mut l1_kb = 0u64;
    let mut l2_kb = 0u64;
    let mut l3_kb = 0u64;
    let base = Path::new("/sys/devices/system/cpu/cpu0/cache");
    if let Ok(entries) = fs::read_dir(base) {
        for ent in entries.flatten() {
            let p = ent.path();
            let Ok(lvl_s) = fs::read_to_string(p.join("level")) else {
                continue;
            };
            let Ok(size_s) = fs::read_to_string(p.join("size")) else {
                continue;
            };
            let kb = parse_cache_size_kb(&size_s);
            match lvl_s.trim() {
                "1" => l1_kb += kb * cpu.cores.max(1) as u64,
                "2" => l2_kb += kb * cpu.cores.max(1) as u64,
                "3" => l3_kb = l3_kb.max(kb),
                _ => {}
            }
        }
    }
    cpu.l1_cache = format_cache_kb(l1_kb);
    cpu.l2_cache = format_cache_kb(l2_kb);
    cpu.l3_cache = format_cache_kb(l3_kb);
}

fn sample_cpu(cpu: &mut CpuMetrics) {
    if let Ok(raw) = fs::read_to_string("/proc/stat") {
        if let Some((total, idle)) = parse_proc_stat_cpu(&raw) {
            if cpu.prev_total > 0 {
                let dt = total.saturating_sub(cpu.prev_total);
                let di = idle.saturating_sub(cpu.prev_idle);
                if dt > 0 {
                    cpu.usage_pct =
                        ((dt.saturating_sub(di)) as f32 / dt as f32 * 100.0).clamp(0.0, 100.0);
                }
            }
            cpu.prev_total = total;
            cpu.prev_idle = idle;
            push_history(&mut cpu.history, cpu.usage_pct);
        }
    }

    // Current average frequency across online CPUs
    let mut khz_sum = 0.0f32;
    let mut khz_cnt = 0u32;
    let mut path_buf = String::with_capacity(64);
    for idx in 0..cpu.logical.min(128) {
        path_buf.clear();
        let _ = write!(
            path_buf,
            "/sys/devices/system/cpu/cpu{idx}/cpufreq/scaling_cur_freq"
        );
        if let Ok(s) = fs::read_to_string(&path_buf) {
            if let Ok(v) = s.trim().parse::<f32>() {
                khz_sum += v;
                khz_cnt += 1;
            }
        }
    }
    if khz_cnt > 0 {
        cpu.cur_ghz = (khz_sum / khz_cnt as f32) / 1_000_000.0;
    } else if let Ok(raw) = fs::read_to_string("/proc/cpuinfo") {
        let mut mhz_sum = 0.0f32;
        let mut mhz_cnt = 0u32;
        for line in raw.lines() {
            if let Some(rest) = line.strip_prefix("cpu MHz") {
                if let Some((_, v)) = rest.split_once(':') {
                    if let Ok(m) = v.trim().parse::<f32>() {
                        mhz_sum += m;
                        mhz_cnt += 1;
                    }
                }
            }
        }
        if mhz_cnt > 0 {
            cpu.cur_ghz = (mhz_sum / mhz_cnt as f32) / 1000.0;
        }
    }

    if let Ok(raw) = fs::read_to_string("/proc/uptime") {
        if let Some(first) = raw.split_whitespace().next() {
            if let Ok(secs) = first.parse::<f64>() {
                cpu.uptime_secs = secs as u64;
            }
        }
    }

    if let Ok(raw) = fs::read_to_string("/proc/loadavg") {
        if let Some(tok) = raw.split_whitespace().nth(3) {
            if let Some((_, total_t)) = tok.split_once('/') {
                cpu.threads = total_t.parse().unwrap_or(0);
            }
        }
    }

    if let Ok(entries) = fs::read_dir("/proc") {
        let mut procs = 0u32;
        for ent in entries.flatten() {
            if let Some(name) = ent.file_name().to_str() {
                if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()) {
                    procs += 1;
                }
            }
        }
        cpu.processes = procs;
    }
}

pub fn parse_proc_meminfo(raw: &str, mem: &mut MemMetrics) {
    let mut mem_total = 0u64;
    let mut mem_avail = 0u64;
    let mut buffers = 0u64;
    let mut cached = 0u64;
    let mut sreclaimable = 0u64;
    let mut slab = 0u64;
    let mut active = 0u64;
    let mut committed = 0u64;
    let mut commit_limit = 0u64;
    let mut swap_total = 0u64;
    let mut swap_free = 0u64;

    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let val = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        match key {
            "MemTotal:" => mem_total = val,
            "MemAvailable:" => mem_avail = val,
            "Buffers:" => buffers = val,
            "Cached:" => cached = val,
            "SReclaimable:" => sreclaimable = val,
            "Slab:" => slab = val,
            "Active:" => active = val,
            "Committed_AS:" => committed = val,
            "CommitLimit:" => commit_limit = val,
            "SwapTotal:" => swap_total = val,
            "SwapFree:" => swap_free = val,
            _ => {}
        }
    }

    mem.total_kb = mem_total;
    mem.avail_kb = mem_avail.min(mem_total);
    mem.used_kb = mem_total.saturating_sub(mem.avail_kb);
    mem.buffers_kb = buffers;
    mem.cached_kb = cached + sreclaimable;
    mem.slab_kb = slab;
    mem.active_kb = active;
    mem.committed_kb = committed;
    mem.commit_limit_kb = commit_limit;
    mem.swap_total_kb = swap_total;
    mem.swap_used_kb = swap_total.saturating_sub(swap_free);
    mem.usage_pct = if mem_total > 0 {
        (mem.used_kb as f32 / mem_total as f32 * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
}

fn sample_mem(mem: &mut MemMetrics) {
    if let Ok(raw) = fs::read_to_string("/proc/meminfo") {
        parse_proc_meminfo(&raw, mem);
        push_history(&mut mem.history, mem.usage_pct);
    }
}

fn root_mount_dev() -> Option<String> {
    let raw = fs::read_to_string("/proc/mounts").ok()?;
    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        let Some(dev) = parts.next() else { continue };
        let Some(mp) = parts.next() else { continue };
        if mp == "/" {
            return Some(dev.to_string());
        }
    }
    None
}

fn discover_disks() -> Vec<DiskMetrics> {
    let mut out = Vec::new();
    let root_dev = root_mount_dev().unwrap_or_default();
    let Ok(entries) = fs::read_dir("/sys/block") else {
        return out;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(|s| s.to_string()))
        .filter(|n| {
            !n.starts_with("loop")
                && !n.starts_with("ram")
                && !n.starts_with("zram")
                && !n.starts_with("sr")
                && !n.starts_with("dm-")
        })
        .collect();
    names.sort();

    for name in names.into_iter().take(8) {
        let base = Path::new("/sys/block").join(&name);
        let sectors: u64 = fs::read_to_string(base.join("size"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        if sectors == 0 {
            continue;
        }
        let rotational = fs::read_to_string(base.join("queue/rotational"))
            .ok()
            .map(|s| s.trim() == "1")
            .unwrap_or(false);
        let kind = if name.starts_with("nvme") {
            "NVMe"
        } else if rotational {
            "HDD"
        } else {
            "SSD"
        };
        let model_raw = fs::read_to_string(base.join("device/model"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Disco {name}"));
        let is_system = root_dev.contains(&name);

        out.push(DiskMetrics {
            dev: InlineStr::from_str_truncate(&name),
            model: InlineStr::from_str_truncate(&model_raw),
            kind: InlineStr::from_str_truncate(kind),
            capacity_bytes: sectors.saturating_mul(512),
            is_system,
            active_pct: 0.0,
            avg_resp_ms: 0.0,
            read_bps: 0.0,
            write_bps: 0.0,
            active_history: [0.0; HISTORY_LEN],
            read_history: [0.0; HISTORY_LEN],
            write_history: [0.0; HISTORY_LEN],
            prev_read_sectors: 0,
            prev_write_sectors: 0,
            prev_io_ms: 0,
            prev_ios_completed: 0,
            prev_weighted_ms: 0,
        });
    }
    out
}

pub fn parse_diskstats_line(line: &str) -> Option<(&str, u64, u64, u64, u64, u64)> {
    let mut cols = line.split_whitespace();
    let name = cols.nth(2)?;
    let reads_completed = cols.next()?.parse::<u64>().ok()?;
    let read_sectors = cols.nth(1)?.parse::<u64>().ok()?;
    let writes_completed = cols.nth(1)?.parse::<u64>().ok()?;
    let write_sectors = cols.nth(1)?.parse::<u64>().ok()?;
    let io_ms = cols.nth(2)?.parse::<u64>().ok()?;
    let weighted_ms = cols.next()?.parse::<u64>().ok()?;
    Some((
        name,
        reads_completed + writes_completed,
        read_sectors,
        write_sectors,
        io_ms,
        weighted_ms,
    ))
}

fn sample_disks(disks: &mut [DiskMetrics], dt_secs: f32, dt_ms: f32, first: bool) {
    let Ok(raw) = fs::read_to_string("/proc/diskstats") else {
        return;
    };
    for line in raw.lines() {
        let Some((name, ios, r_sec, w_sec, io_ms, weighted_ms)) = parse_diskstats_line(line) else {
            continue;
        };
        let Some(disk) = disks.iter_mut().find(|d| d.dev.as_str() == name) else {
            continue;
        };
        if !first && dt_secs > 0.0 {
            let dr = r_sec.saturating_sub(disk.prev_read_sectors);
            let dw = w_sec.saturating_sub(disk.prev_write_sectors);
            let dio_ms = io_ms.saturating_sub(disk.prev_io_ms);
            let dios = ios.saturating_sub(disk.prev_ios_completed);
            let dw_ms = weighted_ms.saturating_sub(disk.prev_weighted_ms);

            disk.read_bps = (dr as f32 * 512.0) / dt_secs;
            disk.write_bps = (dw as f32 * 512.0) / dt_secs;
            disk.active_pct = (dio_ms as f32 / dt_ms.max(1.0) * 100.0).clamp(0.0, 100.0);
            disk.avg_resp_ms = if dios > 0 {
                dw_ms as f32 / dios as f32
            } else {
                0.0
            };
        }
        disk.prev_read_sectors = r_sec;
        disk.prev_write_sectors = w_sec;
        disk.prev_io_ms = io_ms;
        disk.prev_ios_completed = ios;
        disk.prev_weighted_ms = weighted_ms;
        push_history(&mut disk.active_history, disk.active_pct);
        push_history(&mut disk.read_history, disk.read_bps);
        push_history(&mut disk.write_history, disk.write_bps);
    }
}

fn discover_nets() -> Vec<NetMetrics> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/net") else {
        return out;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(|s| s.to_string()))
        .filter(|n| n != "lo")
        .collect();
    names.sort();

    for name in names {
        let base = Path::new("/sys/class/net").join(&name);
        let operstate = fs::read_to_string(base.join("operstate"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        let is_wifi = base.join("wireless").exists();
        let conn_type = if is_wifi { "Wi-Fi" } else { "Ethernet" };
        let driver = fs::read_to_string(base.join("device/uevent"))
            .ok()
            .and_then(|u| {
                u.lines()
                    .find_map(|l| l.strip_prefix("DRIVER="))
                    .map(|d| d.to_string())
            })
            .unwrap_or_else(|| name.clone());

        out.push(NetMetrics {
            iface: InlineStr::from_str_truncate(&name),
            conn_type: InlineStr::from_str_truncate(conn_type),
            adapter: InlineStr::from_str_truncate(&driver),
            operstate: InlineStr::from_str_truncate(&operstate),
            ipv4: InlineStr::from_str_truncate("-"),
            ipv6: InlineStr::from_str_truncate("-"),
            rx_bps: 0.0,
            tx_bps: 0.0,
            rx_history: [0.0; HISTORY_LEN],
            tx_history: [0.0; HISTORY_LEN],
            prev_rx_bytes: 0,
            prev_tx_bytes: 0,
        });
    }
    // Sort active ("up") interfaces first, cap at 8
    out.sort_by_key(|n| (n.operstate.as_str() != "up", n.iface.as_str().to_string()));
    out.truncate(8);
    out
}

pub fn parse_proc_net_dev_line(line: &str) -> Option<(&str, u64, u64)> {
    let (iface_raw, rest) = line.split_once(':')?;
    let iface = iface_raw.trim();
    let mut cols = rest.split_whitespace();
    let rx_bytes = cols.next()?.parse::<u64>().ok()?;
    let tx_bytes = cols.nth(7)?.parse::<u64>().ok()?;
    Some((iface, rx_bytes, tx_bytes))
}

fn sample_nets(nets: &mut [NetMetrics], dt_secs: f32, first: bool) {
    let Ok(raw) = fs::read_to_string("/proc/net/dev") else {
        return;
    };
    for line in raw.lines().skip(2) {
        let Some((iface, rx, tx)) = parse_proc_net_dev_line(line) else {
            continue;
        };
        let Some(net) = nets.iter_mut().find(|n| n.iface.as_str() == iface) else {
            continue;
        };
        if !first && dt_secs > 0.0 {
            let drx = rx.saturating_sub(net.prev_rx_bytes);
            let dtx = tx.saturating_sub(net.prev_tx_bytes);
            net.rx_bps = (drx as f32 * 8.0) / dt_secs;
            net.tx_bps = (dtx as f32 * 8.0) / dt_secs;
        }
        net.prev_rx_bytes = rx;
        net.prev_tx_bytes = tx;
        push_history(&mut net.rx_history, net.rx_bps);
        push_history(&mut net.tx_history, net.tx_bps);
    }
}

fn refresh_net_ips(nets: &mut [NetMetrics]) {
    let Ok(out) = Command::new("ip").args(["-o", "addr", "show"]).output() else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for net in nets.iter_mut() {
        net.ipv4 = InlineStr::from_str_truncate("-");
        net.ipv6 = InlineStr::from_str_truncate("-");
    }
    for line in text.lines() {
        let mut cols = line.split_whitespace();
        let Some(_) = cols.next() else { continue };
        let Some(iface) = cols.next() else { continue };
        let Some(family) = cols.next() else { continue };
        let Some(addr_raw) = cols.next() else { continue };
        let addr = addr_raw.split('/').next().unwrap_or(addr_raw);
        if let Some(net) = nets.iter_mut().find(|n| n.iface.as_str() == iface) {
            if family == "inet" && net.ipv4.as_str() == "-" {
                net.ipv4 = InlineStr::from_str_truncate(addr);
            } else if family == "inet6" && net.ipv6.as_str() == "-" {
                net.ipv6 = InlineStr::from_str_truncate(addr);
            }
        }
    }
}

fn discover_gpus() -> Vec<GpuMetrics> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return out;
    };
    let mut cards: Vec<(u32, String)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let rest = name.strip_prefix("card")?;
            if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let idx = rest.parse::<u32>().ok()?;
            Some((idx, name))
        })
        .collect();
    cards.sort_by_key(|(idx, _)| *idx);

    for (idx, card) in cards.into_iter().take(4) {
        let dev_path = Path::new("/sys/class/drm").join(&card).join("device");
        let uevent = fs::read_to_string(dev_path.join("uevent")).unwrap_or_default();
        let mut driver = String::new();
        let mut pci_slot = String::new();
        for line in uevent.lines() {
            if let Some(v) = line.strip_prefix("DRIVER=") {
                driver = v.to_string();
            } else if let Some(v) = line.strip_prefix("PCI_SLOT_NAME=") {
                pci_slot = v.to_string();
            }
        }
        let name = if driver.is_empty() {
            format!("GPU {idx}")
        } else {
            format!("GPU ({driver})")
        };
        out.push(GpuMetrics {
            index: idx,
            name: InlineStr::from_str_truncate(&name),
            driver: InlineStr::from_str_truncate(if driver.is_empty() { "-" } else { &driver }),
            pci_slot: InlineStr::from_str_truncate(if pci_slot.is_empty() {
                "-"
            } else {
                &pci_slot
            }),
            busy_pct: 0.0,
            copy_pct: 0.0,
            encode_pct: 0.0,
            decode_pct: 0.0,
            busy_history: [0.0; HISTORY_LEN],
            copy_history: [0.0; HISTORY_LEN],
            encode_history: [0.0; HISTORY_LEN],
            decode_history: [0.0; HISTORY_LEN],
            vram_used_bytes: 0,
            vram_total_bytes: 0,
            vram_history: [0.0; HISTORY_LEN],
            shared_used_bytes: 0,
            shared_total_bytes: 0,
            shared_history: [0.0; HISTORY_LEN],
            temp_c: None,
        });
    }
    out
}

fn read_hwmon_temp(dev_path: &Path) -> Option<i32> {
    let hwmon = dev_path.join("hwmon");
    let entries = fs::read_dir(hwmon).ok()?;
    for ent in entries.flatten() {
        let temp_p = ent.path().join("temp1_input");
        if let Ok(raw) = fs::read_to_string(temp_p) {
            if let Ok(milli) = raw.trim().parse::<i32>() {
                return Some(milli / 1000);
            }
        }
    }
    None
}

fn sample_gpus(gpus: &mut [GpuMetrics], mem: &MemMetrics, has_nvidia_smi: bool) {
    let shared_total = (mem.total_kb / 2) * 1024;
    let mut path_buf = String::with_capacity(64);
    for gpu in gpus.iter_mut() {
        path_buf.clear();
        let _ = write!(path_buf, "/sys/class/drm/card{}/device", gpu.index);
        let dev_path = Path::new(&path_buf);

        if let Ok(raw) = fs::read_to_string(dev_path.join("gpu_busy_percent")) {
            if let Ok(v) = raw.trim().parse::<f32>() {
                gpu.busy_pct = v.clamp(0.0, 100.0);
            }
        }
        if let Ok(raw) = fs::read_to_string(dev_path.join("mem_info_vram_used")) {
            gpu.vram_used_bytes = raw.trim().parse().unwrap_or(gpu.vram_used_bytes);
        }
        if let Ok(raw) = fs::read_to_string(dev_path.join("mem_info_vram_total")) {
            gpu.vram_total_bytes = raw.trim().parse().unwrap_or(gpu.vram_total_bytes);
        }
        if let Some(t) = read_hwmon_temp(dev_path) {
            gpu.temp_c = Some(t);
        }
        gpu.shared_total_bytes = shared_total;
    }

    if has_nvidia_smi {
        if let Ok(out) = Command::new("nvidia-smi")
            .args([
                "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,driver_version",
                "--format=csv,noheader,nounits",
            ])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                for (i, line) in text.lines().enumerate() {
                    let mut cols = line.split(',').map(str::trim);
                    let (
                        Some(name),
                        Some(busy),
                        Some(vram_used),
                        Some(vram_total),
                        Some(temp),
                        Some(driver),
                    ) = (
                        cols.next(),
                        cols.next(),
                        cols.next(),
                        cols.next(),
                        cols.next(),
                        cols.next(),
                    )
                    else {
                        continue;
                    };
                    if let Some(gpu) = gpus.get_mut(i) {
                        gpu.name = InlineStr::from_str_truncate(name);
                        gpu.busy_pct = busy.parse::<f32>().unwrap_or(0.0).clamp(0.0, 100.0);
                        gpu.vram_used_bytes = vram_used.parse::<u64>().unwrap_or(0) * 1024 * 1024;
                        gpu.vram_total_bytes = vram_total.parse::<u64>().unwrap_or(0) * 1024 * 1024;
                        gpu.temp_c = temp.parse::<i32>().ok();
                        gpu.driver = InlineStr::from_str_truncate(driver);
                    }
                }
            }
        }
    }

    for gpu in gpus.iter_mut() {
        let vram_pct = if gpu.vram_total_bytes > 0 {
            (gpu.vram_used_bytes as f32 / gpu.vram_total_bytes as f32 * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let shared_pct = if gpu.shared_total_bytes > 0 {
            (gpu.shared_used_bytes as f32 / gpu.shared_total_bytes as f32 * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        push_history(&mut gpu.busy_history, gpu.busy_pct);
        push_history(&mut gpu.copy_history, gpu.copy_pct);
        push_history(&mut gpu.encode_history, gpu.encode_pct);
        push_history(&mut gpu.decode_history, gpu.decode_pct);
        push_history(&mut gpu.vram_history, vram_pct);
        push_history(&mut gpu.shared_history, shared_pct);
    }
}
