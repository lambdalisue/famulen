//! Codex, spoken to in JSON-RPC through `codex app-server` on its stdin and
//! stdout.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{
    Adapter, Answer, Ask, Body, By, Capabilities, Capability, Codec, Counted, Launch, Means,
    PlanStep, Probe, Question, Sandbox, Standing, When, Work, choices,
};
use crate::models::codex::FEATURES_OFF;

const PROGRAM: &str = "codex";
/// The one minor version its lines are known of. The parts of its protocol
/// this adapter stands on are marked experimental and change between them.
const SUPPORTED: (u64, u64) = (0, 162);
const INIT: &str = "famulen-init";
const START: &str = "famulen-start";
const RESUME: &str = "famulen-resume";
/// The permission profile its commands run under.
const PROFILE: &str = "famulen";
const ASK_USER: &str = "AskUserQuestion";
/// Notifications that tell nothing an event is made of.
const QUIET: &[&str] = &[
    "thread/started",
    "thread/status/changed",
    "thread/closed",
    "thread/name/updated",
    "thread/settings/updated",
    "thread/compacted",
    "skills/changed",
    "hook/started",
    "hook/completed",
    "turn/diff/updated",
    "item/plan/delta",
    "item/reasoning/summaryPartAdded",
    "item/reasoning/textDelta",
    "item/fileChange/outputDelta",
    "mcpServer/startupStatus/updated",
    "account/updated",
    "account/rateLimits/updated",
    "remoteControl/status/changed",
    "model/rerouted",
];
/// Notifications that only warn.
const WARNINGS: &[&str] = &[
    "warning",
    "guardianWarning",
    "deprecationNotice",
    "configWarning",
];

#[derive(Debug, Clone, Copy, Default)]
pub struct Codex;

