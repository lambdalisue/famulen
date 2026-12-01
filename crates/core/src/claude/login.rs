//! Claude Code's own login: whether it is logged in, the owner told once each
//! time it is lost, and logging in again from the console by relaying
//! `claude auth login`. Famulen never holds what Claude Code logs in with.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::console_log::{ConsoleLog, Event};
use crate::notices::Notices;
use crate::store::{Store, now};

/// When the login was found lost; absent while it is not.
const LOST_KEY: &str = "claude.login.lost";
/// How long Claude Code is given to show where to log in.
const URL_WAIT: Duration = Duration::from_secs(30);
/// How long a login is kept waiting for the owner's code.
const ATTEMPT_LIFE: Duration = Duration::from_secs(10 * 60);
/// How long Claude Code is given to take the code and end.
const EXIT_WAIT: Duration = Duration::from_secs(60);
/// Wide enough that the URL is never wrapped onto a second line.
const COLUMNS: u16 = 1000;
const STATUS_WAIT: Duration = Duration::from_secs(15);
/// What Claude Code shows each time it waits for the code.
const PROMPT: &str = "Paste code here";

/// What Claude Code says when it runs without a login, or with one that has
/// expired or was revoked.
const LOGGED_OUT: &[&str] = &[
    "/login",
    "please log in",
    "logged out",
    "not logged in",
    "invalid api key",
    "oauth token has expired",
    "oauth token revoked",
    "authentication_error",
    "authentication_failed",
    "error: 401",
    "401 unauthorized",
];

/// Whether a run failed for want of a login.
pub fn logged_out(why: impl AsRef<str>) -> bool {
    let why = why.as_ref().to_lowercase();
    LOGGED_OUT.iter().any(|w| why.contains(w))
}

/// How Claude Code is logged in, as it tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub logged_in: bool,
    /// When the login runs out, in seconds since the epoch, if it tells.
    pub expires_at: Option<i64>,
}

/// Ask Claude Code whether it is logged in.
pub async fn status(program: impl AsRef<Path>) -> anyhow::Result<Status> {
    asked(program.as_ref(), STATUS_WAIT).await
}

async fn asked(program: &Path, wait: Duration) -> anyhow::Result<Status> {
    let mut command = tokio::process::Command::new(program);
    crate::config::hide_secrets(&mut command);
    command
        .args(["auth", "status", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // It exits 1 while logged out, and says so all the same.
    let output = tokio::time::timeout(wait, command.output())
        .await
        .map_err(|_| anyhow::anyhow!("Claude Code did not tell its login in {wait:?}"))?
        .with_context(|| format!("could not run {}", program.display()))?;
    let told: Value = serde_json::from_slice(&output.stdout)
        .context("Claude Code did not tell its login in JSON")?;
    Ok(Status {
        logged_in: told["loggedIn"].as_bool().unwrap_or(false),
        expires_at: expires(&told["loginExpiresAt"]),
    })
}

fn expires(at: &Value) -> Option<i64> {
    match at {
        Value::Number(n) => {
            let n = n.as_i64()?;
            // Milliseconds, as JavaScript keeps time, once past 2001 in seconds.
            Some(if n > 1_000_000_000_000 { n / 1000 } else { n })
        }
        Value::String(s) => chrono::DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|t| t.timestamp()),
        _ => None,
    }
}

/// Claude Code's login as Famulen keeps track of it.
#[derive(Clone)]
pub struct Login {
    store: Store,
    console: ConsoleLog,
    notices: Notices,
    attempt: Arc<Mutex<Option<Attempt>>>,
    url_wait: Duration,
}

/// A login started: which attempt it is, and the URL the owner opens to
/// allow it.
#[derive(Debug)]
pub struct Started {
    pub attempt: u64,
    pub url: String,
}

/// One `claude auth login`, waiting for the owner's code.
struct Attempt {
    id: u64,
    program: PathBuf,
    child: tokio::process::Child,
    terminal: std::fs::File,
    said: watch::Receiver<Vec<u8>>,
}

impl Login {
    pub fn new(store: Store, console: ConsoleLog, notices: Notices) -> Self {
        Self {
            store,
            console,
            notices,
            attempt: Arc::default(),
            url_wait: URL_WAIT,
        }
    }

    /// When the login was found lost, while it is.
    pub fn lost_at(&self) -> anyhow::Result<Option<i64>> {
        Ok(self.store.state(LOST_KEY)?.and_then(|at| at.parse().ok()))
    }

    /// A run failed for want of a login. Only the first such failure after
    /// the login was lost tells the owner.
    pub async fn lost(&self) -> anyhow::Result<()> {
        if !self.store.claim_state(LOST_KEY, now().to_string())? {
            return Ok(());
        }
        tracing::info!("Claude Code is logged out; telling the owner");
        self.console.notify(Event::Approvals);
        let store = self.store.clone();
        self.notices
            .announce(
                "Claude Code",
                "Claude Code のログインが切れています",
                json!({ "tag": "claude-login", "url": "/settings/models" }),
                move || Ok(store.state(LOST_KEY)?.is_some()),
            )
            .await
    }

    /// Claude Code is logged in again, however it was done.
    pub fn found(&self) -> anyhow::Result<()> {
        if self.store.state(LOST_KEY)?.is_none() {
            return Ok(());
        }
        self.store.clear_state(LOST_KEY)?;
        tracing::info!("Claude Code is logged in again");
        self.console.notify(Event::Approvals);
        Ok(())
    }

    /// Whether a login waits for the owner's code.
    pub fn logging_in(&self) -> bool {
        self.attempt.lock().unwrap().is_some()
    }

    /// Start logging in, ending one that was going on.
    pub async fn start(&self, program: impl AsRef<Path>) -> anyhow::Result<Started> {
        self.attempt.lock().unwrap().take();
        let attempt = spawn(program.as_ref())?;
        let (id, mut said) = (attempt.id, attempt.said.clone());
        *self.attempt.lock().unwrap() = Some(attempt);
        let shown = tokio::time::timeout(self.url_wait, async {
            loop {
                let found = url(&plain(&said.borrow_and_update()));
                if found.is_some() {
                    return found;
                }
                if said.changed().await.is_err() {
                    return None;
                }
            }
        })
        .await
        .ok()
        .flatten();
        let Some(shown) = shown else {
            self.end(id);
            anyhow::bail!(
                "Claude Code showed nowhere to log in: {}",
                tail(&said.borrow())
            );
        };
        let login = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(ATTEMPT_LIFE).await;
            login.end(id);
        });
        Ok(Started {
            attempt: id,
            url: shown,
        })
    }

    /// Hand the login `attempt` the code the owner pasted, and ask Claude
    /// Code whether it is logged in now. A login that failed is ended; it is
    /// started again.
    pub async fn finish(&self, attempt: u64, code: impl AsRef<str>) -> anyhow::Result<()> {
        use std::io::Write as _;
        let taken = {
            let mut going = self.attempt.lock().unwrap();
            going
                .as_ref()
                .is_some_and(|a| a.id == attempt)
                .then(|| going.take())
                .flatten()
        };
        let Some(mut attempt) = taken else {
            anyhow::bail!("this login to Claude Code is no longer going on; start it again");
        };
        let before = attempt.said.borrow_and_update().len();
        attempt
            .terminal
            .write_all(format!("{}\r", code.as_ref().trim()).as_bytes())
            .context("could not hand Claude Code the code")?;
        // A code it does not take is asked for again rather than ending it.
        let asked_again = {
            let mut said = attempt.said.clone();
            async move {
                loop {
                    if plain(&said.borrow_and_update()[before..]).contains(PROMPT) {
                        return;
                    }
                    if said.changed().await.is_err() {
                        return std::future::pending().await;
                    }
                }
            }
        };
        let exited = tokio::time::timeout(EXIT_WAIT, async {
            tokio::select! {
                exited = attempt.child.wait() => Some(exited),
                () = asked_again => None,
            }
        })
        .await;
        if let Ok(None) = exited {
            anyhow::bail!(
                "Claude Code did not take the code: {}",
                tail(&attempt.said.borrow())
            );
        }
        let exited = exited.map(Option::unwrap);
        // What it said last comes after it ended; it is the reason to show.
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while attempt.said.changed().await.is_ok() {}
        })
        .await;
        let told = tail(&attempt.said.borrow());
        if !matches!(exited, Ok(Ok(status)) if status.success()) {
            anyhow::bail!("Claude Code did not log in: {told}");
        }
        if !status(&attempt.program).await?.logged_in {
            anyhow::bail!("Claude Code is still not logged in: {told}");
        }
        self.found()
    }

    /// End the login `attempt`, if it is still the one going on.
    pub fn cancel(&self, attempt: u64) {
        self.end(attempt);
    }

    fn end(&self, id: u64) {
        let mut attempt = self.attempt.lock().unwrap();
        if attempt.as_ref().is_some_and(|a| a.id == id) {
            attempt.take();
        }
    }
}

