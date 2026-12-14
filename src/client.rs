use crate::paths::AppPaths;
use crate::protocol::{ClientRequest, ServerMessage};
use anyhow::{Context, Result, bail};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Send a single synchronous RPC request over the local Unix domain socket.
pub fn send_request(paths: &AppPaths, req: &ClientRequest) -> Result<ServerMessage> {
    let mut stream = UnixStream::connect(&paths.socket_path).with_context(|| {
        format!(
            "cannot connect to tend daemon at {}",
            paths.socket_path.display()
        )
    })?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;

    let mut payload = serde_json::to_vec(req)?;
    payload.push(b'\n');
    stream.write_all(&payload)?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        bail!("daemon closed connection unexpectedly");
    }
    let msg: ServerMessage = serde_json::from_str(&line).context("invalid daemon response")?;
    Ok(msg)
}

pub fn is_daemon_running(paths: &AppPaths) -> Option<(String, u32)> {
    match send_request(paths, &ClientRequest::Ping) {
        Ok(ServerMessage::Pong { version, pid }) => Some((version, pid)),
        _ => None,
    }
}

/// Start detached `tend __daemon` in a new session (survives SSH disconnect, no systemd needed).
/// Waits until the Unix socket responds to Ping before returning.
pub fn ensure_daemon_running(paths: &AppPaths) -> Result<(bool, String, u32)> {
    if let Some((ver, pid)) = is_daemon_running(paths) {
        return Ok((false, ver, pid));
    }

    paths.ensure_dirs()?;
    let exe = std::env::current_exe().context("failed to locate current tend executable")?;

    let log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.daemon_log_path)
        .with_context(|| {
            format!(
                "failed to open daemon log {}",
                paths.daemon_log_path.display()
            )
        })?;
    let log_err = log_file.try_clone()?;

    let mut cmd = Command::new(exe);
    cmd.arg("__daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));

    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            Ok(())
        });
    }

    cmd.spawn()
        .context("failed to spawn detached tend daemon process")?;

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut delay = Duration::from_millis(25);
    while Instant::now() < deadline {
        if let Some((ver, pid)) = is_daemon_running(paths) {
            return Ok((true, ver, pid));
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_millis(120));
    }

    bail!(
        "timed out waiting for tend daemon to start; check log at {}",
        paths.daemon_log_path.display()
    );
}