impl Adapter for Codex {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            can: [
                Capability::AsksPermission,
                Capability::AsksQuestions,
                Capability::Steering,
                Capability::Interrupting,
                Capability::Resuming,
                Capability::Servers,
                Capability::Usage,
                Capability::Plan,
            ]
            .into(),
            sandbox: Sandbox::Shell,
        }
    }

    fn probe<'a>(
        &'a self,
        program: Option<&'a str>,
        home: Option<&'a Path>,
    ) -> BoxFuture<'a, anyhow::Result<Probe>> {
        Box::pin(async move {
            let program = program.unwrap_or(PROGRAM);
            // Without a home of Famulen's own, `codex login status` would
            // tell of the owner's login, which it is never started with.
            let logged_in = match codex_home(home) {
                Some(home) => {
                    let mut command = tokio::process::Command::new(program);
                    crate::config::hide_secrets(&mut command);
                    command
                        .args(["login", "status"])
                        .env("CODEX_HOME", home)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .kill_on_drop(true);
                    Some(
                        command
                            .status()
                            .await
                            .with_context(|| format!("could not run {program}"))?
                            .success(),
                    )
                }
                None => None,
            };
            let mut command = tokio::process::Command::new(program);
            crate::config::hide_secrets(&mut command);
            command
                .arg("--version")
                .stdin(Stdio::null())
                .kill_on_drop(true);
            let told = command
                .output()
                .await
                .with_context(|| format!("could not run {program}"))?;
            anyhow::ensure!(told.status.success(), "{program} does not tell its version");
            let version = String::from_utf8_lossy(&told.stdout)
                .split_whitespace()
                .last()
                .unwrap_or_default()
                .to_owned();
            Ok(Probe {
                supported: supported(&version),
                version,
                logged_in,
                capabilities: self.capabilities(),
            })
        })
    }

    fn how_to_log_in(&self, home: Option<&Path>) -> String {
        match codex_home(home) {
            Some(home) => format!("log in with `CODEX_HOME={} codex login`", home.display()),
            None => "Codex is started only with a home of Famulen's own".into(),
        }
    }

    fn launch(&self, work: &Work, resume: Option<&str>) -> anyhow::Result<Launch> {
        self.capabilities().check(&work.needs)?;
        // Without a home of its own it would read the owner's config, rules
        // and login, and keep its conversations among the owner's.
        let home = codex_home(work.home.as_deref())
            .context("Codex is started only with a home of Famulen's own")?;
        let opened = match resume {
            Some(thread) => json!({
                "id": RESUME,
                "method": "thread/resume",
                "params": thread_params(work, json!({ "threadId": thread })),
            }),
            None => json!({
                "id": START,
                "method": "thread/start",
                "params": thread_params(work, json!({ "dynamicTools": tools(work) })),
            }),
        };
        Ok(Launch {
            program: work.program.clone().unwrap_or_else(|| PROGRAM.to_owned()),
            args: args(work, &home),
            env: BTreeMap::from([("CODEX_HOME".into(), home.display().to_string())]),
            input: vec![
                json!({
                    "id": INIT,
                    "method": "initialize",
                    "params": {
                        "clientInfo": {
                            "name": "famulen",
                            "title": "Famulen",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "capabilities": { "experimentalApi": true },
                    },
                })
                .to_string(),
                json!({ "method": "initialized" }).to_string(),
                opened.to_string(),
            ],
            first: (!work.message.is_empty()).then(|| work.message.clone()),
        })
    }

    fn find(&self, home: Option<&Path>, conversation: &str) -> bool {
        let named = !conversation.is_empty()
            && conversation
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-');
        let Some(home) = codex_home(home).filter(|_| named) else {
            return false;
        };
        let suffix = format!("-{conversation}.jsonl");
        let within = |dir: &Path| {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .collect::<Vec<_>>()
        };
        within(&home.join("sessions"))
            .iter()
            .flat_map(|year| within(year))
            .flat_map(|month| within(&month))
            .flat_map(|day| within(&day))
            .any(|file| {
                file.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("rollout-") && name.ends_with(&suffix))
            })
    }

    fn answer(&self, question: &Question, answer: &Answer) -> anyhow::Result<String> {
        let id: Value = serde_json::from_str(&question.id)
            .with_context(|| format!("not a question of Codex: {}", question.id))?;
        let result = match (&question.ask, answer) {
            (Ask::Unknown { what }, _) => {
                return Ok(refusal(&id, &format!("unsupported: {what}")));
            }
            (_, Answer::Unsupported) => return Ok(refusal(&id, "unsupported")),
            (Ask::Tool { tool, means, .. }, answer) if tool == ASK_USER => match (means, answer) {
                (Means::Choose { .. }, Answer::Chosen { answers }) => {
                    called(true, vec![text(json!({ "answers": answers }).to_string())])
                }
                (_, Answer::Refuse { why }) => called(false, vec![text(why.clone())]),
                (ask, answer) => anyhow::bail!("{answer:?} is no answer to {ask:?}"),
            },
            (Ask::Tool { .. }, Answer::Allow) => json!({ "decision": "accept" }),
            (Ask::Tool { .. }, Answer::Refuse { .. }) => json!({ "decision": "decline" }),
            (
                Ask::Server { .. },
                Answer::Served {
                    response: Some(response),
                },
            ) => served(response),
            (Ask::Server { .. }, Answer::Refuse { why }) => called(false, vec![text(why.clone())]),
            (ask, answer) => anyhow::bail!("{answer:?} is no answer to {ask:?}"),
        };
        Ok(json!({ "id": id, "result": result }).to_string())
    }

    fn codec(&self) -> Box<dyn Codec> {
        Box::<Rpc>::default()
    }

    fn lists_tools_first(&self) -> bool {
        true
    }

    fn asks_before_calling(&self) -> bool {
        false
    }

    fn pins_its_version(&self) -> bool {
        true
    }

    fn reads_by_shell(&self) -> bool {
        true
    }
}

fn codex_home(home: Option<&Path>) -> Option<PathBuf> {
    home.map(|home| home.join("codex"))
}

