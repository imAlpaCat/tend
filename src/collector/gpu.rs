use crate::config::GpuBackend;
use crate::protocol::GpuMetrics;
use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::process::Command;

pub struct GpuCollector {
    backend: GpuBackend,
    nvml: Option<Nvml>,
    nvml_init_attempted: bool,
    last_nvml_error: Option<String>,
}

impl GpuCollector {
    pub fn new(backend: GpuBackend) -> Self {
        Self {
            backend,
            nvml: None,
            nvml_init_attempted: false,
            last_nvml_error: None,
        }
    }

    pub fn set_backend(&mut self, backend: GpuBackend) {
        if self.backend != backend {
            self.backend = backend;
            self.nvml = None;
            self.nvml_init_attempted = false;
            self.last_nvml_error = None;
        }
    }

    /// Returns (gpu_metrics, optional_degraded_reason).
    pub fn sample(&mut self, ignore_pid: Option<u32>) -> (Vec<GpuMetrics>, Option<String>) {
        if self.backend == GpuBackend::Disabled {
            return (Vec::new(), None);
        }

        if matches!(self.backend, GpuBackend::Auto | GpuBackend::Nvml) {
            if !self.nvml_init_attempted {
                self.nvml_init_attempted = true;
                match init_nvml_portable() {
                    Ok(nvml) => {
                        self.nvml = Some(nvml);
                        self.last_nvml_error = None;
                    }
                    Err(e) => {
                        self.last_nvml_error = Some(e);
                    }
                }
            }

            if let Some(nvml) = &self.nvml {
                match sample_via_nvml(nvml, ignore_pid) {
                    Ok(gpus) => return (gpus, None),
                    Err(e) => {
                        self.last_nvml_error = Some(e);
                        // Drop handle so future restarts or fallback handle it cleanly.
                        self.nvml = None;
                    }
                }
            }

            if self.backend == GpuBackend::Nvml {
                let reason = format!(
                    "NVML unavailable: {}",
                    self.last_nvml_error
                        .as_deref()
                        .unwrap_or("initialization failed")
                );
                return (Vec::new(), Some(reason));
            }
        }

        // Fallback to nvidia-smi.
        match sample_via_smi(ignore_pid) {
            Ok(gpus) => {
                let degraded = if self.backend == GpuBackend::Auto {
                    self.last_nvml_error.as_ref().map(|e| {
                        format!("NVML unavailable ({e}); fell back to nvidia-smi")
                    })
                } else {
                    None
                };
                (gpus, degraded)
            }
            Err(smi_err) => {
                let reason = match &self.last_nvml_error {
                    Some(nvml_err) => format!(
                        "No NVIDIA GPU metrics available (NVML: {nvml_err}; nvidia-smi: {smi_err})"
                    ),
                    None => format!("nvidia-smi unavailable: {smi_err}"),
                };
                (Vec::new(), Some(reason))
            }
        }
    }
}

/// Try versioned SONAME `libnvidia-ml.so.1` first (runtime containers often omit unversioned `.so`).
fn init_nvml_portable() -> Result<Nvml, String> {
    let candidates = [
        "libnvidia-ml.so.1",
        "/usr/lib/x86_64-linux-gnu/libnvidia-ml.so.1",
        "/lib/x86_64-linux-gnu/libnvidia-ml.so.1",
        "/usr/lib/aarch64-linux-gnu/libnvidia-ml.so.1",
        "libnvidia-ml.so",
    ];
    let mut last_err = String::new();
    for path in candidates {
        match Nvml::builder().lib_path(OsStr::new(path)).init() {
            Ok(nvml) => return Ok(nvml),
            Err(e) => last_err = e.to_string(),
        }
    }
    Nvml::init().map_err(|e| {
        if last_err.is_empty() {
            e.to_string()
        } else {
            last_err
        }
    })
}

fn sample_via_nvml(nvml: &Nvml, ignore_pid: Option<u32>) -> Result<Vec<GpuMetrics>, String> {
    let count = nvml.device_count().map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(count as usize);

    for idx in 0..count {
        let dev = nvml.device_by_index(idx).map_err(|e| e.to_string())?;
        let name = dev
            .name()
            .unwrap_or_else(|_| format!("NVIDIA GPU {idx}"));
        let util_pct = dev
            .utilization_rates()
            .map(|u| u.gpu as f64)
            .unwrap_or(0.0);
        let (vram_used_mib, vram_total_mib) = dev
            .memory_info()
            .map(|m| (m.used / (1024 * 1024), m.total / (1024 * 1024)))
            .unwrap_or((0, 0));
        let temp_c = dev.temperature(TemperatureSensor::Gpu).unwrap_or(0);
        let power_w = dev.power_usage().ok().map(|mw| mw as f64 / 1000.0);
        let power_limit_w = dev
            .power_management_limit()
            .ok()
            .map(|mw| mw as f64 / 1000.0);

        let mut pids: HashSet<u32> = HashSet::new();
        if let Ok(procs) = dev.running_compute_processes() {
            for p in procs {
                pids.insert(p.pid);
            }
        }
        if let Ok(procs) = dev.running_graphics_processes() {
            for p in procs {
                pids.insert(p.pid);
            }
        }
        if let Some(skip) = ignore_pid {
            pids.remove(&skip);
        }

        out.push(GpuMetrics {
            index: idx,
            name,
            util_pct,
            vram_used_mib,
            vram_total_mib,
            temp_c,
            power_w,
            power_limit_w,
            external_procs: pids.len() as u32,
            backend: "nvml".to_string(),
        });
    }

    Ok(out)
}

fn sample_via_smi(ignore_pid: Option<u32>) -> Result<Vec<GpuMetrics>, String> {
    let output = Command::new("nvidia-smi")
        .args([
            "--query-gpu=index,uuid,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .map_err(|e| e.to_string())?;

    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }

    // Collect external compute apps per GPU UUID.
    let mut uuid_procs: HashMap<String, HashSet<u32>> = HashMap::new();
    if let Ok(app_out) = Command::new("nvidia-smi")
        .args([
            "--query-compute-apps=gpu_uuid,pid",
            "--format=csv,noheader,nounits",
        ])
        .output()
        && app_out.status.success()
    {
        for line in String::from_utf8_lossy(&app_out.stdout).lines() {
            let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
            if parts.len() >= 2
                && let Ok(pid) = parts[1].parse::<u32>()
                && Some(pid) != ignore_pid
            {
                uuid_procs
                    .entry(parts[0].to_string())
                    .or_default()
                    .insert(pid);
            }
        }
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols: Vec<&str> = trimmed.split(',').map(|s| s.trim()).collect();
        if cols.len() < 9 {
            continue;
        }
        let index: u32 = cols[0].parse().unwrap_or(out.len() as u32);
        let uuid = cols[1];
        let name = cols[2].to_string();
        let util_pct: f64 = cols[3].parse().unwrap_or(0.0);
        let vram_used_mib: u64 = cols[4].parse().unwrap_or(0);
        let vram_total_mib: u64 = cols[5].parse().unwrap_or(0);
        let temp_c: u32 = cols[6].parse().unwrap_or(0);
        let power_w: Option<f64> = cols[7].parse().ok();
        let power_limit_w: Option<f64> = cols[8].parse().ok();
        let external_procs = uuid_procs.get(uuid).map(|s| s.len() as u32).unwrap_or(0);

        out.push(GpuMetrics {
            index,
            name,
            util_pct,
            vram_used_mib,
            vram_total_mib,
            temp_c,
            power_w,
            power_limit_w,
            external_procs,
            backend: "nvidia-smi".to_string(),
        });
    }

    Ok(out)
}
