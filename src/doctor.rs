use crate::collector::gpu::GpuCollector;
use crate::collector::linux::LinuxSystemCollector;
use crate::config::{Config, GpuBackend};
use crate::guard::gpu_pulse::probe_libcuda;
use crate::notify::{redact_url, resolve_webhook_url};
use crate::paths::AppPaths;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Ok,
    Notice,
    Error,
}

#[derive(Debug, Clone)]
pub struct CheckItem {
    pub label: &'static str,
    pub status: CheckStatus,
    pub detail: String,
    pub hint: Option<String>,
}

pub fn run_doctor(paths: &AppPaths) -> Vec<CheckItem> {
    let mut items = Vec::new();

    // 1. Runtime & PID 1
    let pid1 = fs::read_to_string("/proc/1/comm")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let container_hint = if Path::new("/.dockerenv").exists() || pid1 != "systemd" {
        format!("Linux {kernel} (PID 1: {pid1}) · no systemd required")
    } else {
        format!("Linux {kernel} (PID 1: systemd)")
    };
    items.push(CheckItem {
        label: "Runtime",
        status: CheckStatus::Ok,
        detail: container_hint,
        hint: None,
    });

    // 2. Cgroup CPU & Memory
    let mut sys = LinuxSystemCollector::new();
    let cpu = sys.sample_cpu();
    let mem = sys.sample_memory();
    let mem_gib = mem.limit_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    items.push(CheckItem {
        label: "Cgroup",
        status: CheckStatus::Ok,
        detail: format!(
            "{} detected ({:.1} CPU cores · {:.1} GiB RAM quota)",
            cpu.source, cpu.quota_cores, mem_gib
        ),
        hint: None,
    });

    // 3. GPU Monitoring (NVML -> nvidia-smi)
    let mut gpu_col = GpuCollector::new(GpuBackend::Auto);
    let (gpus, gpu_degraded) = gpu_col.sample(None);
    if !gpus.is_empty() && gpu_degraded.is_none() {
        items.push(CheckItem {
            label: "GPU Driver",
            status: CheckStatus::Ok,
            detail: format!(
                "{} loaded dynamically ({}x {})",
                gpus[0].backend,
                gpus.len(),
                gpus[0].name
            ),
            hint: None,
        });
    } else if !gpus.is_empty() {
        items.push(CheckItem {
            label: "GPU Driver",
            status: CheckStatus::Notice,
            detail: format!(
                "{}x {} via fallback ({})",
                gpus.len(),
                gpus[0].name,
                gpu_degraded.unwrap_or_default()
            ),
            hint: Some("NVML dynamic load failed; nvidia-smi fallback is active".to_string()),
        });
    } else {
        items.push(CheckItem {
            label: "GPU Driver",
            status: CheckStatus::Notice,
            detail: gpu_degraded.unwrap_or_else(|| "No NVIDIA GPU detected".to_string()),
            hint: Some(
                "CPU/Memory monitoring and minimal_cpu guard still work normally".to_string(),
            ),
        });
    }

    // 4. CUDA Driver API for gpu_pulse
    match probe_libcuda() {
        Ok(msg) => items.push(CheckItem {
            label: "Pulse Engine",
            status: CheckStatus::Ok,
            detail: format!("PTX JIT ready ({msg} · 0 MiB idle footprint)"),
            hint: None,
        }),
        Err(e) => items.push(CheckItem {
            label: "Pulse Engine",
            status: CheckStatus::Notice,
            detail: format!("libcuda.so.1 unavailable ({e})"),
            hint: Some(
                "minimal_cpu mode works without CUDA; gpu_pulse requires NVIDIA driver".to_string(),
            ),
        }),
    }

    // 5. IPC runtime directory writability
    match paths.ensure_dirs() {
        Ok(()) => items.push(CheckItem {
            label: "IPC Socket",
            status: CheckStatus::Ok,
            detail: format!("{} (mode 0700 dir · writable)", paths.socket_path.display()),
            hint: None,
        }),
        Err(e) => items.push(CheckItem {
            label: "IPC Socket",
            status: CheckStatus::Error,
            detail: format!("runtime directory not writable: {e}"),
            hint: Some("set TEND_RUNTIME_DIR to a writable local path".to_string()),
        }),
    }

    // 6. Configuration validity
    if paths.config_file.exists() {
        match Config::load_or_default(&paths.config_file) {
            Ok(cfg) => items.push(CheckItem {
                label: "Config",
                status: CheckStatus::Ok,
                detail: format!(
                    "{} (valid · mode: {}, window: {}m)",
                    paths.config_file.display(),
                    cfg.guard.mode,
                    cfg.idle_policy.window_secs / 60
                ),
                hint: None,
            }),
            Err(e) => items.push(CheckItem {
                label: "Config",
                status: CheckStatus::Error,
                detail: format!("invalid config at {}: {e}", paths.config_file.display()),
                hint: Some("fix TOML syntax or run: tend config init --force".to_string()),
            }),
        }
    } else {
        items.push(CheckItem {
            label: "Config",
            status: CheckStatus::Ok,
            detail: "using built-in PAI DSW defaults (480m idle · mode: minimal_cpu)".to_string(),
            hint: Some("persist customizable file with: tend config init".to_string()),
        });
    }

    // 7. Webhook Notification channel (optional)
    let eff_cfg = Config::load_or_default(&paths.config_file).unwrap_or_default();
    if let Some(url) = resolve_webhook_url(&eff_cfg.notifications) {
        let has_curl = std::process::Command::new("curl")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if has_curl {
            items.push(CheckItem {
                label: "Webhook",
                status: CheckStatus::Ok,
                detail: format!("configured ({})", redact_url(&url)),
                hint: Some("verify delivery with: tend notify test".to_string()),
            });
        } else {
            items.push(CheckItem {
                label: "Webhook",
                status: CheckStatus::Notice,
                detail: format!(
                    "configured ({}) but 'curl' not found in PATH",
                    redact_url(&url)
                ),
                hint: Some("install curl to enable webhook alerts".to_string()),
            });
        }
    }

    items
}
