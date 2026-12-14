# Changelog

All notable changes to `tend` will be documented in this file.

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