fn supported(version: &str) -> bool {
    let mut numbers = version.split('.').map(|n| n.parse::<u64>().ok());
    matches!(
        (numbers.next(), numbers.next(), numbers.next()),
        (Some(Some(major)), Some(Some(minor)), Some(Some(_))) if (major, minor) == SUPPORTED
    )
}

/// Each `-c` is read by Codex as TOML, its key split at the dots.
fn args(work: &Work, home: &Path) -> Vec<String> {
    let mut args: Vec<String> = ["app-server", "--listen", "stdio://"]
        .map(String::from)
        .into();
    let mut set = |key: &str, value: toml::Value| {
        args.push("-c".into());
        args.push(format!("{key}={value}"));
    };
    let text = |text: &str| toml::Value::String(text.to_owned());
    set("web_search", text("disabled"));
    set("project_doc_max_bytes", toml::Value::Integer(0));
    set("mcp_servers", toml::Value::Table(toml::Table::new()));
    // Its shell is how it runs commands, each of them asked of Famulen, and
    // without its code mode host it runs none.
    let runs_commands = ["shell_tool", "code_mode_host"];
    for feature in FEATURES_OFF.iter().filter(|f| !runs_commands.contains(f)) {
        set(&format!("features.{feature}"), toml::Value::Boolean(false));
    }
    if let Some(model) = work.model.as_deref().filter(|m| !m.is_empty()) {
        set("model", text(model));
    }
    if let Some(effort) = work.effort.as_deref().filter(|e| !e.is_empty()) {
        set("model_reasoning_effort", text(effort));
    }
    set("default_permissions", text(PROFILE));
    set("permissions", permissions(work, home));
    args
}

/// Without a `deny` entry, a command it was let run that its sandbox stops
/// is run again outside the sandbox without asking. Its own home is always
/// denied, so there always is one.
fn permissions(work: &Work, home: &Path) -> toml::Value {
    let fence = &work.fence;
    // A deeper entry wins over a shallower one, so a write inside a place
    // kept from writing would undo it.
    let kept = |path: &Path| {
        fence
            .sealed
            .iter()
            .chain(&fence.unwritable)
            .any(|s| path.starts_with(s))
    };
    let mut files = toml::Table::new();
    let mut put = |path: &Path, access: &str| {
        files.insert(
            path.display().to_string(),
            toml::Value::String(access.into()),
        );
    };
    // Each later entry on the same path overrides an earlier one, so the
    // narrower exception is put after what it is an exception to.
    put(Path::new(":root"), "read");
    for path in &fence.unread {
        put(path, "deny");
    }
    for path in &fence.readable {
        put(path, "read");
    }
    let written: Vec<&PathBuf> = std::iter::once(&work.workdir)
        .chain(&fence.writable)
        .filter(|path| !kept(path))
        .collect();
    for path in &written {
        put(path, "write");
    }
    // Codex keeps the Git directory a workspace's `.git` file points to from
    // being written even inside a place that is, so jj in a colocated
    // workspace cannot record a change unless it is named.
    if let Some(gitdir) = linked_gitdir(&work.workdir)
        .filter(|g| !kept(g) && written.iter().any(|w| g.starts_with(w)))
    {
        put(&gitdir, "write");
    }
    for path in &fence.unwritable {
        put(path, "read");
    }
    for path in &fence.sealed {
        put(path, "deny");
    }
    put(home, "deny");
    let profile = toml::Table::from_iter([
        ("filesystem".to_owned(), toml::Value::Table(files)),
        (
            "network".to_owned(),
            toml::Value::Table(toml::Table::from_iter([(
                "enabled".to_owned(),
                toml::Value::Boolean(false),
            )])),
        ),
    ]);
    toml::Value::Table(toml::Table::from_iter([(
        PROFILE.to_owned(),
        toml::Value::Table(profile),
    )]))
}

fn linked_gitdir(workdir: &Path) -> Option<PathBuf> {
    let link = std::fs::read_to_string(workdir.join(".git")).ok()?;
    let target = link.strip_prefix("gitdir:")?.trim();
    workdir.join(target).canonicalize().ok()
}

