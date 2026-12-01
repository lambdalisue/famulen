use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use super::*;
use crate::console_log::{ConsoleLog, Event};
use crate::notebook::testing::TempDir;
use crate::notices::testing::{Kept, device, notices};
use crate::permissions::Permissions;
use crate::store::Store;

/// A Claude Code that logs in only on a terminal: it shows the URL in
/// colours, takes `good-code`, and is logged in from then on.
const FAKE: &str = r#"#!/bin/sh
dir=$(dirname "$0")
case "$1 $2" in
"auth status")
  if [ -f "$dir/hangs" ]; then sleep 60; fi
  if [ -f "$dir/logged-in" ]; then
    echo '{"loggedIn": true, "authMethod": "claude.ai", "loginExpiresAt": 1893456000000}'
    exit 0
  fi
  echo '{"loggedIn": false, "authMethod": "none", "loginExpiresAt": null}'
  exit 1;;
"auth login")
  if [ ! -t 0 ] || [ ! -t 1 ]; then echo "Raw mode is not supported" >&2; exit 2; fi
  if [ -f "$dir/no-url" ]; then echo "Something went wrong before the browser"; sleep 60; exit 1; fi
  printf 'Opening browser to sign in\342\200\246\n\033[2mIf the browser didn'"'"'t open, visit:\033[22m\n\033[4mhttps://claude.ai/oauth/authorize?code=true&state=fake\033[24m\n\nPaste code here if prompted > '
  if [ -f "$dir/exit-on-wrong" ]; then
    read code
    if [ "$code" != "good-code" ]; then echo "OAuth error: Invalid code"; exit 1; fi
  else
    while read code && [ "$code" != "good-code" ]; do
      printf 'That doesn'"'"'t look like the full code.\n\nPaste code here if prompted > '
    done
  fi
  touch "$dir/logged-in"
  echo "Login successful."
  exit 0;;
esac
exit 2
"#;

