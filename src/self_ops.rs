use crate::client;
use crate::paths::AppPaths;
use crate::protocol::ClientRequest;
use anyhow::{Context, Result, bail};
use std::env;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const REPO_SLUG: &str = "imAlpaCat/tend";

/// Detect the best Linux release target triple for the current machine.
/// Prefers glibc builds on glibc hosts so dynamic NVML/CUDA loading works seamlessly.
pub fn detect_release_target() -> Result<&'static str> {
    let arch = env::consts::ARCH;
    let is_musl = is_musl_host();
    match (arch, is_musl) {
        ("x86_64", false) => Ok("x86_64-unknown-linux-gnu"),
        ("x86_64", true) => Ok("x86_64-unknown-linux-musl"),
        ("aarch64", false) => Ok("aarch64-unknown-linux-gnu"),
        ("aarch64", true) => Ok("aarch64-unknown-linux-musl"),
        _ => bail!("unsupported architecture '{arch}' for prebuilt Linux releases"),
    }
}

fn is_musl_host() -> bool {
    if Path::new("/etc/alpine-release").exists() {
        return true;
    }
    if let Ok(out) = Command::new("ldd").arg("--version").output() {
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .to_ascii_lowercase();
        if combined.contains("musl") {
            return true;
        }
    }
    false
}

/// Download, verify SHA-256, backup current binary, and atomically swap in the requested release.
pub fn self_update(paths: &AppPaths, target_version: Option<&str>) -> Result<()> {
    let target = detect_release_target()?;
    let current_exe = env::current_exe().context("cannot determine current tend binary path")?;
    let exe_dir = current_exe
        .parent()
        .context("cannot determine parent directory of tend binary")?;

    let tag = match target_version {
        Some(v) => {
            if v.starts_with('v') {
                v.to_string()
            } else {
                format!("v{v}")
            }
        }
        None => fetch_latest_tag()?,
    };

    let current_tag = format!("v{}", env!("CARGO_PKG_VERSION"));
    if tag == current_tag {
        println!("tend {current_tag} is already up to date.");
        return Ok(());
    }

    let archive_name = format!("tend-{tag}-{target}.tar.gz");
    let base_url = format!("https://github.com/{REPO_SLUG}/releases/download/{tag}");
    let archive_url = wrap_mirror_url(&format!("{base_url}/{archive_name}"));
    let sums_url = wrap_mirror_url(&format!("{base_url}/SHA256SUMS.txt"));

    let staging = exe_dir.join(format!(".tend-update-{}", std::process::id()));
    fs::create_dir_all(&staging)
        .with_context(|| format!("cannot create staging directory in {}", exe_dir.display()))?;

    let update_res = (|| -> Result<()> {
        let archive_path = staging.join(&archive_name);
        let sums_path = staging.join("SHA256SUMS.txt");

        println!("Downloading {archive_name}...");
        curl_download(&archive_url, &archive_path)?;
        curl_download(&sums_url, &sums_path)?;

        verify_sha256(&archive_path, &sums_path, &archive_name)?;

        let unpack_dir = staging.join("unpack");
        fs::create_dir_all(&unpack_dir)?;
        let tar_status = Command::new("tar")
            .args([
                "-xzf",
                archive_path.to_str().context("non-UTF8 archive path")?,
                "-C",
                unpack_dir.to_str().context("non-UTF8 unpack path")?,
            ])
            .status()
            .context("failed to run tar")?;
        if !tar_status.success() {
            bail!("tar extraction failed for {archive_name}");
        }

        let new_bin = find_binary_in_dir(&unpack_dir)
            .context("extracted release archive does not contain a 'tend' binary")?;
        fs::set_permissions(&new_bin, fs::Permissions::from_mode(0o755))?;

        // Backup previous version and perform atomic swap.
        let prev_path = backup_path_for(&current_exe);
        fs::copy(&current_exe, &prev_path).with_context(|| {
            format!(
                "failed to create rollback backup at {}",
                prev_path.display()
            )
        })?;

        let tmp_target = exe_dir.join(format!(".tend-new-{}", std::process::id()));
        fs::copy(&new_bin, &tmp_target)?;
        fs::set_permissions(&tmp_target, fs::Permissions::from_mode(0o755))?;
        fs::rename(&tmp_target, &current_exe).with_context(|| {
            format!(
                "failed to replace binary at {} (check write permissions)",
                current_exe.display()
            )
        })?;

        println!("Updated tend: {current_tag} -> {tag}");
        println!(
            "Backup saved to {} (use 'tend self rollback' to revert).",
            prev_path.display()
        );

        if let Some((daemon_ver, _pid)) = client::is_daemon_running(paths)
            && format!("v{daemon_ver}") != tag
        {
            println!(
                "Note: running daemon is still v{daemon_ver}. Run 'tend restart' to switch to {tag}."
            );
        }
        Ok(())
    })();

    let _ = fs::remove_dir_all(&staging);
    update_res
}

