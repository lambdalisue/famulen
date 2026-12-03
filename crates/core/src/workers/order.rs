//! What a delegated task orders.

use std::path::Path;

use anyhow::Context as _;
use famulen_notebook::records::{flag, record_of};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::hub;
use crate::notebook::link_target;
use crate::permissions::split_tool;
use crate::records::{Field, Record, SectionContent, sections};

/// The built-in tools a worker may be handed. Any other may start agents,
/// outlive the run or reach what is not looked at here.
pub const HANDABLE: &[&str] = &[
    "Read",
    "Write",
    "Edit",
    "MultiEdit",
    "NotebookEdit",
    "Grep",
    "Glob",
    "LS",
    "Bash",
    "WebSearch",
    "WebFetch",
    "TodoWrite",
];

/// The built-in tool a worker that is to have none of its own is handed:
/// one that reaches nothing but the agent's own list of steps.
pub const NOTHING_BUILT_IN: &str = "TodoWrite";

/// Whether a tool may be handed to a worker: a built-in of [`HANDABLE`], or a
/// connection's, by a well-formed name, that is not Famulen's own.
pub fn may_hand(tool: &str) -> bool {
    let word = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    };
    match split_tool(tool) {
        Some((connection, name)) => {
            connection != hub::SERVER_NAME && word(connection) && word(name)
        }
        None => HANDABLE.contains(&tool),
    }
}

/// The section of a task that says how it is delegated.
pub const DELEGATION: &str = "Delegation";

/// How much of the notebook a run reads, each level with what is below it.
/// No level writes it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reading {
    /// Nothing.
    None,
    /// What the request quotes of it, and no more.
    Excerpt,
    /// The files the order names.
    #[default]
    Named,
    /// Besides, the records of the kinds the order names, found by search.
    Search,
    /// Besides, proposing what the secretary may write.
    Propose,
}

impl Reading {
    const ALL: [Reading; 5] = [
        Reading::None,
        Reading::Excerpt,
        Reading::Named,
        Reading::Search,
        Reading::Propose,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Reading::None => "none",
            Reading::Excerpt => "excerpt",
            Reading::Named => "named",
            Reading::Search => "search",
            Reading::Propose => "propose",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Reading::ALL.into_iter().find(|r| r.as_str() == text)
    }

    fn is_default(&self) -> bool {
        *self == Reading::default()
    }
}

/// What runs a delegated task.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Runner {
    /// A session in the owner's Adroit.
    #[default]
    Adroit,
    /// The agent the work's model runs on, started by Famulen itself, in a
    /// jj workspace of its own when it has one.
    Direct,
}

impl Runner {
    pub fn as_str(self) -> &'static str {
        match self {
            Runner::Adroit => "adroit",
            Runner::Direct => "direct",
        }
    }

    /// Whether Famulen runs the agent itself, under an executor.
    pub fn runs_here(self) -> bool {
        self == Runner::Direct
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Runner::Adroit, Runner::Direct]
            .into_iter()
            .find(|r| r.as_str() == text)
    }

    /// The name the owner reads.
    pub fn label(self) -> &'static str {
        match self {
            Runner::Adroit => "Adroit",
            Runner::Direct => "直接",
        }
    }
}

/// The permissions of work that reads and changes nothing. Run directly, it
/// has no workspace.
pub const READ_ONLY: &str = "read_only";

