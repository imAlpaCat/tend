# tend

[![CI](https://github.com/imAlpaCat/tend/actions/workflows/ci.yml/badge.svg)](https://github.com/imAlpaCat/tend/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)

**Keep your remote GPU workstation warm, visible, and politely alive — without systemd.**

`tend` is a single-binary (~2.2 MiB) Rust daemon and terminal UI built for remote Linux and containerised ML workstations (such as Aliyun PAI DSW, RunPod, AutoDL, or Kubeflow notebooks). It measures real container cgroup & NVIDIA GPU utilization, tracks idle-shutdown risk transparently, and triggers short, yield-first keep-warm pulses only when approaching your idle cutoff.

---

## Why tend?

- **No `systemd` required**: detaches cleanly via `setsid` + `flock` single-instance locking; survives SSH disconnects inside `tini`-based containers and leaves zero zombie processes.
- **Container-accurate telemetry**: reads `cgroup v2`/`v1` CPU quotas and working-set memory instead of misleading host `/proc` totals, paired with dynamic `libnvidia-ml.so.1` (NVML) and automatic `nvidia-smi` fallback.
- **Zero-interference keep-warm**: starts protecting immediately on launch with conservative PAI DSW defaults (`480m` window, `CPU <= 5% AND MEM <= 10% AND GPU <= 10%`, `90s` `minimal_cpu` pulse at `20%` CPU triggered at `312m`, and `120s` sustained-activity reset so brief 5-second spikes never falsely clear the idle timer). On first interactive run, offers an **initial keep-warm pulse** to sync any pre-existing platform idle time. Supports one-command switching to `gpu_pulse` (`30%` target SM via embedded PTX micro-kernel in an isolated subprocess, **0 MiB VRAM residue** on exit) or `notify_only`.
- **Instant yield**: polls external GPU workloads and temperature every 250ms while pulsing and immediately terminates the pulse worker when real training starts.
- **Crafted terminal UI**: borderless *Editorial Calm* default overview (`[1] Overview`), `btop`/`nvtop`-style framed sub-pixel Braille area charts (`[2] Telemetry`), and a scrollable decision audit log (`[3] Events`).

---

## Install

### One-line Linux installer (no `sudo` required)

```sh
curl -fsSL https://raw.githubusercontent.com/imAlpaCat/tend/main/scripts/install.sh | sh
```

If `github.com` is blocked or slow (e.g. China mainland cloud instances such as Aliyun PAI DSW), use a mirror prefix:

```sh
curl -fsSL https://gh-proxy.org/https://raw.githubusercontent.com/imAlpaCat/tend/main/scripts/install.sh | TEND_GITHUB_MIRROR=https://gh-proxy.org/ sh
```

### Build from source

```sh
git clone https://github.com/imAlpaCat/tend.git
cd tend
cargo build --release
cp target/release/tend ~/.local/bin/tend
```

---

## Quick Start

```sh
# Start daemon (if not running) and attach to the live TUI
tend

# Preview / debug the TUI offline with deterministic simulated telemetry
tend --mock

# Start detached without entering the TUI
tend up

# One-screen status card or script-friendly JSON
tend status
tend status --json

# One-command mode switching (minimal_cpu | gpu_pulse | notify_only)
tend mode gpu_pulse
tend mode minimal_cpu

# Pause / resume protection (monitoring always continues)
tend pause 2h
tend resume

# Diagnose cgroup, NVML, libcuda PTX readiness, socket, and webhook
tend doctor

# Self-update, rollback, or cleanly uninstall
tend self update
tend self rollback
tend self uninstall

# Stop the background daemon cleanly
tend stop
```

---

## TUI Shortcuts

| Key | Action |
|---|---|
| `1` / `2` / `3` / `Tab` | Switch between **Overview**, **Telemetry**, and **Events** |
| `h` | Cycle Telemetry window (`15m` / `1h` / `6h` / `24h`) |
| `p` | Toggle pause / resume keep-warm protection |
| `m` | Cycle guard mode (`minimal_cpu` / `gpu_pulse` / `notify_only`) |
| `r` | Trigger a safe manual test pulse (respects yield rules) |
| `j` / `k` / `g` / `G` | Scroll Events audit log |
| `?` | Toggle keyboard shortcut help |
| `q` / `Esc` | Detach TUI (**daemon continues running in background**) |
| `w` / `f` *(in `--mock`)* | Toggle simulated GPU workload / fast-forward idle timer by `+1h` |

---

## Configuration

`tend` works out of the box with zero configuration. To customize thresholds, pulse settings, or webhooks:

```sh
tend config init          # writes ~/.config/tend/config.toml
tend config set guard.mode=gpu_pulse
tend config set idle_policy.window=480m
tend reload               # validates & hot-reloads into running daemon
```

### Webhook Alerts

Prefer injecting secrets via environment variable rather than storing plaintext tokens in `config.toml`:

```sh
export TEND_WEBHOOK_URL="https://open.feishu.cn/open-apis/bot/v2/hook/..."
tend notify test
```

Payload format is automatically adapted for **Feishu / Lark**, **DingTalk**, **Slack / Discord**, and generic JSON webhooks.

---

## Documentation

- [Architecture & Design](docs/architecture.md)
- [Changelog](CHANGELOG.md)
- [Contributing](CONTRIBUTING.md)

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
