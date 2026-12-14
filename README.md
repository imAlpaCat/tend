# tend

**Keep your remote GPU workstation warm, visible, and politely alive — without systemd.**

`tend` is a single-binary Rust daemon and borderless TUI for remote Linux/containerized ML workstations (such as Aliyun PAI DSW). It monitors container-accurate cgroup & NVIDIA GPU telemetry, tracks idle-shutdown risk transparently, and automatically runs short, yield-first keep-warm pulses when idle time approaches your cutoff.

## Highlights

- **Zero systemd required**: detaches via `setsid` + `flock` single-instance protection; survives SSH disconnects cleanly inside `tini`-based containers.
- **Container-accurate telemetry**: reads cgroup v2 / v1 CPU and working-set memory quotas instead of misleading host `/proc` totals, plus dynamic `libnvidia-ml.so.1` (NVML) with `nvidia-smi` fallback.
- **Continuous, yield-first protection**: starts protecting immediately with PAI DSW defaults (`480m` idle, `CPU <= 5% AND MEM <= 10% AND GPU <= 10%`, `minimal_cpu` mode). Supports one-command switch to `gpu_pulse` (an isolated subprocess running an embedded PTX micro-kernel via `libcuda.so.1` with **0 MiB VRAM residue** on exit) or `notify_only`.
- **Instant yield**: detects external GPU workloads or high temperatures every 250ms during pulsing and terminates the pulse worker immediately.
- **Editorial Calm TUI**: borderless default Overview, Braille high-resolution Telemetry (`15m / 1h / 6h / 24h`), and explainable Decision Events log.

## Quick Start

```bash
# Attach to TUI (auto-starts detached daemon if not running)
tend

# Debug / preview the TUI offline with deterministic mock telemetry
tend --mock

# Run detached without entering TUI
tend up

# Inspect status, switch pulse mode, pause/resume, diagnose environment
tend status
tend mode gpu_pulse
tend pause 2h
tend resume
tend doctor
tend stop
```

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