/// A delegated task as a run takes it: kept with the run, so that what the
/// owner approved is what is started.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Order {
    pub code: String,
    pub title: String,
    pub workgroup: String,
    /// Every workgroup the task is in.
    pub workgroups: Vec<String>,
    /// The workgroups its connections must be in to be used without asking,
    /// each of them; none when it is not known who delegated it, and then
    /// every connection is asked about. Decided when a run is made.
    #[serde(default)]
    pub scopes: Vec<String>,
    pub runner: Runner,
    /// The request: the task's notes.
    pub request: String,
    pub connection: String,
    pub directory: String,
    pub worktree: bool,
    pub base: String,
    pub agent: String,
    pub model: String,
    pub permissions: String,
    pub tools: Vec<String>,
    pub files: Vec<String>,
    /// Whether a call that needs the owner's approval waits for it instead
    /// of being refused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wait: bool,
    #[serde(default, skip_serializing_if = "Reading::is_default")]
    pub notebook: Reading,
    /// The kinds of record it may search.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub search: Vec<String>,
    /// The owner's steps that finish it. Decided when a run is made.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub finish: String,
}

fn sha_of(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Order {
    /// What `task` says it orders as it is written, unchecked; and whether it
    /// was delegated to the agent there was before.
    fn as_written(task: &Record, code: &str) -> anyhow::Result<(Self, bool)> {
        let section = sections(task)
            .into_iter()
            .find(|s| s.name.eq_ignore_ascii_case(DELEGATION))
            .unwrap_or_default();
        let field = |name: &str| {
            section
                .fields
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(name))
        };
        let text = |name: &str| {
            field(name)
                .map(|f| f.value.trim().to_owned())
                .unwrap_or_default()
        };
        let list = |name: &str| -> Vec<String> {
            field(name)
                .map(|f| f.values.clone())
                .unwrap_or_default()
                .into_iter()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .collect()
        };
        // A task delegated to the agent there was before runs directly.
        let (runner, legacy) = match text("Runner").as_str() {
            "agent" => (Runner::Direct, true),
            named => (
                Runner::parse(named).context("its Delegation names no Runner: adroit or direct")?,
                false,
            ),
        };
        let order = Self {
            code: code.to_owned(),
            title: task.title(),
            workgroup: task
                .workgroups()
                .first()
                .cloned()
                .unwrap_or_else(|| crate::workgroups::ALL.to_owned()),
            workgroups: task.workgroups(),
            scopes: Vec::new(),
            runner,
            request: task.notes().trim().to_owned(),
            connection: text("Connection"),
            directory: text("Directory"),
            worktree: flag(&text("Worktree")).unwrap_or(false),
            base: text("Base"),
            agent: text("Agent"),
            model: text("Agent model"),
            permissions: text("Permissions"),
            tools: list("Tools"),
            files: list("Files").iter().map(|f| file_of(f)).collect(),
            wait: flag(&text("Wait")).unwrap_or(false),
            notebook: match text("Notebook").as_str() {
                "" => Reading::default(),
                level => Reading::parse(level)
                    .context("its Notebook is none, excerpt, named, search or propose")?,
            },
            search: list("Search"),
            finish: String::new(),
        };
        Ok((order, legacy))
    }

    /// What `task` orders, or why it cannot be run as it is written.
    pub fn of(task: &Record, code: &str) -> anyhow::Result<Self> {
        let (order, legacy) = Self::as_written(task, code)?;
        let order = if legacy {
            order.run_as_the_agent_ran()
        } else {
            order
        };
        order.check()?;
        Ok(order)
    }

    /// What `task` orders as it is written, the agent there was before read
    /// as it ran, whether or not it could be run so.
    pub fn as_ordered(task: &Record) -> anyhow::Result<Self> {
        let (order, legacy) = Self::as_written(task, "")?;
        Ok(if legacy {
            order.run_as_the_agent_ran()
        } else {
            order
        })
    }

    /// What told the order of a task delegated to the agent there was before
    /// from another, when it was delegated; none for any other task.
    pub fn agent_digest(task: &Record) -> anyhow::Result<Option<String>> {
        let (order, legacy) = Self::as_written(task, "")?;
        if !legacy {
            return Ok(None);
        }
        // Kept as it was kept then, the runner named as it was named.
        let written = order.digested()?.replacen(
            &format!("\"runner\":\"{}\"", Runner::Direct.as_str()),
            "\"runner\":\"agent\"",
            1,
        );
        Ok(Some(sha_of(written.as_bytes())))
    }

    /// An order as a run keeps it.
    pub fn kept(text: &str) -> serde_json::Result<Self> {
        let mut kept: serde_json::Value = serde_json::from_str(text)?;
        let legacy = kept["runner"] == "agent";
        if legacy {
            kept["runner"] = Runner::Direct.as_str().into();
        }
        let order: Self = serde_json::from_value(kept)?;
        Ok(if legacy {
            order.run_as_the_agent_ran()
        } else {
            order
        })
    }

    /// An order for the agent there was before, run directly as that agent
    /// ran: without a workspace, reading its directory, and with no tool it
    /// was not handed.
    fn run_as_the_agent_ran(self) -> Self {
        // Naming none would hand it every built-in tool.
        let tools = if self.tools.is_empty() {
            vec![NOTHING_BUILT_IN.to_owned()]
        } else {
            self.tools
        };
        // The agent ran on the model assigned to the worker and ignored what
        // only Adroit uses; kept, those would refuse a run that ran before.
        Self {
            runner: Runner::Direct,
            worktree: false,
            permissions: READ_ONLY.to_owned(),
            tools,
            connection: String::new(),
            agent: String::new(),
            model: String::new(),
            ..self
        }
    }

    /// Whether Adroit is asked for a worktree of its own.
    pub fn in_adroit_worktree(&self) -> bool {
        self.runner == Runner::Adroit && self.worktree
    }

    /// Whether it reads and changes nothing.
    pub fn reads_only(&self) -> bool {
        self.permissions == READ_ONLY
    }

    /// What tells this order from another: all that is done, and where.
    pub fn digest(&self) -> anyhow::Result<String> {
        Ok(sha_of(self.digested()?.as_bytes()))
    }

    /// What of it is told apart, as it is digested.
    fn digested(&self) -> anyhow::Result<String> {
        let same = Self {
            code: String::new(),
            title: String::new(),
            scopes: Vec::new(),
            finish: String::new(),
            ..self.clone()
        };
        Ok(serde_json::to_string(&same)?)
    }

    /// The section of a task that orders this.
    pub fn section(&self) -> SectionContent {
        let worktree = if self.worktree { "yes" } else { "" };
        let wait = if self.wait { "yes" } else { "" };
        let notebook = if self.notebook.is_default() {
            ""
        } else {
            self.notebook.as_str()
        };
        let mut fields: Vec<Field> = [
            ("Runner", self.runner.as_str()),
            ("Connection", &self.connection),
            ("Directory", &self.directory),
            ("Worktree", worktree),
            ("Base", &self.base),
            ("Agent", &self.agent),
            ("Agent model", &self.model),
            ("Permissions", &self.permissions),
            ("Wait", wait),
            ("Notebook", notebook),
        ]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| Field::new(name, value))
        .collect();
        for (name, values) in [
            ("Tools", &self.tools),
            ("Files", &self.files),
            ("Search", &self.search),
        ] {
            if !values.is_empty() {
                fields.push(Field {
                    name: name.to_owned(),
                    value: String::new(),
                    values: values.clone(),
                });
            }
        }
        SectionContent {
            name: DELEGATION.to_owned(),
            fields,
            items: Vec::new(),
        }
    }

    /// Refuse what could not be run.
    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.request.is_empty(),
            "its notes hold no request to hand over"
        );
        anyhow::ensure!(
            self.directory.is_empty() || Path::new(&self.directory).is_absolute(),
            "Directory is an absolute path, not {}",
            self.directory
        );
        anyhow::ensure!(
            !self.wait || self.runner.runs_here(),
            "Wait is for work Famulen runs itself"
        );
        anyhow::ensure!(
            self.runner.runs_here() || (self.notebook.is_default() && self.search.is_empty()),
            "Notebook and Search are for work Famulen runs itself"
        );
        anyhow::ensure!(
            self.files.is_empty() || !self.runner.runs_here() || self.notebook >= Reading::Named,
            "Files are for a Notebook of named or more"
        );
        anyhow::ensure!(
            self.search.is_empty() || self.notebook >= Reading::Search,
            "Search is for a Notebook of search or propose"
        );
        anyhow::ensure!(
            self.notebook != Reading::Search || !self.search.is_empty(),
            "a Notebook of search needs Search, the kinds of record"
        );
        for kind in &self.search {
            anyhow::ensure!(
                kind.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
                "{kind:?} is not a kind of record"
            );
        }
        match self.runner {
            Runner::Adroit => anyhow::ensure!(
                !self.directory.is_empty(),
                "a task for Adroit needs a Directory"
            ),
            Runner::Direct => {
                anyhow::ensure!(
                    !self.worktree || !self.directory.is_empty(),
                    "a workspace is made in the checkout of jj that holds the Directory, and no Directory is named"
                );
                anyhow::ensure!(
                    !(self.worktree && self.reads_only()),
                    "work that reads only is given no workspace"
                );
                anyhow::ensure!(
                    matches!(self.permissions.as_str(), "" | "default" | READ_ONLY),
                    "Permissions is default or read_only, not {}",
                    self.permissions
                );
                anyhow::ensure!(
                    self.agent.is_empty() || self.agent == "claude",
                    "only Claude runs directly, not {}",
                    self.agent
                );
                for (field, set) in [
                    ("Connection", !self.connection.is_empty()),
                    ("Agent model", !self.model.is_empty()),
                ] {
                    anyhow::ensure!(!set, "{field} is for Adroit, not for work run directly");
                }
                self.check_tools()?;
            }
        }
        Ok(())
    }

    fn check_tools(&self) -> anyhow::Result<()> {
        for tool in &self.tools {
            anyhow::ensure!(
                may_hand(tool),
                "{tool:?} is never handed to a worker; it may have {}, and a connection's tools as mcp__<connection>__<tool>",
                HANDABLE.join(", ")
            );
        }
        Ok(())
    }
}