fn thread_params(work: &Work, mut params: Value) -> Value {
    params["cwd"] = json!(work.workdir);
    params["approvalPolicy"] = json!("untrusted");
    params["permissions"] = json!(PROFILE);
    if let Some(model) = work.model.as_deref().filter(|m| !m.is_empty()) {
        params["model"] = json!(model);
    }
    if !work.instructions.is_empty() {
        params["developerInstructions"] = json!(work.instructions);
    }
    params
}

/// What it may call besides its shell and its patches. Codex refuses a name
/// outside its pattern, and keeps names that begin with `mcp` for its own.
fn tools(work: &Work) -> Vec<Value> {
    let named = |name: &str| {
        !name.is_empty()
            && !name.starts_with("mcp")
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    let mut tools: Vec<Value> = work
        .listed
        .iter()
        .filter(|(server, _)| named(server))
        .filter_map(|(server, listed)| {
            let functions: Vec<Value> = listed
                .as_array()
                .into_iter()
                .flatten()
                .filter(|tool| tool["name"].as_str().is_some_and(named))
                .map(|tool| {
                    json!({
                        "type": "function",
                        "name": tool["name"],
                        "description": tool["description"].as_str().unwrap_or_default(),
                        "inputSchema": tool["inputSchema"],
                    })
                })
                .collect();
            (!functions.is_empty()).then(|| {
                json!({
                    "type": "namespace",
                    "name": server,
                    "description": format!("The tools of {server}."),
                    "tools": functions,
                })
            })
        })
        .collect();
    if work.tools.iter().any(|t| t == ASK_USER) {
        tools.push(ask_user());
    }
    tools
}

fn ask_user() -> Value {
    json!({
        "type": "function",
        "name": ASK_USER,
        "description": "Ask the user to choose among options, one or more questions at once. Use it when the work cannot go on without the user's choice.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "question": { "type": "string" },
                            "header": { "type": "string" },
                            "options": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "label": { "type": "string" },
                                        "description": { "type": "string" },
                                    },
                                    "required": ["label"],
                                },
                            },
                            "multiSelect": { "type": "boolean" },
                        },
                        "required": ["question", "options"],
                    },
                },
            },
            "required": ["questions"],
        },
    })
}

/// An error answer: Codex takes it as a refusal and goes on.
fn refusal(id: &Value, why: &str) -> String {
    json!({ "id": id, "error": { "code": -32000, "message": why } }).to_string()
}

fn called(success: bool, items: Vec<Value>) -> Value {
    json!({ "success": success, "contentItems": items })
}

fn text(text: String) -> Value {
    json!({ "type": "inputText", "text": text })
}

/// What a server answered to a call of its tool, as the call's output.
fn served(response: &Value) -> Value {
    if let Some(message) = response["error"]["message"].as_str() {
        return called(false, vec![text(message.to_owned())]);
    }
    let result = &response["result"];
    let mut items: Vec<Value> = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .map(
            |part| match (part["type"].as_str(), part["text"].as_str()) {
                (Some("text"), Some(said)) => text(said.to_owned()),
                (Some("image"), _) => json!({
                    "type": "inputImage",
                    "imageUrl": format!(
                        "data:{};base64,{}",
                        part["mimeType"].as_str().unwrap_or_default(),
                        part["data"].as_str().unwrap_or_default(),
                    ),
                }),
                _ => text(part.to_string()),
            },
        )
        .collect();
    if items.is_empty() && !result["structuredContent"].is_null() {
        items.push(text(result["structuredContent"].to_string()));
    }
    called(result["isError"] != true, items)
}

