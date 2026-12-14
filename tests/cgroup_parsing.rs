use std::fs;
use tempfile::tempdir;
use tend::collector::linux::{
    parse_cgroup_v2_cpu_max, parse_cgroup_v2_usage_usec, read_cgroup_v2_cpu, read_cgroup_v2_memory,
    read_proc_meminfo, read_proc_stat_cpu,
};

#[test]
fn parses_pai_dsw_cgroup_v2_cpu_and_memory_working_set() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // 14 cores container quota on a 128-core host
    fs::write(root.join("cpu.max"), "1400000 100000\n").unwrap();
    fs::write(
        root.join("cpu.stat"),
        "usage_usec 987654321\nuser_usec 700000000\nsystem_usec 287654321\n",
    )
    .unwrap();

    // 100 GiB container memory limit, 12 GiB current with 4 GiB reclaimable inactive_file -> 8 GiB working set
    let limit = 100 * 1024 * 1024 * 1024_u64;
    let current = 12 * 1024 * 1024 * 1024_u64;
    let inactive = 4 * 1024 * 1024 * 1024_u64;
    fs::write(root.join("memory.max"), format!("{limit}\n")).unwrap();
    fs::write(root.join("memory.current"), format!("{current}\n")).unwrap();
    fs::write(
        root.join("memory.stat"),
        format!("anon 8589934592\ninactive_file {inactive}\n"),
    )
    .unwrap();

    let (quota, usage) = read_cgroup_v2_cpu(root, 128.0).unwrap();
    assert!((quota - 14.0).abs() < 1e-6);
    assert_eq!(usage, 987_654_321);

    let (used_ws, mem_lim) = read_cgroup_v2_memory(root, 2048 * 1024 * 1024 * 1024).unwrap();
    assert_eq!(mem_lim, limit);
    assert_eq!(used_ws, 8 * 1024 * 1024 * 1024);
}

#[test]
fn handles_unbounded_cgroup_cpu_max_and_proc_fallbacks() {
    assert_eq!(parse_cgroup_v2_cpu_max("max 100000", 16.0), Some(16.0));
    assert_eq!(
        parse_cgroup_v2_usage_usec("foo 1\nusage_usec 42\n"),
        Some(42)
    );

    let dir = tempdir().unwrap();
    let stat = dir.path().join("stat");
    fs::write(
        &stat,
        "cpu  100 20 30 800 50 0 0 0\ncpu0 100 20 30 800 50\n",
    )
    .unwrap();
    let (busy, total) = read_proc_stat_cpu(&stat).unwrap();
    assert_eq!(total, 1000);
    assert_eq!(busy, 150);

    let meminfo = dir.path().join("meminfo");
    fs::write(
        &meminfo,
        "MemTotal:       10485760 kB\nMemFree:         2097152 kB\nMemAvailable:    6291456 kB\n",
    )
    .unwrap();
    let (tot, used) = read_proc_meminfo(&meminfo).unwrap();
    assert_eq!(tot, 10 * 1024 * 1024 * 1024);
    assert_eq!(used, 4 * 1024 * 1024 * 1024);
}