/// The path in the notebook a file handed over is written as: a path, or a
/// wiki link to a record or a memory.
pub(super) fn file_of(text: &str) -> String {
    if !text.starts_with("[[") {
        return text.to_owned();
    }
    let target = link_target(text);
    match record_of(target) {
        Some((kind, id)) => format!("records/{kind}/{id}.md"),
        None => format!("{target}.md"),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::notebook::Writer;
    use crate::paths::at;
    use crate::records::{MEMOS, Patch, Records, TASKS};

    /// A delegated task's patch, its `Delegation` as given.
    pub(in crate::workers) fn delegated(title: &str, fields: &[(&str, &str)]) -> Patch {
        Patch {
            notes: Some("Do it.".into()),
            sections: vec![SectionContent {
                name: DELEGATION.into(),
                fields: fields.iter().map(|(n, v)| Field::new(n, *v)).collect(),
                items: Vec::new(),
            }],
            ..Patch::titled(title)
        }
        .with("Assignee", super::super::WORKER)
    }

    fn order(records: &Records, patch: Patch) -> anyhow::Result<Order> {
        let t = records.add(Writer::Secretary, TASKS, patch).unwrap();
        Order::of(&t, "task-1")
    }

    #[test]
    fn an_order_is_read_from_the_task_as_it_is_written() {
        let (_tmp, r) = crate::records::testing::records("order-read");
        let got = order(
            &r,
            delegated(
                "直す",
                &[
                    ("Runner", "adroit"),
                    ("Directory", &at("/src/api")),
                    ("Worktree", "yes"),
                    ("Agent", "codex"),
                ],
            ),
        )
        .unwrap();
        assert_eq!(got.runner, Runner::Adroit);
        assert_eq!(
            (got.directory.as_str(), got.worktree, got.agent.as_str()),
            (at("/src/api").as_str(), true, "codex")
        );
        assert_eq!(got.request, "Do it.");

        let memo = r.add(Writer::Owner, MEMOS, Patch::titled("メモ")).unwrap();
        let files = format!("memory/long/semantic/a.md, {}", memo.link());
        let got = order(
            &r,
            delegated(
                "調べる",
                &[
                    ("Runner", "direct"),
                    ("Tools", "Read, mcp__mail__search_threads"),
                    ("Files", &files),
                ],
            ),
        )
        .unwrap();
        assert_eq!(got.tools, ["Read", "mcp__mail__search_threads"]);
        assert_eq!(
            got.files,
            [
                "memory/long/semantic/a.md".to_owned(),
                format!("records/memos/{}.md", memo.id)
            ]
        );
    }

    #[test]
    fn what_is_ordered_reads_back_from_the_section_it_is_written_in() {
        let (_tmp, r) = crate::records::testing::records("order-written");
        let wanted = Order {
            code: "task-1".into(),
            title: "直す".into(),
            workgroup: crate::workgroups::ALL.into(),
            runner: Runner::Direct,
            request: "Do it.".into(),
            directory: at("/src"),
            tools: vec!["Read".into(), "mcp__mail__search".into()],
            files: vec!["memory/core.md".into()],
            wait: true,
            notebook: Reading::Propose,
            search: vec!["tasks".into(), "memos".into()],
            ..Order::default()
        };
        let mut patch = delegated("直す", &[]);
        patch.sections = vec![wanted.section()];
        assert_eq!(order(&r, patch).unwrap(), wanted);
    }

    #[test]
    fn work_run_directly_is_handed_connections_and_the_named_notebook() {
        let (_tmp, r) = crate::records::testing::records("order-direct");
        let src = at("/src");
        let got = order(
            &r,
            delegated(
                "直す",
                &[
                    ("Runner", "direct"),
                    ("Directory", &src),
                    ("Tools", "mcp__mail__search"),
                    ("Files", "memory/core.md"),
                ],
            ),
        )
        .unwrap();
        assert_eq!(got.tools, ["mcp__mail__search"]);
        assert_eq!(got.files, ["memory/core.md"]);
        assert_eq!(got.notebook, Reading::Named, "named unless it says");
    }

    #[test]
    fn a_run_kept_for_the_agent_there_was_before_runs_directly_with_what_it_was_handed() {
        let kept = |runner: &str, tools: &[&str]| {
            let mut order = serde_json::to_value(Order {
                tools: tools.iter().map(|t| (*t).to_owned()).collect(),
                ..Order::default()
            })
            .unwrap();
            order["runner"] = runner.into();
            Order::kept(&order.to_string()).unwrap()
        };
        let got = kept("agent", &["mcp__mail__search"]);
        assert_eq!(
            (got.runner, got.permissions.as_str(), got.tools),
            (
                Runner::Direct,
                READ_ONLY,
                vec!["mcp__mail__search".to_owned()]
            ),
            "it reads only, and is handed what it was handed"
        );
        assert_eq!(
            kept("agent", &[]).tools,
            [NOTHING_BUILT_IN],
            "one handed nothing is handed none of the built-in tools"
        );
        assert_eq!(kept("direct", &[]).permissions, "");
    }

    #[test]
    fn a_task_delegated_to_the_agent_there_was_before_reads_its_directory_and_writes_nothing() {
        let (tmp, r) = crate::records::testing::records("order-agent-directory");
        let src = at("/src");
        let fields = [
            ("Runner", "direct"),
            ("Directory", src.as_str()),
            ("Worktree", "yes"),
            ("Tools", "Read"),
        ];
        let task = r
            .add(Writer::Secretary, TASKS, delegated("調べる", &fields))
            .unwrap();
        // Written before the agent was done away with.
        let path = tmp.path().join(format!("records/tasks/{}.md", task.id));
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("Runner: direct", "Runner: agent")).unwrap();
        let got = Order::of(&r.need(TASKS, &task.id).unwrap(), "task-1").unwrap();
        assert_eq!(
            (
                got.runner,
                got.directory.as_str(),
                got.worktree,
                got.reads_only()
            ),
            (Runner::Direct, src.as_str(), false, true),
            "it reads the directory it was told of, in no workspace of its own"
        );
        assert_eq!(got.tools, ["Read"]);
    }

    #[test]
    fn a_worktree_turned_off_reads_as_one_left_out() {
        let (_tmp, r) = crate::records::testing::records("order-worktree");
        let fields = |worktree| {
            [
                ("Runner", "direct"),
                ("Directory", "/src"),
                ("Worktree", worktree),
            ]
        };
        let off = order(&r, delegated("x", &fields("no"))).unwrap();
        let unsaid = order(&r, delegated("x", &fields(""))).unwrap();
        assert!(!off.worktree);
        assert_eq!(off.digest().unwrap(), unsaid.digest().unwrap());
        let written = serde_json::to_string(&off).unwrap();
        assert!(written.contains("\"worktree\":false"), "{written}");
    }

    #[test]
    fn an_order_that_says_nothing_of_the_notebook_keeps_its_digest() {
        let written = serde_json::to_string(&Order::default()).unwrap();
        assert!(!written.contains("notebook") && !written.contains("search"));
    }

    #[test]
    fn a_task_that_does_not_say_how_it_is_delegated_orders_nothing() {
        let (_tmp, r) = crate::records::testing::records("order-refused");
        for (fields, why) in [
            (&[][..], "no Runner"),
            (&[("Runner", "adroit")][..], "needs a Directory"),
            (
                &[("Runner", "adroit"), ("Directory", "src")][..],
                "an absolute path",
            ),
            (
                &[("Runner", "direct"), ("Tools", "mcp__famulen__save_record")][..],
                "never handed",
            ),
            (
                &[("Runner", "direct"), ("Tools", "Read, Task")][..],
                "never handed",
            ),
            (
                &[("Runner", "direct"), ("Tools", "default")][..],
                "never handed",
            ),
            (
                &[("Runner", "direct"), ("Tools", "Read Bash")][..],
                "never handed",
            ),
            (
                &[("Runner", "direct"), ("Tools", "mcp__mail__a b")][..],
                "never handed",
            ),
            (
                &[("Runner", "direct"), ("Worktree", "yes")][..],
                "no Directory is named",
            ),
            (
                &[
                    ("Runner", "direct"),
                    ("Directory", "/src"),
                    ("Worktree", "yes"),
                    ("Permissions", "read_only"),
                ][..],
                "given no workspace",
            ),
            (
                &[("Runner", "adroit"), ("Directory", "/src"), ("Wait", "yes")][..],
                "runs itself",
            ),
            (
                &[
                    ("Runner", "direct"),
                    ("Directory", "/src"),
                    ("Agent", "codex"),
                ][..],
                "only Claude",
            ),
            (
                &[
                    ("Runner", "adroit"),
                    ("Directory", "/src"),
                    ("Notebook", "none"),
                ][..],
                "runs itself",
            ),
            (
                &[
                    ("Runner", "direct"),
                    ("Notebook", "excerpt"),
                    ("Files", "memory/core.md"),
                ][..],
                "named",
            ),
            (
                &[("Runner", "direct"), ("Notebook", "search")][..],
                "needs Search",
            ),
            (
                &[("Runner", "direct"), ("Search", "tasks")][..],
                "search or propose",
            ),
            (
                &[
                    ("Runner", "direct"),
                    ("Notebook", "search"),
                    ("Search", "../memory"),
                ][..],
                "kind of record",
            ),
        ] {
            let error = order(&r, delegated("x", fields)).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
        let mut empty = delegated("x", &[("Runner", "direct")]);
        empty.notes = None;
        assert!(order(&r, empty).is_err(), "a request is needed");
    }
}
