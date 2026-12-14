use crate::config::NotificationConfig;
use anyhow::{Context, Result, bail};
use chrono::Utc;
use std::collections::HashMap;
use std::env;
use std::process::Stdio;
use std::time::{Duration, Instant};

const WEBHOOK_COOLDOWN: Duration = Duration::from_secs(15 * 60);

/// Resolve effective webhook URL: TEND_WEBHOOK_URL env var takes precedence over config.toml.
pub fn resolve_webhook_url(cfg: &NotificationConfig) -> Option<String> {
    if let Ok(val) = env::var("TEND_WEBHOOK_URL") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    cfg.webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Redact tokens, query strings, and webhook secrets before printing in logs or `tend doctor`.
pub fn redact_url(url: &str) -> String {
    let base = url.split('?').next().unwrap_or(url);
    let has_query = url.contains('?');
    let mut parts: Vec<&str> = base.split('/').collect();
    if parts.len() >= 4
        && let Some(last) = parts.last_mut()
        && last.len() >= 6
    {
        *last = "***";
    }
    let joined = parts.join("/");
    if has_query {
        format!("{joined}?***")
    } else {
        joined
    }
}

/// Build provider-aware JSON payload (Feishu/Lark, DingTalk, Slack/Discord, or generic JSON).
pub fn build_payload(url: &str, event: &str, hostname: &str, message: &str) -> String {
    let lower = url.to_ascii_lowercase();
    let line = format!("[tend · {hostname}] ({event}) {message}");

    let val = if lower.contains("feishu.cn") || lower.contains("larksuite.com") {
        serde_json::json!({
            "msg_type": "text",
            "content": { "text": line }
        })
    } else if lower.contains("dingtalk.com") {
        serde_json::json!({
            "msgtype": "text",
            "text": { "content": line }
        })
    } else if lower.contains("hooks.slack.com") || lower.contains("discord.com") {
        serde_json::json!({
            "text": line,
            "content": line
        })
    } else {
        serde_json::json!({
            "source": "tend",
            "event": event,
            "hostname": hostname,
            "message": message,
            "timestamp": Utc::now().to_rfc3339()
        })
    };

    val.to_string()
}

/// Synchronous webhook send for `tend notify test`.
pub fn send_webhook_sync(url: &str, event: &str, hostname: &str, message: &str) -> Result<()> {
    let payload = build_payload(url, event, hostname, message);
    let output = std::process::Command::new("curl")
        .args([
            "-fsS",
            "--max-time",
            "8",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-d",
            &payload,
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .context("failed to execute curl for webhook notification")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("webhook POST failed: {}", stderr.trim());
    }
    Ok(())
}

/// Non-blocking rate-limited notifier used inside the daemon control loop.
#[derive(Default)]
pub struct WebhookDispatcher {
    last_sent: HashMap<String, Instant>,
}

impl WebhookDispatcher {
    pub fn maybe_notify(
        &mut self,
        cfg: &NotificationConfig,
        event: &str,
        hostname: &str,
        message: &str,
    ) {
        let Some(url) = resolve_webhook_url(cfg) else {
            return;
        };
        if let Some(prev) = self.last_sent.get(event)
            && prev.elapsed() < WEBHOOK_COOLDOWN
        {
            return;
        }
        self.last_sent.insert(event.to_string(), Instant::now());

        let payload = build_payload(&url, event, hostname, message);
        tokio::spawn(async move {
            let _ = tokio::process::Command::new("curl")
                .args([
                    "-fsS",
                    "--max-time",
                    "8",
                    "-X",
                    "POST",
                    "-H",
                    "Content-Type: application/json",
                    "-d",
                    &payload,
                    &url,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        });
    }
}