#[cfg(unix)]
fn spawn(program: &Path) -> anyhow::Result<Attempt> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::FdFlags;
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use rustix::termios::{Winsize, tcsetwinsize};

    // It refuses to log in unless it is on a terminal.
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    rustix::io::fcntl_setfd(&master, FdFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let slave = rustix::fs::open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    tcsetwinsize(
        &slave,
        Winsize {
            ws_row: 50,
            ws_col: COLUMNS,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )?;
    let child = {
        let mut command = tokio::process::Command::new(program);
        crate::config::hide_secrets(&mut command);
        command
            .args(["auth", "login", "--claudeai"])
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave))
            .kill_on_drop(true);
        command
            .spawn()
            .with_context(|| format!("could not run {}", program.display()))?
    };
    let terminal = std::fs::File::from(master);
    let (says, said) = watch::channel(Vec::new());
    let mut reader = terminal.try_clone()?;
    std::thread::spawn(move || {
        use std::io::Read as _;
        let mut buffer = [0; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => says.send_modify(|said| said.extend_from_slice(&buffer[..n])),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                // The terminal is closed once Claude Code ends.
                Err(_) => break,
            }
        }
    });
    Ok(Attempt {
        // Random, so a page left open from before a restart cannot name
        // the attempt started after it.
        id: rand::random(),
        program: program.to_owned(),
        child,
        terminal,
        said,
    })
}

#[cfg(not(unix))]
fn spawn(_program: &Path) -> anyhow::Result<Attempt> {
    anyhow::bail!("logging Claude Code in from the console needs a Unix terminal")
}

/// What was shown on the terminal, without its colours and movements.
fn plain(said: &[u8]) -> String {
    let text = String::from_utf8_lossy(said);
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {}
            c => plain.push(c),
        }
    }
    plain
}

/// The first whole URL shown.
fn url(shown: &str) -> Option<String> {
    let from = &shown[shown.find("https://")?..];
    let end = from.find(char::is_whitespace)?;
    Some(from[..end].to_owned())
}

/// The last lines shown, as the reason a login failed.
fn tail(said: &[u8]) -> String {
    let plain = plain(said);
    let lines: Vec<&str> = plain
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    match lines.len() {
        0 => "it said nothing".into(),
        n => lines[n.saturating_sub(3)..].join(" / "),
    }
}

#[cfg(all(test, unix))]
mod tests;
