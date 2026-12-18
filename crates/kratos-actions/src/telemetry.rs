use crate::host::ProcessRow;
use kratos_core::SystemSnapshot;
use std::time::Instant;
use sysinfo::{Disks, Networks, ProcessesToUpdate, System};

/// Low-overhead event-driven telemetry. Call `snapshot()` at the HUD cadence
/// (one to four times per second); no background thread is required.
pub struct Telemetry {
    system: System,
    networks: Networks,
    disks: Disks,
    last_rx: u64,
    last_tx: u64,
    last_at: Instant,
    primed: bool,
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
        Self { system, networks, disks, last_rx: 0, last_tx: 0, last_at: Instant::now(), primed: false }
    }

    pub fn snapshot(&mut self) -> SystemSnapshot {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        self.system.refresh_processes(ProcessesToUpdate::All, true);
        self.networks.refresh(true);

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

        SystemSnapshot {
            cpu_percent: self.system.global_cpu_usage(),
            memory_used_mb: self.system.used_memory() / 1_048_576,
            memory_total_mb: self.system.total_memory() / 1_048_576,
            swap_used_mb: self.system.used_swap() / 1_048_576,
            process_count: self.system.processes().len(),
            uptime_secs: System::uptime(),
            download_kbps,
            upload_kbps,
        }
    }

    pub fn processes(&mut self) -> Vec<ProcessRow> {
        self.system.refresh_processes(ProcessesToUpdate::All, true);
        let mut rows: Vec<ProcessRow> = self
            .system
            .processes()
            .iter()
            .map(|(pid, p)| ProcessRow {
                pid: pid.as_u32(),
                name: p.name().to_string_lossy().to_string(),
                cpu_percent: p.cpu_usage(),
                memory_mb: p.memory() / 1_048_576,
                exe: p.exe().map(|e| e.to_string_lossy().to_string()),
            })
            .collect();
        rows.sort_by(|a, b| b.cpu_percent.total_cmp(&a.cpu_percent).then_with(|| b.memory_mb.cmp(&a.memory_mb)));
        rows
    }

    pub fn kill_process(&mut self, pid: u32) -> bool {
        self.system.refresh_processes(ProcessesToUpdate::All, true);
        let target = sysinfo::Pid::from_u32(pid);
        self.system.process(target).is_some_and(|p| p.kill())
    }

    pub fn disks(&self) -> Vec<serde_json::Value> {
        self.disks
            .list()
            .iter()
            .map(|d| {
                serde_json::json!({
                    "name": d.name().to_string_lossy(),
                    "mount": d.mount_point().to_string_lossy(),
                    "file_system": d.file_system().to_string_lossy(),
                    "total_gb": round1(d.total_space() as f64 / 1_073_741_824.0),
                    "free_gb": round1(d.available_space() as f64 / 1_073_741_824.0),
                })
            })
            .collect()
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