/// Atomically restore the previous version created during `tend self update`.
pub fn self_rollback(paths: &AppPaths) -> Result<()> {
    let current_exe = env::current_exe().context("cannot determine current tend binary path")?;
    let prev_path = backup_path_for(&current_exe);
    if !prev_path.exists() {
        bail!(
            "no rollback backup found at {} (backups are created by 'tend self update')",
            prev_path.display()
        );
    }

    fs::rename(&prev_path, &current_exe).with_context(|| {
        format!(
            "failed to restore {} -> {}",
            prev_path.display(),
            current_exe.display()
        )
    })?;
    println!("Rolled back tend binary from backup.");
    if client::is_daemon_running(paths).is_some() {
        println!("Run 'tend restart' to restart the daemon with the restored binary.");
    }
    Ok(())
}

/// Gracefully stop daemon, clean runtime/state/config files, and remove tend binary.
pub fn self_uninstall(paths: &AppPaths, purge_config: bool, assume_yes: bool) -> Result<()> {
    let current_exe = env::current_exe().context("cannot determine current tend binary path")?;
    let prev_path = backup_path_for(&current_exe);

    println!("The following tend artifacts will be removed:");
    println!("  - binary:  {}", current_exe.display());
    if prev_path.exists() {
        println!("  - backup:  {}", prev_path.display());
    }
    println!("  - runtime: {}", paths.runtime_dir.display());
    println!("  - state:   {}", paths.state_dir.display());
    if purge_config {
        println!("  - config:  {} (--purge)", paths.config_dir.display());
    } else {
        println!(
            "  - config:  {} (kept; pass --purge to remove)",
            paths.config_dir.display()
        );
    }

    if !assume_yes {
        if !io::stdin().is_terminal() {
            bail!("non-interactive terminal; pass --yes to confirm uninstall");
        }
        print!("\nProceed with uninstall? [y/N] ");
        io::stdout().flush()?;
        let mut ans = String::new();
        io::stdin().read_line(&mut ans)?;
        let ok = matches!(ans.trim().to_ascii_lowercase().as_str(), "y" | "yes");
        if !ok {
            println!("Uninstall cancelled.");
            return Ok(());
        }
    }

    if client::is_daemon_running(paths).is_some() {
        let _ = client::send_request(paths, &ClientRequest::Shutdown);
        for _ in 0..40 {
            if client::is_daemon_running(paths).is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    if paths.runtime_dir.exists() && paths.runtime_dir != paths.state_dir {
        let _ = fs::remove_dir_all(&paths.runtime_dir);
    }
    if paths.state_dir.exists() {
        let _ = fs::remove_dir_all(&paths.state_dir);
    }
    if purge_config && paths.config_dir.exists() {
        let _ = fs::remove_dir_all(&paths.config_dir);
    }
    if prev_path.exists() {
        let _ = fs::remove_file(&prev_path);
    }
    fs::remove_file(&current_exe).with_context(|| {
        format!(
            "failed to remove binary at {} (check permissions)",
            current_exe.display()
        )
    })?;

    println!("tend has been completely uninstalled.");
    Ok(())
}

pub fn parse_sha256_for_asset(sums_content: &str, filename: &str) -> Option<String> {
    for line in sums_content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == filename || name.ends_with(&format!("/{filename}")) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn wrap_mirror_url(url: &str) -> String {
    if let Ok(mirror) = env::var("TEND_GITHUB_MIRROR") {
        let trimmed = mirror.trim();
        if !trimmed.is_empty() {
            return if trimmed.ends_with('/') {
                format!("{trimmed}{url}")
            } else {
                format!("{trimmed}/{url}")
            };
        }
    }
    url.to_string()
}

fn fetch_latest_tag() -> Result<String> {
    let has_mirror = env::var("TEND_GITHUB_MIRROR")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);

    if !has_mirror {
        let api_url = format!("https://api.github.com/repos/{REPO_SLUG}/releases/latest");
        if let Ok(output) = Command::new("curl")
            .args([
                "-fsSL",
                "--connect-timeout",
                "10",
                "--max-time",
                "15",
                "-H",
                "Accept: application/vnd.github+json",
                &api_url,
            ])
            .output()
            && output.status.success()
            && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&output.stdout)
            && let Some(tag) = val["tag_name"].as_str()
        {
            return Ok(tag.to_string());
        }
    }

    // Mirror-friendly fallback: parse latest version from Cargo.toml on main.
    let cargo_url = wrap_mirror_url(&format!(
        "https://raw.githubusercontent.com/{REPO_SLUG}/main/Cargo.toml"
    ));
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--retry",
            "2",
            "--connect-timeout",
            "15",
            "--max-time",
            "30",
            &cargo_url,
        ])
        .output()
        .context("failed to query latest version via curl")?;
    if !output.status.success() {
        bail!(
            "failed to resolve latest release (set TEND_GITHUB_MIRROR=https://gh-proxy.org/ if github.com is blocked): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let body = String::from_utf8_lossy(&output.stdout);
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("version")
            && let Some((_, rhs)) = rest.split_once('=')
        {
            let ver = rhs.trim().trim_matches('"');
            if !ver.is_empty() {
                return Ok(format!("v{ver}"));
            }
        }
    }
    bail!("could not parse package version from {cargo_url}")
}