/// Reads its JSON-RPC lines, keeping what it must know to write its own.
#[derive(Debug, Clone, Default)]
struct Rpc {
    thread: Option<String>,
    cwd: Option<String>,
    turn: Option<String>,
    /// Whether the turn is under way.
    active: bool,
    sent: u64,
    /// What it said last in the turn.
    said: String,
    standing: Option<Standing>,
    /// The changes of each patch, by its item.
    patches: HashMap<String, Value>,
    /// The turns asked for and not answered yet.
    starting: BTreeSet<String>,
    /// Questions asked and not answered yet.
    open: BTreeSet<String>,
}

impl Codec for Rpc {
    fn read(&mut self, line: &str) -> Vec<Body> {
        if line.trim().is_empty() {
            return Vec::new();
        }
        let mut bodies = Vec::new();
        let line: Value = match serde_json::from_str(line) {
            Ok(line) => line,
            Err(error) => {
                return vec![Body::Warned {
                    what: format!("a line that cannot be read: {error}"),
                }];
            }
        };
        let id = line.get("id").filter(|id| !id.is_null());
        match (line["method"].as_str(), id) {
            (Some(method), Some(id)) => self.request(id, method, &line["params"], &mut bodies),
            (Some(method), None) => self.notification(method, &line["params"], &mut bodies),
            (None, Some(id)) if line.get("result").is_some() || line.get("error").is_some() => {
                self.response(id, &line, &mut bodies)
            }
            _ => bodies.push(Body::Warned {
                what: format!("a line not known here: {line}"),
            }),
        }
        bodies
    }

    fn wrote(&mut self, line: &str) {
        let Ok(line) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if line.get("method").is_none()
            && let Some(id) = line.get("id")
        {
            self.open.remove(&id.to_string());
        } else if line["method"] == "turn/start"
            && let Some(id) = line.get("id")
        {
            self.starting.insert(id.to_string());
        }
    }

    fn send(&mut self, text: &str, when: When) -> anyhow::Result<String> {
        let thread = self
            .thread
            .clone()
            .context("there is no thread to send to yet")?;
        let input = json!([{ "type": "text", "text": text, "text_elements": [] }]);
        let id = self.next_id();
        let line = match (&self.turn, when) {
            (Some(turn), When::Now) if self.active => json!({
                "id": id,
                "method": "turn/steer",
                "params": { "threadId": thread, "input": input, "expectedTurnId": turn },
            }),
            _ => json!({
                "id": id,
                "method": "turn/start",
                "params": { "threadId": thread, "input": input },
            }),
        };
        if line["method"] == "turn/start" {
            self.starting.insert(line["id"].to_string());
        }
        Ok(line.to_string())
    }

    fn interrupt(&mut self) -> anyhow::Result<String> {
        let (Some(thread), Some(turn)) = (&self.thread, &self.turn) else {
            anyhow::bail!("there is no turn to stop");
        };
        let params = json!({ "threadId": thread, "turnId": turn });
        Ok(
            json!({ "id": self.next_id(), "method": "turn/interrupt", "params": params })
                .to_string(),
        )
    }

    fn snapshot(&self) -> Box<dyn Codec> {
        Box::new(self.clone())
    }
}

impl Rpc {
    /// Unique across the codecs that write to one process.
    fn next_id(&mut self) -> String {
        self.sent += 1;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        format!("famulen-{nanos}-{}", self.sent)
    }

    fn stand(&mut self, standing: Standing, bodies: &mut Vec<Body>) {
        if self.standing != Some(standing) {
            self.standing = Some(standing);
            bodies.push(Body::Stands { standing });
        }
    }

    fn response(&mut self, id: &Value, line: &Value, bodies: &mut Vec<Body>) {
        let starting = self.starting.remove(&id.to_string());
        let result = &line["result"];
        if let Some(thread) = result["thread"]["id"].as_str() {
            self.thread = Some(thread.to_owned());
            self.cwd = result["cwd"].as_str().map(str::to_owned);
            bodies.push(Body::Started {
                conversation: thread.to_owned(),
            });
            bodies.push(Body::Ready);
            self.stand(Standing::Working, bodies);
        } else if let Some(turn) = result["turn"]["id"].as_str() {
            self.turn = Some(turn.to_owned());
            self.active = result["turn"]["status"] == "inProgress";
        } else if let Some(error) = line.get("error") {
            let why = error["message"].as_str().unwrap_or_default();
            if starting || *id == INIT || *id == START || *id == RESUME {
                bodies.push(Body::TurnEnded {
                    ok: false,
                    text: format!("the turn could not be started: {why}"),
                });
                self.stand(Standing::Idle, bodies);
            } else {
                bodies.push(Body::Warned {
                    what: format!("a request to it was refused: {why}"),
                });
            }
        }
    }

