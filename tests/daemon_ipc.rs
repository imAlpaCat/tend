use std::process::Command;
use tempfile::tempdir;

#[test]
fn daemon_lifecycle_status_pause_mode_and_clean_shutdown() {
    let bin = env!("CARGO_BIN_EXE_tend");
    let tmp = tempdir().unwrap();
    let cfg_dir = tmp.path().join("config");
    let state_dir = tmp.path().join("state");
    let rt_dir = tmp.path().join("run");

    let run_cmd = |args: &[&str]| {
        Command::new(bin)
            .args(args)
            .env("TEND_CONFIG_DIR", &cfg_dir)
            .env("TEND_STATE_DIR", &state_dir)
            .env("TEND_RUNTIME_DIR", &rt_dir)
            .output()
            .expect("failed to execute tend binary")
    };

    // 1. Before start, status exits with code 3.
    let out = run_cmd(&["status"]);
    assert_eq!(out.status.code(), Some(3));

    // 2. Start detached daemon.
    let out = run_cmd(&["up"]);
    assert!(
        out.status.success(),
        "tend up failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(rt_dir.join("tend.sock").exists());

    // 3. Query JSON status and verify default PAI DSW continuous minimal_cpu guard.
    let out = run_cmd(&["status", "--json"]);
    assert!(out.status.success());
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["pulse"]["mode"], "minimal_cpu");
    assert_eq!(json["idle"]["window_secs"], 28800);

    // 4. Pause and verify PAUSED state.
    let out = run_cmd(&["pause", "10m"]);
    assert!(out.status.success());
    let out = run_cmd(&["status", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["state"], "PAUSED");

    // 5. Resume and hot-switch mode to gpu_pulse (persisted).
    assert!(run_cmd(&["resume"]).status.success());
    assert!(run_cmd(&["mode", "gpu_pulse"]).status.success());
    let out = run_cmd(&["status", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["pulse"]["mode"], "gpu_pulse");
    assert!(cfg_dir.join("config.toml").exists());

    // 6. Stop cleanly and verify socket is cleaned up and status returns code 3.
    assert!(run_cmd(&["stop"]).status.success());
    assert!(!rt_dir.join("tend.sock").exists());
    assert_eq!(run_cmd(&["status"]).status.code(), Some(3));
}
