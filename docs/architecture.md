# tend Architecture

`tend` is designed around one guiding constraint: **minimal footprint and maximum reliability inside containerised remote GPU workstations without `systemd`.**

## Single Binary, Three Roles

| Role | Invocation | Lifecycle |
|---|---|---|
| **CLI / TUI Client** | `tend [subcommand]` | Short-lived or interactive; talks to daemon over Unix domain socket (`0600`). |
| **Detached Daemon** | `tend __daemon` (internal) | Spawned via `setsid()` + ignored `SIGHUP`, guarded by exclusive `flock()`, reaped cleanly by PID 1 (`tini`). |
| **Isolated Pulse Worker** | `tend __pulse` (internal) | Short-lived subprocess (default 20s) with `PR_SET_PDEATHSIG(SIGTERM)`. Runs `minimal_cpu` duty cycle or dynamically loads `libcuda.so.1` with an embedded PTX 7.0 micro-kernel. Process exit guarantees **0 MiB VRAM residue**. |

## Control Loop

```text
Observe (dedicated OS thread: cgroup v2/v1 + /proc + libnvidia-ml.so.1 / nvidia-smi)
   │
   ▼
Evaluate (explicit FSM: ACTIVE / IDLE_WATCH / AT_RISK / KEEPING_WARM / YIELDING / PAUSED)
   │
   ▼
Act (spawn/yield isolated pulse worker · rate-limited async webhook alerts)
   │
   ▼
Broadcast & Persist (multi-res 15m/1h/6h/24h RingBuffer · atomic snapshot.json · UDS push)
```

## Key Engineering Decisions

1. **Container cgroup accuracy**: Reads `/sys/fs/cgroup/cpu.max` + `cpu.stat` and `memory.max` + `memory.current - inactive_file` before falling back to `/proc`, matching cloud platform idle-shutdown accounting.
2. **Dynamic NVML (`libnvidia-ml.so.1` first) + zero build-time CUDA dependency**: Runtime containers often omit unversioned `libnvidia-ml.so`. `tend` probes `libnvidia-ml.so.1` first and degrades gracefully to `nvidia-smi` on incompatible/musl systems.
3. **Single-threaded `tokio` (`current_thread`)**: Eliminates lock contention across the FSM, UDS fan-out, signal handlers, and pulse reaper while keeping daemon memory lean.
4. **Zero database / zero listening TCP ports**: Fixed-capacity in-memory ring buffer (~100 KiB) + atomic JSON snapshots; local `0600` Unix socket eliminates port conflicts and exposure risks in shared environments.