struct Fixture {
    dir: TempDir,
    login: Login,
    console: ConsoleLog,
    kept: Arc<Kept>,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = TempDir::new(name);
        let program = dir.path().join("claude");
        std::fs::write(&program, FAKE).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let store = Store::open_in_memory().unwrap();
        let gateway = crate::permissions::test_gateway(
            famulen_gateway::store::Store::open_in_memory().unwrap(),
        );
        let (notices, kept) = notices(store.clone(), Permissions::new(store.clone(), gateway));
        notices.add(&device("phone"), "iPhone").unwrap();
        notices.add(&device("mac"), "Mac").unwrap();
        let console = ConsoleLog::new(store.clone());
        let mut login = Login::new(store.clone(), console.clone(), notices);
        login.url_wait = Duration::from_secs(2);
        Self {
            dir,
            login,
            console,
            kept,
        }
    }

    fn program(&self) -> PathBuf {
        self.dir.path().join("claude")
    }

    fn told(&self) -> Vec<(String, serde_json::Value)> {
        self.kept.0.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn logging_in_hands_the_owner_the_url_claude_code_gives_passes_it_the_pasted_code_and_asks_it_whether_it_took()
 {
    let f = Fixture::new("claude-login");
    let program = f.program();
    assert!(!status(&program).await.unwrap().logged_in);

    let started = f.login.start(&program).await.unwrap();
    assert_eq!(
        started.url,
        "https://claude.ai/oauth/authorize?code=true&state=fake"
    );
    assert!(f.login.logging_in());

    f.login
        .finish(started.attempt, " good-code \n")
        .await
        .unwrap();

    assert!(!f.login.logging_in());
    let now = status(&program).await.unwrap();
    assert!(now.logged_in);
    assert_eq!(now.expires_at, Some(1_893_456_000));
}

#[tokio::test]
async fn a_claude_code_that_does_not_answer_whether_it_is_logged_in_is_given_up_on() {
    let f = Fixture::new("claude-login-hangs");
    std::fs::write(f.dir.path().join("hangs"), "").unwrap();

    let program = f.program();
    let told = tokio::time::timeout(
        Duration::from_secs(10),
        asked(&program, Duration::from_millis(500)),
    )
    .await
    .expect("it gives up by itself");

    assert!(told.is_err());
}

#[tokio::test]
async fn a_wrong_code_fails_with_what_claude_code_said_and_can_be_tried_again() {
    let f = Fixture::new("claude-login-wrong");
    let program = f.program();
    std::fs::write(f.dir.path().join("exit-on-wrong"), "").unwrap();
    let started = f.login.start(&program).await.unwrap();

    let failed = f
        .login
        .finish(started.attempt, "bad-code")
        .await
        .unwrap_err();
    assert!(format!("{failed:#}").contains("Invalid code"), "{failed:#}");
    assert!(!f.login.logging_in());

    log_in(&f).await;
    assert!(status(&program).await.unwrap().logged_in);
}

async fn log_in(f: &Fixture) {
    let started = f.login.start(f.program()).await.unwrap();
    f.login.finish(started.attempt, "good-code").await.unwrap();
}

#[tokio::test]
async fn a_wrong_code_that_claude_code_asks_for_again_fails_at_once_with_what_it_said() {
    let f = Fixture::new("claude-login-asked-again");
    let program = f.program();
    let started = f.login.start(&program).await.unwrap();

    let failed = tokio::time::timeout(
        Duration::from_secs(10),
        f.login.finish(started.attempt, "bad-code"),
    )
    .await
    .expect("a code asked for again ends the login without waiting for it to exit")
    .unwrap_err();
    assert!(
        format!("{failed:#}").contains("look like the full code"),
        "{failed:#}"
    );
    assert!(!f.login.logging_in());

    log_in(&f).await;
    assert!(status(&program).await.unwrap().logged_in);
}

#[tokio::test]
async fn a_login_that_shows_no_url_fails_with_what_it_said_and_is_ended() {
    let f = Fixture::new("claude-login-no-url");
    std::fs::write(f.dir.path().join("no-url"), "").unwrap();

    let failed = f.login.start(f.program()).await.unwrap_err();
    assert!(
        format!("{failed:#}").contains("Something went wrong"),
        "{failed:#}"
    );
    assert!(!f.login.logging_in());
}

#[tokio::test]
async fn a_login_called_off_is_ended_and_a_new_one_ends_the_one_before() {
    let f = Fixture::new("claude-login-cancel");
    let program = f.program();
    let before = f.login.start(&program).await.unwrap();
    let now = f.login.start(&program).await.unwrap();
    assert!(f.login.logging_in());
    assert!(
        f.login.finish(before.attempt, "good-code").await.is_err(),
        "the one before is ended"
    );

    f.login.cancel(now.attempt);
    assert!(!f.login.logging_in());
    assert!(f.login.finish(now.attempt, "good-code").await.is_err());
}

#[tokio::test]
async fn a_page_left_with_a_login_another_page_has_since_started_neither_finishes_nor_ends_it() {
    let f = Fixture::new("claude-login-stale");
    let program = f.program();
    let left = f.login.start(&program).await.unwrap();
    let now = f.login.start(&program).await.unwrap();

    assert!(f.login.finish(left.attempt, "bad-code").await.is_err());
    f.login.cancel(left.attempt);

    assert!(f.login.logging_in(), "the login started since goes on");
    f.login.finish(now.attempt, "good-code").await.unwrap();
    assert!(status(&program).await.unwrap().logged_in);
}

#[test]
fn a_failure_for_want_of_login_is_told_apart_and_no_other_is_taken_for_one() {
    for (why, is) in [
        ("Not logged in · Please run /login", true),
        ("Invalid API key · Please run /login", true),
        ("OAuth token has expired. Please obtain a new token", true),
        ("API Error: 401 Unauthorized", true),
        (r#"{"error":"authentication_failed"}"#, true),
        ("API Error: 529 Overloaded", false),
        (
            "failed to log into the changelog of an oauth library",
            false,
        ),
        ("You've hit your limit · resets 5pm", false),
    ] {
        assert_eq!(logged_out(why), is, "{why}");
    }
}

#[tokio::test]
async fn a_lost_login_is_told_once_each_time_it_is_lost_and_leaves_the_inbox_on_login_again() {
    let f = Fixture::new("claude-login-lost");
    let mut events = f.console.subscribe();

    f.login.lost().await.unwrap();
    f.login.lost().await.unwrap();

    let told = f.told();
    assert_eq!(told.len(), 2, "each device once: {told:?}");
    assert_eq!(told[0].1["url"], "/settings/models");
    assert_eq!(told[0].1["body"], "Claude Code のログインが切れています");
    assert!(f.login.lost_at().unwrap().is_some());
    assert_eq!(events.try_recv().unwrap(), Event::Approvals);
    assert!(events.try_recv().is_err());

    log_in(&f).await;
    assert_eq!(f.login.lost_at().unwrap(), None);
    assert_eq!(events.try_recv().unwrap(), Event::Approvals);

    f.login.lost().await.unwrap();
    assert_eq!(f.told().len(), 4, "told again once it is lost again");
}

#[tokio::test]
async fn a_login_found_again_without_the_console_also_leaves_the_inbox() {
    let f = Fixture::new("claude-login-found");
    f.login.lost().await.unwrap();
    let mut events = f.console.subscribe();

    f.login.found().unwrap();
    f.login.found().unwrap();

    assert_eq!(f.login.lost_at().unwrap(), None);
    assert_eq!(events.try_recv().unwrap(), Event::Approvals);
    assert!(events.try_recv().is_err(), "told only when it was lost");
}