    fn notification(&mut self, method: &str, params: &Value, bodies: &mut Vec<Body>) {
        if let Some(turn) = params["turnId"].as_str() {
            self.turn = Some(turn.to_owned());
        }
        let said = |key: &str| params[key].as_str().unwrap_or_default().to_owned();
        match method {
            "turn/started" => {
                self.turn = params["turn"]["id"].as_str().map(str::to_owned);
                self.active = true;
                self.said.clear();
                self.stand(Standing::Working, bodies);
            }
            "turn/completed" => {
                self.active = false;
                let turn = &params["turn"];
                let (ok, text) = match turn["status"].as_str() {
                    Some("completed") => (true, std::mem::take(&mut self.said)),
                    Some("interrupted") => (false, "interrupted".to_owned()),
                    _ => (
                        false,
                        turn["error"]["message"]
                            .as_str()
                            .unwrap_or("the turn failed")
                            .to_owned(),
                    ),
                };
                self.said.clear();
                bodies.push(Body::TurnEnded { ok, text });
                self.stand(Standing::Idle, bodies);
            }
            "item/started" => self.item(true, &params["item"], bodies),
            "item/completed" => self.item(false, &params["item"], bodies),
            "item/agentMessage/delta" => bodies.push(Body::SaidMore {
                message: said("itemId"),
                text: said("delta"),
            }),
            "item/reasoning/summaryTextDelta" => bodies.push(Body::ThoughtMore {
                message: said("itemId"),
                text: said("delta"),
            }),
            "item/commandExecution/outputDelta" => bodies.push(Body::ToolWorks {
                call: said("itemId"),
                output: said("delta"),
                seconds: None,
            }),
            "item/mcpToolCall/progress" => bodies.push(Body::ToolWorks {
                call: said("itemId"),
                output: said("message"),
                seconds: None,
            }),
            "item/fileChange/patchUpdated" => {
                self.patches
                    .insert(said("itemId"), params["changes"].clone());
            }
            "turn/plan/updated" => bodies.push(Body::Planned {
                steps: steps(&params["plan"]),
            }),
            "thread/tokenUsage/updated" => {
                let total = &params["tokenUsage"]["total"];
                let count = |key: &str| total[key].as_u64().unwrap_or_default();
                let thread = params["threadId"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| self.thread.clone())
                    .unwrap_or_default();
                bodies.push(Body::Used {
                    of: Counted::Message(thread),
                    model: None,
                    input: count("inputTokens"),
                    cached: count("cachedInputTokens"),
                    output: count("outputTokens"),
                });
            }
            "error" => {
                let why = params["error"]["message"].as_str().unwrap_or_default();
                bodies.push(Body::Warned {
                    what: if params["willRetry"] == true {
                        format!("{why} (tried again)")
                    } else {
                        why.to_owned()
                    },
                });
            }
            "serverRequest/resolved" => {
                if self.open.remove(&params["requestId"].to_string()) {
                    bodies.push(Body::Withdrawn {
                        question: params["requestId"].to_string(),
                    });
                }
                if self.open.is_empty() && self.standing == Some(Standing::Waiting) {
                    self.stand(Standing::Working, bodies);
                }
            }
            method if WARNINGS.contains(&method) => bodies.push(Body::Warned {
                what: params["message"]
                    .as_str()
                    .or(params["summary"].as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| params.to_string()),
            }),
            method if QUIET.contains(&method) => {}
            method => bodies.push(Body::Warned {
                what: format!("a line not known here: {method}"),
            }),
        }
    }

