use anyhow::Result;
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Gentle duty-cycled CPU pulse targeting a modest fraction of the container CPU quota.
/// Touches zero GPU resources and exits immediately on SIGTERM/SIGINT.
pub fn run_cpu_pulse(
    duration_secs: u64,
    target_util_pct: f64,
    quota_cores: f64,
    stop_flag: Arc<AtomicBool>,
) -> Result<()> {
    let clamped_pct = target_util_pct.clamp(5.0, 80.0);
    let cores = quota_cores.max(1.0);
    let desired_cores = (cores * (clamped_pct / 100.0)).max(0.15);
    let max_threads = ((cores / 2.0).ceil() as usize).clamp(1, 8);
    let worker_count = (desired_cores.ceil() as usize).clamp(1, max_threads);
    let per_thread_duty = (desired_cores / worker_count as f64).clamp(0.10, 0.85);

    let deadline = Instant::now() + Duration::from_secs(duration_secs.max(1));
    let cycle = Duration::from_millis(50);
    let busy_dur = Duration::from_secs_f64(cycle.as_secs_f64() * per_thread_duty);
    let sleep_dur = cycle.saturating_sub(busy_dur);

    let mut handles = Vec::with_capacity(worker_count);
    for tid in 0..worker_count {
        let stop = Arc::clone(&stop_flag);
        handles.push(thread::spawn(move || {
            let mut acc: f64 = 1.0 + tid as f64 * 0.13;
            while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
                let busy_until = Instant::now() + busy_dur;
                while Instant::now() < busy_until && !stop.load(Ordering::Relaxed) {
                    for _ in 0..2048 {
                        acc = black_box(acc.mul_add(0.999_999_1, 0.000_001_3));
                    }
                }
                if !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                    thread::sleep(sleep_dur);
                }
            }
            black_box(acc);
        }));
    }

    for h in handles {
        let _ = h.join();
    }
    Ok(())
}
