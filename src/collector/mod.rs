pub mod gpu;
pub mod linux;
pub mod mock;

use crate::collector::gpu::GpuCollector;
use crate::collector::linux::LinuxSystemCollector;
use crate::config::GpuBackend;
use crate::protocol::SystemMetrics;
use chrono::Utc;

pub struct HostCollector {
    sys: LinuxSystemCollector,
    gpu: GpuCollector,
}

impl HostCollector {
    pub fn new(gpu_backend: GpuBackend) -> Self {
        Self {
            sys: LinuxSystemCollector::new(),
            gpu: GpuCollector::new(gpu_backend),
        }
    }

    pub fn set_gpu_backend(&mut self, gpu_backend: GpuBackend) {
        self.gpu.set_backend(gpu_backend);
    }

    pub fn sample(&mut self, ignore_gpu_pid: Option<u32>) -> (SystemMetrics, Vec<String>) {
        let cpu = self.sys.sample_cpu();
        let mem = self.sys.sample_memory();
        let (gpus, gpu_degraded) = self.gpu.sample(ignore_gpu_pid);

        let mut degraded = Vec::new();
        if let Some(reason) = gpu_degraded {
            degraded.push(reason);
        }

        let metrics = SystemMetrics {
            timestamp_unix: Utc::now().timestamp(),
            cpu_pct: cpu.util_pct,
            cpu_used_cores: cpu.used_cores,
            cpu_quota_cores: cpu.quota_cores,
            cpu_source: cpu.source,
            mem_pct: mem.util_pct,
            mem_used_bytes: mem.used_bytes,
            mem_limit_bytes: mem.limit_bytes,
            mem_source: mem.source,
            gpus,
        };
        (metrics, degraded)
    }
}