fn curl_download(url: &str, dest: &Path) -> Result<()> {
    let status = Command::new("curl")
        .args([
            "-fsSL",
            "--retry",
            "3",
            "--retry-delay",
            "2",
            "--connect-timeout",
            "15",
            "--max-time",
            "60",
            "-o",
            dest.to_str().context("non-UTF8 destination path")?,
            url,
        ])
        .status()
        .context("failed to execute curl")?;
    if !status.success() {
        bail!("download failed: {url}");
    }
    Ok(())
}

fn verify_sha256(archive: &Path, sums_file: &Path, asset_name: &str) -> Result<()> {
    let sums_raw = fs::read_to_string(sums_file)?;
    let expected = parse_sha256_for_asset(&sums_raw, asset_name)
        .with_context(|| format!("SHA256SUMS.txt does not list {asset_name}"))?;

    let out = Command::new("sha256sum")
        .arg(archive)
        .output()
        .context("sha256sum is required to verify release integrity")?;
    if !out.status.success() {
        bail!("sha256sum execution failed");
    }
    let actual = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if actual != expected {
        bail!("SHA-256 mismatch for {asset_name}: expected {expected}, got {actual}");
    }
    Ok(())
}

fn find_binary_in_dir(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("tend");
    if direct.is_file() {
        return Some(direct);
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let candidate = p.join("tend");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn backup_path_for(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".prev");
    exe.with_file_name(name)
}
