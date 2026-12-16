use std::process::{Command, Stdio};
#[test]
fn offline_capabilities_and_help() {
    let bin = env!("CARGO_BIN_EXE_cestbon-catalog");
    let output = Command::new(bin)
        .arg("capabilities")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["catalog.web_search"], "web_player_credential");
    assert_eq!(json["playback"], "native_subscription_required");
    assert_eq!(json["library"], "native_account_required");
    assert_eq!(json["lyrics"], "native_account_required");
    assert_eq!(json["authorization"], "optional_native_runtime");
    assert!(json.get("catalog.official").is_none());
    let help = Command::new(bin)
        .arg("--help")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("自动发现 Apple Music 网页凭据")
    );
}
