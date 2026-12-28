#![cfg(unix)]

use archangel_protocol::device::Device;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn switch_uses_confirmed_cli_account_and_resets_on_restart() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    if std::env::var_os("ARCHANGEL_TEST_PERSONAL_CHILD").is_none() {
        let gh = dir.join("gh");
        fs::write(
            &gh,
            r#"#!/bin/sh
case "$*" in
  'auth token --hostname github.com') echo test-only ;;
  'api --hostname github.com user --jq .login') echo pilot ;;
  *) exit 1 ;;
esac
"#,
        )?;
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700))?;
        let status = Command::new(std::env::current_exe()?)
            .env("ARCHANGEL_TEST_PERSONAL_CHILD", "1")
            .env("TAKTGEBER_GH", gh)
            .status()?;
        assert!(status.success());
        return Ok(());
    }

    fs::write(
        dir.join("github-app.json"),
        r#"{"owner":"example","ownerId":12,"appId":23}"#,
    )?;
    let dev = Device::open(dir)?;
    let switch = |login: Value| dev.call("personalSession", &json!({"login":login}));
    assert_eq!(dev.call("personalAccount", &Value::Null)?, "pilot");
    assert!(switch(json!("other")).is_err());
    switch(json!("pilot"))?;
    let state = dev.call("state", &Value::Null)?;
    assert_eq!(state["personalLogin"], "pilot");
    assert!(!state.to_string().contains("test-only"));
    switch(Value::Null)?;
    assert!(dev.call("state", &Value::Null)?["personalLogin"].is_null());
    switch(json!("pilot"))?;
    drop(dev);
    let state = Device::open(dir)?.call("state", &Value::Null)?;
    assert!(state["personalLogin"].is_null());
    assert!(state["githubApp"].as_str().unwrap().contains("example"));
    Ok(())
}
