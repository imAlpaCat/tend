use tend::notify::{build_payload, redact_url};
use tend::self_ops::{detect_release_target, parse_sha256_for_asset};

#[test]
fn webhook_url_redaction_hides_tokens_and_query_params() {
    assert_eq!(
        redact_url("https://open.feishu.cn/open-apis/bot/v2/hook/abc123456789"),
        "https://open.feishu.cn/open-apis/bot/v2/hook/***"
    );
    assert_eq!(
        redact_url("https://oapi.dingtalk.com/robot/send?access_token=secret123"),
        "https://oapi.dingtalk.com/robot/send?***"
    );
}

#[test]
fn webhook_payload_adapts_by_provider() {
    let feishu: serde_json::Value = serde_json::from_str(&build_payload(
        "https://open.feishu.cn/open-apis/bot/v2/hook/secret",
        "at_risk",
        "dsw-node-1",
        "idle 336m",
    ))
    .unwrap();
    assert_eq!(feishu["msg_type"], "text");
    assert!(
        feishu["content"]["text"]
            .as_str()
            .unwrap()
            .contains("dsw-node-1")
    );

    let ding: serde_json::Value = serde_json::from_str(&build_payload(
        "https://oapi.dingtalk.com/robot/send?access_token=xyz",
        "at_risk",
        "dsw-node-1",
        "idle 336m",
    ))
    .unwrap();
    assert_eq!(ding["msgtype"], "text");

    let generic: serde_json::Value = serde_json::from_str(&build_payload(
        "https://example.com/hook",
        "pulse_failed",
        "dsw-node-1",
        "cuda error",
    ))
    .unwrap();
    assert_eq!(generic["source"], "tend");
    assert_eq!(generic["event"], "pulse_failed");
}

#[test]
fn parses_release_sha256sums_and_detects_linux_target() {
    let sums = "\
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  tend-v0.1.0-x86_64-unknown-linux-gnu.tar.gz\n\
bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb *tend-v0.1.0-x86_64-unknown-linux-musl.tar.gz\n";
    assert_eq!(
        parse_sha256_for_asset(sums, "tend-v0.1.0-x86_64-unknown-linux-gnu.tar.gz").as_deref(),
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert_eq!(
        parse_sha256_for_asset(sums, "tend-v0.1.0-x86_64-unknown-linux-musl.tar.gz").as_deref(),
        Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
    );
    assert!(parse_sha256_for_asset(sums, "missing.tar.gz").is_none());

    let target = detect_release_target().unwrap();
    assert!(target.contains("unknown-linux"));
}
