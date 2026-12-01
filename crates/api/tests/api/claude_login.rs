//! Logging Claude Code in from the console, by relaying its own login. The
//! Claude Code here is a script that logs in only on a terminal.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;

use famulen_core::settings::Key;
use serde_json::{Value, json};

use crate::support::{DataDir, call, open, temp, try_call};

const FAKE: &str = r#"#!/bin/sh
dir=$(dirname "$0")
case "$1 $2" in
"auth status")
  if [ -f "$dir/logged-in" ]; then
    echo '{"loggedIn": true, "authMethod": "claude.ai", "loginExpiresAt": 1893456000000}'
    exit 0
  fi
  echo '{"loggedIn": false, "authMethod": "none"}'
  exit 1;;
"auth login")
  if [ ! -t 0 ]; then echo "Raw mode is not supported" >&2; exit 2; fi
  printf '\033[4mhttps://claude.ai/oauth/authorize?state=api\033[24m\nPaste code here if prompted > '
  read code
  if [ "$code" != "good-code" ]; then echo "OAuth error: Invalid code"; exit 1; fi
  touch "$dir/logged-in"
  exit 0;;
esac
exit 2
"#;

/// A Famulen whose Claude Code is the fake, in `dir`.
fn with_fake(dir: &DataDir) -> famulen_api::Api {
    let program = dir.join("claude");
    std::fs::write(&program, FAKE).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let api = open(dir);
    let program = program.to_str().unwrap();
    api.app()
        .settings
        .apply(&[(Key::ClaudeBin, Some(program))])
        .unwrap();
    api
}

async fn login(api: &famulen_api::Api) -> Value {
    call(api, "ModelService/GetClaudeLogin", json!({})).await
}

#[tokio::test]
async fn claude_code_is_logged_in_from_the_console_with_the_url_it_gives_and_the_code_pasted_back()
{
    let dir = temp();
    let api = with_fake(&dir);
    assert_eq!(login(&api).await["loggedIn"], Value::Null, "not logged in");

    let go = call(&api, "ModelService/StartClaudeLogin", json!({})).await;
    assert_eq!(go["url"], "https://claude.ai/oauth/authorize?state=api");
    assert_eq!(login(&api).await["loggingIn"], true);

    let done = finish(&api, &go, "good-code").await;
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(done["login"]["loggedIn"], true);
    assert_eq!(done["login"]["expiresAtMs"], "1893456000000");
    assert_eq!(done["login"]["loggingIn"], Value::Null);
}

#[tokio::test]
async fn a_login_that_fails_says_why_and_is_started_again() {
    let dir = temp();
    let api = with_fake(&dir);
    let failed = start_and_finish(&api, "bad-code").await;
    assert_eq!(failed["ok"], Value::Null, "{failed}");
    let reason = failed["reason"].as_str().unwrap();
    assert!(reason.contains("Invalid code"), "{reason}");

    let done = start_and_finish(&api, "good-code").await;
    assert_eq!(done["ok"], true, "{done}");
}

#[tokio::test]
async fn a_login_called_off_takes_no_code() {
    let dir = temp();
    let api = with_fake(&dir);
    let go = call(&api, "ModelService/StartClaudeLogin", json!({})).await;

    call(
        &api,
        "ModelService/CancelClaudeLogin",
        json!({ "attempt": go["attempt"] }),
    )
    .await;

    assert_eq!(login(&api).await["loggingIn"], Value::Null);
    let late = finish(&api, &go, "good-code").await;
    assert_eq!(late["ok"], Value::Null, "{late}");
}

#[tokio::test]
async fn a_page_left_open_neither_finishes_nor_calls_off_a_login_started_since() {
    let dir = temp();
    let api = with_fake(&dir);
    let left = call(&api, "ModelService/StartClaudeLogin", json!({})).await;
    let now = call(&api, "ModelService/StartClaudeLogin", json!({})).await;
    assert_ne!(left["attempt"], now["attempt"]);

    call(
        &api,
        "ModelService/CancelClaudeLogin",
        json!({ "attempt": left["attempt"] }),
    )
    .await;
    let late = finish(&api, &left, "good-code").await;

    assert_eq!(late["ok"], Value::Null, "{late}");
    assert_eq!(login(&api).await["loggingIn"], true);
    let done = finish(&api, &now, "good-code").await;
    assert_eq!(done["ok"], true, "{done}");
}

async fn finish(api: &famulen_api::Api, go: &Value, code: &str) -> Value {
    call(
        api,
        "ModelService/FinishClaudeLogin",
        json!({ "code": code, "attempt": go["attempt"] }),
    )
    .await
}

async fn start_and_finish(api: &famulen_api::Api, code: &str) -> Value {
    let go = call(api, "ModelService/StartClaudeLogin", json!({})).await;
    finish(api, &go, code).await
}

#[tokio::test]
async fn a_claude_code_that_cannot_be_asked_is_shown_as_such_and_the_page_still_opens() {
    let dir = temp();
    let api = open(&dir);
    let missing = dir.join("no-claude");
    api.app()
        .settings
        .apply(&[(Key::ClaudeBin, Some(missing.to_str().unwrap()))])
        .unwrap();

    let (status, shown) = try_call(&api, "ModelService/GetClaudeLogin", json!({})).await;

    assert!(status.is_success(), "{shown}");
    assert!(
        shown["failure"].as_str().is_some_and(|f| !f.is_empty()),
        "{shown}"
    );
    let (status, _) = try_call(&api, "ModelService/StartClaudeLogin", json!({})).await;
    assert!(!status.is_success());
}

#[tokio::test]
async fn a_lost_login_waits_in_the_inbox_until_claude_code_is_logged_in_again() {
    let dir = temp();
    let api = with_fake(&dir);

    api.app().claude_login.lost().await.unwrap();

    let inbox = call(&api, "ConsoleService/GetInbox", json!({})).await;
    assert!(inbox["claudeLoginLostAtMs"].as_str().is_some(), "{inbox}");
    assert!(login(&api).await["lostAtMs"].as_str().is_some());

    start_and_finish(&api, "good-code").await;

    let inbox = call(&api, "ConsoleService/GetInbox", json!({})).await;
    assert_eq!(inbox["claudeLoginLostAtMs"], Value::Null, "{inbox}");
}

#[tokio::test]
async fn a_login_claude_code_only_says_it_has_does_not_take_the_lost_one_out_of_the_inbox() {
    let dir = temp();
    let api = with_fake(&dir);
    api.app().claude_login.lost().await.unwrap();

    // `auth status` tells only that credentials are kept, not that they work.
    std::fs::write(dir.join("logged-in"), "").unwrap();

    assert!(login(&api).await["lostAtMs"].as_str().is_some());
    let inbox = call(&api, "ConsoleService/GetInbox", json!({})).await;
    assert!(inbox["claudeLoginLostAtMs"].as_str().is_some(), "{inbox}");
}
