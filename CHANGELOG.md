# Changelog

All notable changes to `tend` will be documented in this file.

## [0.1.1] - 2026-12-14

### Changed
- **Conservative asymmetric idle debounce (`active_reset_secs = 120s`)**: short workload spikes (e.g. running a 5-second command) no longer falsely reset `tend`'s accumulated idle timer; sustained activity for at least 120s is required before clearing idle time.
- **Safer, higher-margin PAI DSW defaults**: `pulse_duration_secs` raised from `20s` to `90s` (spanning full 1-minute cloud monitoring buckets), `cpu_target_util_pct` raised from `12%` to `20%`, `gpu_target_util_pct` raised from `25%` to `30%`, `warn_at` moved to `0.60` (`288m`), and `trigger_at` moved to `0.65` (`312m`).
- **Yield reliability**: yielding an interrupted pulse now preserves accumulated idle time instead of blindly resetting it; removed overly sensitive memory-threshold yield on `minimal_cpu` pulses.

### Added
- **First-run initial keep-warm prompt**: on the first interactive `tend` run, prompts to run an initial keep-warm pulse (`[Y/n]`) so any pre-existing platform idle time is immediately reset and synced. Also available non-interactively via `tend up --initial-pulse`.
- **Mirror support (`TEND_GITHUB_MIRROR`)**: `scripts/install.sh` and `tend self update` now support custom GitHub mirror prefixes and mirror-friendly version resolution.

## [0.1.0] - 2026-12-14

### Added
- Single-binary Rust client + detached daemon (`setsid` + `flock` + `0600` Unix domain socket) with zero `systemd` dependency.
- Container-accurate cgroup v2 / v1 + `/proc` CPU and working-set memory collector.
- Portable dynamic `libnvidia-ml.so.1` NVML collector with automatic `nvidia-smi` fallback.
- Explicit idle-risk FSM (`ACTIVE`, `IDLE_WATCH`, `AT_RISK`, `KEEPING_WARM`, `YIELDING`, `PAUSED`) with continuous auto-protection by default and PAI DSW preset (`480m`, `CPU <= 5% AND MEM <= 10% AND GPU <= 10%`, `minimal_cpu`).
- Three pulse modes: `minimal_cpu`, `gpu_pulse` (isolated subprocess with embedded PTX 7.0 micro-kernel via `libcuda.so.1`, 0 MiB VRAM residue on exit), and `notify_only`, with instant external-workload and temperature yield.
- Borderless Editorial Calm Overview TUI (`[1] Overview`), `btop`/`nvtop`-style framed sub-pixel Braille area charts (`[2] Telemetry`), and scrollable audit log (`[3] Events`), plus `--mock` offline mode and `80x24` compact layout.
- Rate-limited async Webhook alerts (auto-formatted for Feishu/Lark, DingTalk, Slack/Discord, and generic JSON) with URL secret redaction and `tend notify test`.
- Self-management commands (`tend self update`, `tend self rollback`, `tend self uninstall`) and POSIX `scripts/install.sh`.
- GitHub Actions CI and multi-target `cargo-zigbuild` Release workflow (`glibc` + `musl` for `x86_64` and `aarch64`).
