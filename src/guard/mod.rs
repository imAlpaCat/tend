pub mod cpu_pulse;
pub mod gpu_pulse;

use anyhow::Result;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

static PULSE_STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_pulse_signal(_sig: libc::c_int) {
    PULSE_STOP.store(true, Ordering::SeqCst);
}

/// Entrypoint for the isolated `tend __pulse` worker subprocess.
/// Installs PR_SET_PDEATHSIG(SIGTERM) so an unexpected daemon death never leaves an orphan GPU worker.
pub fn run_pulse_worker(
    kind: &str,
    duration_secs: u64,
    cpu_target_util_pct: f64,
    quota_cores: f64,
    gpu_target_util_pct: u32,
    gpu_index: i32,
) -> Result<()> {
    unsafe {
        // Ensure kernel sends SIGTERM immediately if parent daemon dies.
        let _ = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
        libc::signal(
            libc::SIGTERM,
            handle_pulse_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_pulse_signal as *const () as libc::sighandler_t,
        );
    }

    let stop = Arc::new(AtomicBool::new(false));
    let stop_watcher = Arc::clone(&stop);
    std::thread::spawn(move || {
        while !stop_watcher.load(Ordering::Relaxed) {
            if PULSE_STOP.load(Ordering::Relaxed) {
                stop_watcher.store(true, Ordering::Relaxed);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    });

    match kind {
        "cpu" => cpu_pulse::run_cpu_pulse(duration_secs, cpu_target_util_pct, quota_cores, stop),
        "gpu" => gpu_pulse::run_gpu_pulse(gpu_index, duration_secs, gpu_target_util_pct, stop),
        other => anyhow::bail!("unknown pulse kind '{other}'"),
    }
}
