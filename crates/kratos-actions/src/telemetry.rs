use crate::host::ProcessRow;
use kratos_core::SystemSnapshot;
use std::time::{Duration, Instant};
use sysinfo::{Disks, Networks, ProcessesToUpdate, System};

/// Low-overhead pull telemetry. Call `snapshot()` at the HUD cadence (one to
/// four times per second); no background thread is required. Process and disk
/// tables are refreshed on a slower clock because they are the expensive part.
pub struct Telemetry {
    system: System,
    networks: Networks,
    disks: Disks,
    last_rx: u64,
    last_tx: u64,
    last_at: Instant,
    primed: bool,
    processes_at: Option<Instant>,
    disks_at: Instant,
    process_count: usize,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl Telemetry {
    pub fn new() -> Self {
        let mut system = System::new();
        system.refresh_memory();
        system.refresh_cpu_usage();
        let networks = Networks::new_with_refreshed_list();
        let disks = Disks::new_with_refreshed_list();
        Self {
            system,
            networks,
            disks,
            last_rx: 0,
            last_tx: 0,
            last_at: Instant::now(),
            primed: false,
            processes_at: None,
            disks_at: Instant::now(),
            process_count: 0,
        }
    }

    fn refresh_processes_if_stale(&mut self, max_age: Duration) {
        if self.processes_at.is_none_or(|t| t.elapsed() >= max_age) {
            self.system.refresh_processes(ProcessesToUpdate::All, true);
            self.process_count = self.system.processes().len();
            self.processes_at = Some(Instant::now());
        }
    }

    pub fn snapshot(&mut self) -> SystemSnapshot {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        self.refresh_processes_if_stale(Duration::from_secs(3));
        self.networks.refresh(true);
        if self.disks_at.elapsed() >= Duration::from_secs(15) {
            self.disks.refresh(true);
            self.disks_at = Instant::now();
        }

        let mut rx = 0u64;
        let mut tx = 0u64;
        for data in self.networks.list().values() {
            rx = rx.saturating_add(data.total_received());
            tx = tx.saturating_add(data.total_transmitted());
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last_at).as_secs_f64().max(0.001);
        let (download_kbps, upload_kbps) = if self.primed {
            (((rx.saturating_sub(self.last_rx)) as f64 * 8.0 / 1000.0) / dt, ((tx.saturating_sub(self.last_tx)) as f64 * 8.0 / 1000.0) / dt)
        } else {
            (0.0, 0.0)
        };
        self.last_rx = rx;
        self.last_tx = tx;
        self.last_at = now;
        self.primed = true;

        let (mut used_gb, mut total_gb) = (0.0f64, 0.0f64);
        for d in self.disks.list() {
            if d.is_removable() {
                continue;
            }
            let total = d.total_space() as f64 / 1_073_741_824.0;
            let free = d.available_space() as f64 / 1_073_741_824.0;
            total_gb += total;
            used_gb += (total - free).max(0.0);
        }

        SystemSnapshot {
            cpu_percent: self.system.global_cpu_usage(),
            memory_used_mb: self.system.used_memory() / 1_048_576,
            memory_total_mb: self.system.total_memory() / 1_048_576,
            swap_used_mb: self.system.used_swap() / 1_048_576,
            process_count: self.process_count,
            uptime_secs: System::uptime(),
            download_kbps,
            upload_kbps,
            cpu_cores: self.system.cpus().iter().map(|c| c.cpu_usage()).collect(),
            disk_used_gb: round1(used_gb),
            disk_total_gb: round1(total_gb),
        }
    }

    pub fn processes(&mut self) -> Vec<ProcessRow> {
        self.refresh_processes_if_stale(Duration::from_millis(900));
        let cores = self.system.cpus().len().max(1) as f32;
        let mut rows: Vec<ProcessRow> = self
            .system
            .processes()
            .iter()
            .map(|(pid, p)| ProcessRow {
                pid: pid.as_u32(),
                name: p.name().to_string_lossy().to_string(),
                // sysinfo reports per-core percentages; normalise to the whole machine.
                cpu_percent: p.cpu_usage() / cores,
                memory_mb: p.memory() / 1_048_576,
                exe: p.exe().map(|e| e.to_string_lossy().to_string()),
            })
            .collect();
        rows.sort_by(|a, b| b.cpu_percent.total_cmp(&a.cpu_percent).then_with(|| b.memory_mb.cmp(&a.memory_mb)));
        rows
    }

    pub fn process_name(&mut self, pid: u32) -> Option<String> {
        self.refresh_processes_if_stale(Duration::from_secs(2));
        self.system.process(sysinfo::Pid::from_u32(pid)).map(|p| p.name().to_string_lossy().to_string())
    }

    pub fn kill_process(&mut self, pid: u32) -> bool {
        let target = sysinfo::Pid::from_u32(pid);
        self.system.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
        let killed = self.system.process(target).is_some_and(|p| p.kill());
        if killed {
            // Force the next listing to re-read the table.
            self.processes_at = None;
        }
        killed
    }

    /// Whether `pid` is still alive (refreshes just that process).
    pub fn is_running(&mut self, pid: u32) -> bool {
        let target = sysinfo::Pid::from_u32(pid);
        self.system.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
        self.system.process(target).is_some_and(|p| !matches!(p.status(), sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead))
    }

    /// Process rows read fresh from the OS (no staleness window).
    pub fn processes_now(&mut self) -> Vec<ProcessRow> {
        self.processes_at = None;
        self.processes()
    }

    pub fn disks(&mut self) -> Vec<serde_json::Value> {
        self.disks.refresh(true);
        self.disks_at = Instant::now();
        self.disks
            .list()
            .iter()
            .map(|d| {
                serde_json::json!({
                    "name": d.name().to_string_lossy(),
                    "mount": d.mount_point().to_string_lossy(),
                    "file_system": d.file_system().to_string_lossy(),
                    "removable": d.is_removable(),
                    "total_gb": round1(d.total_space() as f64 / 1_073_741_824.0),
                    "free_gb": round1(d.available_space() as f64 / 1_073_741_824.0),
                })
            })
            .collect()
    }

    pub fn cpu_brand(&self) -> String {
        self.system.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_default()
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_reports_real_counts() {
        let mut t = Telemetry::new();
        let a = t.snapshot();
        assert!(a.memory_total_mb > 0);
        assert!(a.process_count > 0);
        assert!(!a.cpu_cores.is_empty());
        let procs = t.processes();
        assert!(procs.iter().any(|p| p.pid == std::process::id()));
        assert!(t.process_name(std::process::id()).is_some());
    }
}