    fn item(&mut self, started: bool, item: &Value, bodies: &mut Vec<Body>) {
        let field = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
        let id = field("id");
        match (item["type"].as_str().unwrap_or_default(), started) {
            ("agentMessage", false) => {
                self.said = field("text");
                bodies.push(Body::Said {
                    message: id,
                    text: field("text"),
                });
            }
            ("reasoning", false) => {
                let lines = |key: &str| {
                    item[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let summary = lines("summary");
                let text = if summary.is_empty() {
                    lines("content")
                } else {
                    summary
                };
                if !text.is_empty() {
                    bodies.push(Body::Thought { message: id, text });
                }
            }
            ("commandExecution", true) => bodies.push(Body::ToolCalled {
                call: id,
                tool: "Bash".into(),
                input: json!({ "command": item["command"] }),
            }),
            ("commandExecution", false) => bodies.push(Body::ToolAnswered {
                call: id,
                ok: item["status"] == "completed" && item["exitCode"] == 0,
                output: field("aggregatedOutput"),
            }),
            ("fileChange", true) => {
                self.patches.insert(id.clone(), item["changes"].clone());
                let (tool, input) = match patched(&item["changes"]) {
                    Some((tool, path)) => (tool, json!({ "file_path": path })),
                    None => ("Patch", json!({ "changes": item["changes"] })),
                };
                bodies.push(Body::ToolCalled {
                    call: id,
                    tool: tool.into(),
                    input,
                });
            }
            ("fileChange", false) => {
                self.patches.remove(&id);
                let ok = item["status"] == "completed";
                if ok {
                    for change in item["changes"].as_array().into_iter().flatten() {
                        bodies.push(Body::FileChanged {
                            call: id.clone(),
                            path: change["path"].as_str().unwrap_or_default().to_owned(),
                            diff: diff(change),
                        });
                    }
                }
                bodies.push(Body::ToolAnswered {
                    call: id,
                    ok,
                    output: String::new(),
                });
            }
            ("dynamicToolCall", true) => bodies.push(Body::ToolCalled {
                call: id,
                tool: match item["namespace"].as_str() {
                    Some(server) => format!("mcp__{server}__{}", field("tool")),
                    None => field("tool"),
                },
                input: item["arguments"].clone(),
            }),
            ("dynamicToolCall", false) => bodies.push(Body::ToolAnswered {
                call: id,
                ok: item["success"] == true,
                output: item["contentItems"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|i| i["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            }),
            ("mcpToolCall", true) => bodies.push(Body::ToolCalled {
                call: id,
                tool: format!("mcp__{}__{}", field("server"), field("tool")),
                input: item["arguments"].clone(),
            }),
            ("mcpToolCall", false) => bodies.push(Body::ToolAnswered {
                call: id,
                ok: item["status"] == "completed",
                output: item["error"]["message"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        item["result"]["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|p| p["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    }),
            }),
            ("userMessage" | "plan" | "contextCompaction", _) | (_, true) => {}
            (kind, false) => bodies.push(Body::Warned {
                what: format!("an item not known here: {kind}"),
            }),
        }
    }

    fn request(&mut self, id: &Value, method: &str, params: &Value, bodies: &mut Vec<Body>) {
        let ask = match method {
            "item/commandExecution/requestApproval" => self.command(params),
            "item/fileChange/requestApproval" => {
                match self
                    .patches
                    .get(params["itemId"].as_str().unwrap_or_default())
                    .and_then(patched)
                {
                    Some((tool, path)) => Ask::Tool {
                        by: By::Itself,
                        tool: tool.into(),
                        input: json!({ "file_path": path }),
                        means: Means::Use,
                    },
                    None => Ask::Unknown {
                        what: "a patch of more than one file, or one that moves it".into(),
                    },
                }
            }
            "item/tool/call" => {
                let tool = params["tool"].as_str().unwrap_or_default();
                let arguments = &params["arguments"];
                match params["namespace"].as_str() {
                    Some(server) => Ask::Server {
                        server: server.to_owned(),
                        message: json!({
                            "jsonrpc": "2.0",
                            "id": params["callId"],
                            "method": "tools/call",
                            "params": { "name": tool, "arguments": arguments },
                        }),
                    },
                    None if tool == ASK_USER => Ask::Tool {
                        by: By::Itself,
                        tool: ASK_USER.into(),
                        input: arguments.clone(),
                        means: Means::Choose {
                            choices: choices(arguments),
                        },
                    },
                    None => Ask::Unknown {
                        what: format!("the tool {tool}"),
                    },
                }
            }
            method => Ask::Unknown {
                what: method.to_owned(),
            },
        };
        match &ask {
            Ask::Tool { .. } => self.stand(Standing::Waiting, bodies),
            Ask::Unknown { what } => bodies.push(Body::Warned {
                what: format!("it asks what is not known here: {what}"),
            }),
            Ask::Server { .. } => {}
        }
        let id = id.to_string();
        self.open.insert(id.clone());
        bodies.push(Body::Asked {
            question: Question { id, ask },
        });
    }

    /// A command is judged as the shell command it is where it runs. One that
    /// asks for more than its sandbox gives is not known here.
    fn command(&self, params: &Value) -> Ask {
        let Some(command) = params["command"].as_str() else {
            return Ask::Unknown {
                what: "a command it does not name".into(),
            };
        };
        if !params["networkApprovalContext"].is_null() || !params["additionalPermissions"].is_null()
        {
            return Ask::Unknown {
                what: format!("a command that asks for more than its sandbox: {command}"),
            };
        }
        let command = match params["cwd"].as_str() {
            Some(cwd) if self.cwd.as_deref() != Some(cwd) => {
                format!("cd '{}' && {command}", cwd.replace('\'', r"'\''"))
            }
            _ => command.to_owned(),
        };
        Ask::Tool {
            by: By::Itself,
            tool: "Bash".into(),
            input: json!({ "command": command }),
            means: Means::Use,
        }
    }
}

/// The tool a patch is asked about as, and the file it changes: only a
/// patch of one file that stays where it is is.
fn patched(changes: &Value) -> Option<(&'static str, String)> {
    let [change] = changes.as_array()?.as_slice() else {
        return None;
    };
    let kind = &change["kind"];
    if !kind["move_path"].is_null() {
        return None;
    }
    let tool = match kind["type"].as_str()? {
        "update" => "Edit",
        "add" | "delete" => "Write",
        _ => return None,
    };
    Some((tool, change["path"].as_str()?.to_owned()))
}

/// An added or deleted file comes as its whole text; an update as a diff.
fn diff(change: &Value) -> String {
    let text = change["diff"].as_str().unwrap_or_default();
    let whole = |sign: char, header: String| {
        let mut diff = header;
        for line in text.lines() {
            diff.push(sign);
            diff.push_str(line);
            diff.push('\n');
        }
        diff
    };
    let lines = text.lines().count();
    match change["kind"]["type"].as_str() {
        Some("add") => whole('+', format!("@@ -0,0 +1,{lines} @@\n")),
        Some("delete") => whole('-', format!("@@ -1,{lines} +0,0 @@\n")),
        _ => text
            .lines()
            .skip_while(|l| l.starts_with("--- ") || l.starts_with("+++ "))
            .map(|l| format!("{l}\n"))
            .collect(),
    }
}

fn steps(plan: &Value) -> Vec<PlanStep> {
    plan.as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(at, step)| PlanStep {
            id: at.to_string(),
            title: step["step"].as_str().unwrap_or_default().to_owned(),
            status: match step["status"].as_str().unwrap_or_default() {
                "inProgress" => "in_progress".to_owned(),
                status => status.to_owned(),
            },
            weight: 1.0,
            ..PlanStep::default()
        })
        .collect()
}

#[cfg(test)]
mod tests;
