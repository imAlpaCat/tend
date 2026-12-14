use std::fs;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct CpuReading {
    pub util_pct: f64,
    pub used_cores: f64,
    pub quota_cores: f64,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct MemReading {
    pub util_pct: f64,
    pub used_bytes: u64,
    pub limit_bytes: u64,
    pub source: String,
}

#[derive(Debug, Clone, Copy)]
enum CpuSampleState {
    CgroupV2 { usage_usec: u64, at: Instant },
    CgroupV1 { usage_nsec: u64, at: Instant },
    ProcStat { busy: u64, total: u64 },
}

pub struct LinuxSystemCollector {
    prev_cpu: Option<CpuSampleState>,
}

impl Default for LinuxSystemCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxSystemCollector {
    pub fn new() -> Self {
        Self { prev_cpu: None }
    }

    pub fn sample_cpu(&mut self) -> CpuReading {
        let host_cores = read_host_cpu_count(Path::new("/proc/cpuinfo")).max(1) as f64;
        let cg_root = Path::new("/sys/fs/cgroup");

        // 1. Prefer cgroup v2 container quota & usage.
        if let Some((quota_cores, usage_usec)) = read_cgroup_v2_cpu(cg_root, host_cores) {
            let now = Instant::now();
            let (used_cores, util_pct) = match self.prev_cpu {
                Some(CpuSampleState::CgroupV2 {
                    usage_usec: prev_u,
                    at: prev_at,
                }) => {
                    let dt_usec = now.duration_since(prev_at).as_micros() as f64;
                    let du = usage_usec.saturating_sub(prev_u) as f64;
                    if dt_usec > 0.0 {
                        let cores = (du / dt_usec).clamp(0.0, quota_cores);
                        let pct = (cores / quota_cores * 100.0).clamp(0.0, 100.0);
                        (cores, pct)
                    } else {
                        (0.0, 0.0)
                    }
                }
                _ => (0.0, 0.0),
            };
            self.prev_cpu = Some(CpuSampleState::CgroupV2 {
                usage_usec,
                at: now,
            });
            return CpuReading {
                util_pct,
                used_cores,
                quota_cores,
                source: "cgroup v2".to_string(),
            };
        }

        // 2. Fallback to cgroup v1.
        if let Some((quota_cores, usage_nsec)) = read_cgroup_v1_cpu(cg_root, host_cores) {
            let now = Instant::now();
            let (used_cores, util_pct) = match self.prev_cpu {
                Some(CpuSampleState::CgroupV1 {
                    usage_nsec: prev_u,
                    at: prev_at,
                }) => {
                    let dt_nsec = now.duration_since(prev_at).as_nanos() as f64;
                    let du = usage_nsec.saturating_sub(prev_u) as f64;
                    if dt_nsec > 0.0 {
                        let cores = (du / dt_nsec).clamp(0.0, quota_cores);
                        let pct = (cores / quota_cores * 100.0).clamp(0.0, 100.0);
                        (cores, pct)
                    } else {
                        (0.0, 0.0)
                    }
                }
                _ => (0.0, 0.0),
            };
            self.prev_cpu = Some(CpuSampleState::CgroupV1 {
                usage_nsec,
                at: now,
            });
            return CpuReading {
                util_pct,
                used_cores,
                quota_cores,
                source: "cgroup v1".to_string(),
            };
        }

        // 3. Fallback to /proc/stat.
        if let Some((busy, total)) = read_proc_stat_cpu(Path::new("/proc/stat")) {
            let util_pct = match self.prev_cpu {
                Some(CpuSampleState::ProcStat {
                    busy: prev_b,
                    total: prev_t,
                }) => {
                    let db = busy.saturating_sub(prev_b) as f64;
                    let dt = total.saturating_sub(prev_t) as f64;
                    if dt > 0.0 {
                        (db / dt * 100.0).clamp(0.0, 100.0)
                    } else {
                        0.0
                    }
                }
                _ => 0.0,
            };
            self.prev_cpu = Some(CpuSampleState::ProcStat { busy, total });
            return CpuReading {
                util_pct,
                used_cores: util_pct / 100.0 * host_cores,
                quota_cores: host_cores,
                source: "procfs".to_string(),
            };
        }

        CpuReading {
            util_pct: 0.0,
            used_cores: 0.0,
            quota_cores: host_cores,
            source: "unknown".to_string(),
        }
    }

    pub fn sample_memory(&self) -> MemReading {
        let host_mem = read_proc_meminfo(Path::new("/proc/meminfo"));
        let host_total = host_mem.map(|(t, _)| t).unwrap_or(0);
        let cg_root = Path::new("/sys/fs/cgroup");

        if let Some((used, limit)) = read_cgroup_v2_memory(cg_root, host_total) {
            let pct = if limit > 0 {
                (used as f64 / limit as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            return MemReading {
                util_pct: pct,
                used_bytes: used,
                limit_bytes: limit,
                source: "cgroup v2".to_string(),
            };
        }

        if let Some((used, limit)) = read_cgroup_v1_memory(cg_root, host_total) {
            let pct = if limit > 0 {
                (used as f64 / limit as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            return MemReading {
                util_pct: pct,
                used_bytes: used,
                limit_bytes: limit,
                source: "cgroup v1".to_string(),
            };
        }

        if let Some((total, used)) = host_mem {
            let pct = if total > 0 {
                (used as f64 / total as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            return MemReading {
                util_pct: pct,
                used_bytes: used,
                limit_bytes: total,
                source: "procfs".to_string(),
            };
        }

        MemReading {
            util_pct: 0.0,
            used_bytes: 0,
            limit_bytes: 0,
            source: "unknown".to_string(),
        }
    }
}

/// Pure parsing helpers exposed for deterministic unit testing with real container fixtures.
pub fn parse_cgroup_v2_cpu_max(content: &str, host_cores: f64) -> Option<f64> {
    let mut parts = content.split_whitespace();
    let quota_str = parts.next()?;
    let period_str = parts.next()?;
    if quota_str == "max" {
        return Some(host_cores);
    }
    let quota: f64 = quota_str.parse().ok()?;
    let period: f64 = period_str.parse().ok()?;
    if quota <= 0.0 || period <= 0.0 {
        return Some(host_cores);
    }
    Some((quota / period).min(host_cores).max(0.01))
}

pub fn parse_cgroup_v2_usage_usec(content: &str) -> Option<u64> {
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some("usage_usec") {
            return parts.next()?.parse().ok();
        }
    }
    None
}

pub fn read_cgroup_v2_cpu(cg_root: &Path, host_cores: f64) -> Option<(f64, u64)> {
    let stat_raw = fs::read_to_string(cg_root.join("cpu.stat")).ok()?;
    let usage_usec = parse_cgroup_v2_usage_usec(&stat_raw)?;
    let quota_cores = fs::read_to_string(cg_root.join("cpu.max"))
        .ok()
        .and_then(|s| parse_cgroup_v2_cpu_max(&s, host_cores))
        .unwrap_or(host_cores);
    Some((quota_cores, usage_usec))
}

pub fn read_cgroup_v1_cpu(cg_root: &Path, host_cores: f64) -> Option<(f64, u64)> {
    let usage_raw = fs::read_to_string(cg_root.join("cpuacct/cpuacct.usage")).ok()?;
    let usage_nsec: u64 = usage_raw.trim().parse().ok()?;
    let quota = fs::read_to_string(cg_root.join("cpu/cpu.cfs_quota_us"))
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(-1);
    let period = fs::read_to_string(cg_root.join("cpu/cpu.cfs_period_us"))
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(100_000);
    let quota_cores = if quota > 0 && period > 0 {
        (quota as f64 / period as f64).min(host_cores).max(0.01)
    } else {
        host_cores
    };
    Some((quota_cores, usage_nsec))
}

pub fn read_cgroup_v2_memory(cg_root: &Path, host_total: u64) -> Option<(u64, u64)> {
    let current: u64 = fs::read_to_string(cg_root.join("memory.current"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let max_raw = fs::read_to_string(cg_root.join("memory.max")).ok()?;
    let limit = match max_raw.trim() {
        "max" => {
            if host_total > 0 {
                host_total
            } else {
                return None;
            }
        }
        other => {
            let parsed: u64 = other.parse().ok()?;
            if host_total > 0 && parsed > host_total {
                host_total
            } else {
                parsed
            }
        }
    };

    // Working set matches Kubernetes/cloud container telemetry: current - inactive_file.
    let inactive_file = fs::read_to_string(cg_root.join("memory.stat"))
        .ok()
        .and_then(|raw| parse_key_u64(&raw, "inactive_file"))
        .unwrap_or(0);
    let working_set = current.saturating_sub(inactive_file);
    Some((working_set, limit))
}

pub fn read_cgroup_v1_memory(cg_root: &Path, host_total: u64) -> Option<(u64, u64)> {
    let usage: u64 = fs::read_to_string(cg_root.join("memory/memory.usage_in_bytes"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let raw_limit: u64 = fs::read_to_string(cg_root.join("memory/memory.limit_in_bytes"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let limit = if host_total > 0 && raw_limit > host_total {
        host_total
    } else {
        raw_limit
    };
    let inactive_file = fs::read_to_string(cg_root.join("memory/memory.stat"))
        .ok()
        .and_then(|raw| parse_key_u64(&raw, "total_inactive_file"))
        .unwrap_or(0);
    let working_set = usage.saturating_sub(inactive_file);
    Some((working_set, limit))
}

pub fn read_proc_stat_cpu(path: &Path) -> Option<(u64, u64)> {
    let raw = fs::read_to_string(path).ok()?;
    let first = raw.lines().next()?;
    if !first.starts_with("cpu ") {
        return None;
    }
    let vals: Vec<u64> = first
        .split_whitespace()
        .skip(1)
        .filter_map(|v| v.parse().ok())
        .collect();
    if vals.len() < 4 {
        return None;
    }
    let idle = vals[3] + vals.get(4).copied().unwrap_or(0);
    let total: u64 = vals.iter().sum();
    let busy = total.saturating_sub(idle);
    Some((busy, total))
}

pub fn read_proc_meminfo(path: &Path) -> Option<(u64, u64)> {
    let raw = fs::read_to_string(path).ok()?;
    let mut total_kib = None;
    let mut avail_kib = None;
    let mut free_kib = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kib = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kib = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok());
        } else if let Some(rest) = line.strip_prefix("MemFree:") {
            free_kib = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok());
        }
    }
    let total = total_kib? * 1024;
    let avail = avail_kib.or(free_kib).unwrap_or(0) * 1024;
    Some((total, total.saturating_sub(avail)))
}

pub fn read_host_cpu_count(proc_cpuinfo: &Path) -> usize {
    if let Ok(raw) = fs::read_to_string(proc_cpuinfo) {
        let count = raw.lines().filter(|l| l.starts_with("processor")).count();
        if count > 0 {
            return count;
        }
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

fn parse_key_u64(raw: &str, key: &str) -> Option<u64> {
    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some(key) {
            return parts.next()?.parse().ok();
        }
    }
    None
}
