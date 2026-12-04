use std::collections::BTreeMap;

use chrono::Utc;
use chrono_tz::Tz;
use futures_util::FutureExt;
use rusqlite::params;
use serde_json::json;

use super::marking;
use super::sources::{Looks, is_slack};
use super::*;
use crate::approvals::Answer;
use crate::connections::Connection;
use crate::notebook::testing::TempDir;
use crate::slack::fake::FakeSlack;

const PUBLIC: &str = "C1";
const PRIVATE: &str = "G1";
const OTHER_PRIVATE: &str = "G2";
const SHARED: &str = "C2";
const OWNERS_DM: &str = "DM-U1";

/// Answers as told, whatever is read.
struct Told(anyhow::Result<Reading, String>);

impl Reader for Told {
    fn read<'a>(&'a self, _: &'a Saying) -> BoxFuture<'a, anyhow::Result<Reading>> {
        let told = self.0.clone().map_err(anyhow::Error::msg);
        async move { told }.boxed()
    }
}

struct World {
    store: Store,
    slack: &'static FakeSlack,
    permissions: Permissions,
    approvals: Approvals<&'static FakeSlack>,
    reader: Arc<dyn Reader>,
    memory: std::path::PathBuf,
    tz: Tz,
    _dir: TempDir,
}

fn room(name: &str, private: bool) -> Room {
    Room {
        name: name.into(),
        private: Some(private),
        ..Room::default()
    }
}

impl World {
    fn new(source: Source) -> Self {
        Self::reading(source, Ok(Reading::default()))
    }

    fn reading(source: Source, reading: anyhow::Result<Reading, String>) -> Self {
        let dir = TempDir::new("disclosure");
        let memory = dir.path().join("memory");
        std::fs::create_dir_all(memory.join("long")).unwrap();
        std::fs::create_dir_all(memory.join("episodic")).unwrap();
        let slack: &'static FakeSlack = Box::leak(Box::default());
        *slack.rooms.lock().unwrap() = vec![
            (PUBLIC.into(), room("general", false)),
            (PRIVATE.into(), room("secret", true)),
            (OTHER_PRIVATE.into(), room("other", true)),
            (
                SHARED.into(),
                Room {
                    shared: true,
                    ..room("with", false)
                },
            ),
        ];
        let store = Store::open_in_memory().unwrap();
        let permissions = Permissions::new(
            store.clone(),
            crate::permissions::test_gateway(
                famulen_gateway::store::Store::open_in_memory().unwrap(),
            ),
        );
        let clients = SlackClients::new([("w1".to_owned(), slack)], "w1").unwrap();
        let owners = BTreeMap::from([("w1".to_owned(), "U1".to_owned())]);
        let approvals = Approvals::new(Some(clients), store.clone(), permissions.clone(), owners);
        let world = Self {
            store,
            slack,
            permissions,
            approvals,
            reader: Arc::new(Told(reading)),
            memory,
            tz: Tz::UTC,
            _dir: dir,
        };
        world.turn(source, "x");
        world
    }

    fn turn(&self, source: Source, text: &str) -> i64 {
        self.store.end_turn().unwrap();
        let sender = match source {
            Source::Slack { .. } | Source::Console { .. } | Source::Approval { .. } => {
                Sender::Owner
            }
            _ => Sender::System,
        };
        let input = Input {
            sender,
            source,
            text: text.into(),
        };
        let id = self.store.enqueue(&input).unwrap().unwrap();
        self.store.start_turn(id, "all").unwrap();
        id
    }

    fn running(&self) -> i64 {
        self.store.running().unwrap().unwrap().input
    }

    fn input(&self, id: i64) -> Input {
        self.store.get(id).unwrap().unwrap().input
    }

    fn add_run(&self, run: i64, task: &str, spec: &str) {
        self.store
            .conn()
            .execute(
                "INSERT INTO worker_runs (id, task, runner, state, attempt, spec, created_at)
                 VALUES (?1, ?2, 'agent', 'ended', 1, ?3, 0)",
                params![run, task, spec],
            )
            .unwrap();
    }

    fn gate(&self) -> Gate<'_, &'static FakeSlack> {
        Gate {
            store: &self.store,
            memory_dir: &self.memory,
            permissions: &self.permissions,
            approvals: &self.approvals,
            reader: Some(&self.reader),
            tz: self.tz,
        }
    }

    fn read_party(&self, code: &str) {
        let answer = json!({ "kind": "parties", "code": code, "title": "A" }).to_string();
        let taints = of_own(&self.memory, "get_record", &json!({}), &answer);
        assert!(!taints.is_empty());
        note(&self.store, taints).unwrap();
    }

    async fn read_channel(&self, channel: &str) {
        let room = self.approvals.room("w1", channel).await;
        note(&self.store, vec![of_room("w1", "", channel, &room)]).unwrap();
    }

    async fn asks(&self, channel: &str) -> Option<Asking> {
        self.asks_of(channel, "本文").await
    }

    async fn asks_of(&self, channel: &str, text: &str) -> Option<Asking> {
        let input = said(channel, text);
        self.gate().asks("w1", channel, text, &input).await
    }

    /// Hold a saying the way the session does.
    async fn held(&self, channel: &str, text: &str) -> i64 {
        let asking = self.asks_of(channel, text).await.unwrap();
        self.hold(asking, &said(channel, text)).await
    }

    /// Hold a call that was asked about.
    async fn hold(&self, asking: Asking, input: &Value) -> i64 {
        let bound = crate::permissions::Bound {
            ask: Some(asking.why.clone()),
            waive: false,
        };
        self.permissions
            .set_scoped(
                "owner",
                "conn:famulen",
                "send_slack",
                Some(crate::permissions::Permission::Allow),
            )
            .unwrap();
        let decision = self
            .permissions
            .decide_bound(
                crate::permissions::Caller::Secretary,
                "mcp__famulen__send_slack",
                input,
                bound,
            )
            .await
            .unwrap();
        let crate::permissions::Decision::Held(id) = decision else {
            panic!("{decision:?}");
        };
        asking.held(&self.store, id);
        let ticket = self.permissions.gateway().ticket(id).unwrap().unwrap();
        self.approvals.present(&ticket).await.unwrap();
        id
    }

    fn after(&self, request: i64) {
        self.turn(
            Source::Approval {
                id: request,
                user: "U1".into(),
            },
            "approved",
        );
    }
}

fn said(channel: &str, text: &str) -> Value {
    json!({ "workspace": "w1", "channel": channel, "text": text })
}

fn console() -> Source {
    console_at(1)
}

fn console_at(message: i64) -> Source {
    Source::Console {
        message,
        workgroup: "all".into(),
        view: String::new(),
        selection: None,
        reply_to: None,
        attached: Vec::new(),
    }
}

fn slack_in(channel: &str) -> Source {
    Source::Slack {
        workspace: "w1".into(),
        channel: channel.into(),
        ts: "1.0".into(),
        thread_ts: None,
        user: "U1".into(),
        unmentioned: false,
        others_before: false,
        attached: Vec::new(),
    }
}

fn discloses() -> Reading {
    Reading {
        discloses: Some("人の評価".into()),
        allowed_by: None,
    }
}

#[tokio::test]
async fn what_a_turn_read_of_people_is_asked_about_before_it_is_said_in_public() {
    let world = World::new(slack_in(PUBLIC));
    world.read_party("party-aaaaaa");
    let asking = world.asks(PUBLIC).await.unwrap();
    for part in [
        "公開のチャンネル #general",
        "漏れうるもの：人に関わる記録や記憶（A）",
    ] {
        assert!(asking.why.contains(part), "{}", asking.why);
    }
    assert!(reason_of(&asking.why).is_some());
}

#[tokio::test]
async fn an_ordinary_answer_is_not_asked_about() {
    assert_eq!(World::new(slack_in(PUBLIC)).asks(PUBLIC).await, None);
}

#[tokio::test]
async fn the_owners_dm_is_never_asked_about() {
    let world = World::reading(console(), Ok(discloses()));
    world.read_party("party-aaaaaa");
    assert_eq!(world.asks(OWNERS_DM).await, None);
    let main = world.gate().asks("", OWNERS_DM, "x", &Value::Null).await;
    assert_eq!(main, None);
}

#[tokio::test]
async fn what_was_said_in_a_private_channel_may_go_back_there_and_nowhere_else() {
    let world = World::new(console());
    world.read_channel(PRIVATE).await;
    assert_eq!(world.asks(PRIVATE).await, None);
    for wider in [PUBLIC, OTHER_PRIVATE] {
        let why = world.asks(wider).await.unwrap().why;
        assert!(why.contains("#secret"), "{why}");
    }
}

#[tokio::test]
async fn what_the_owner_asks_in_a_private_channel_is_of_that_channel() {
    let world = World::new(slack_in(PRIVATE));
    assert_eq!(world.asks(PRIVATE).await, None);
    assert!(world.asks(PUBLIC).await.is_some());
}

#[tokio::test]
async fn what_was_said_in_public_is_not_confidential() {
    let world = World::new(slack_in(PUBLIC));
    world.read_channel(PUBLIC).await;
    assert_eq!(world.asks(OTHER_PRIVATE).await, None);
}

#[tokio::test]
async fn a_place_slack_tells_nothing_of_is_taken_for_public() {
    let world = World::new(console());
    world.read_party("party-aaaaaa");
    for unknown in ["C9", "D9", "#general", "U2"] {
        let why = world.asks(unknown).await.unwrap().why;
        assert!(why.contains("公開として扱う"), "{why}");
    }
}

#[tokio::test]
async fn an_approval_lets_it_be_said_and_what_goes_on_there_is_not_asked_again() {
    let world = World::new(slack_in(PUBLIC));
    world.read_party("party-aaaaaa");
    let id = world.held(PUBLIC, "本文").await;
    assert!(
        world.asks_of(PUBLIC, "続き").await.is_some(),
        "not answered yet"
    );
    world
        .approvals
        .answer_by_id(id, Answer::Approve)
        .await
        .unwrap()
        .unwrap();
    world.after(id);

    // The approved words use up what the owner's answer gave.
    let asking = world.asks(PUBLIC).await.unwrap();
    let bound = crate::permissions::Bound {
        ask: Some(asking.why),
        waive: false,
    };
    let caller = crate::permissions::Caller::Secretary;
    let tool = "mcp__famulen__send_slack";
    let decision = world
        .permissions
        .decide_bound(caller, tool, &said(PUBLIC, "本文"), bound)
        .await
        .unwrap();
    assert_eq!(decision, crate::permissions::Decision::Allow);

    assert_eq!(world.asks_of(PUBLIC, "続き").await, None);
    assert!(world.asks_of(OTHER_PRIVATE, "続き").await.is_some());
    world.read_party("party-bbbbbb");
    assert!(world.asks_of(PUBLIC, "続き").await.is_some());
}

#[tokio::test]
async fn a_rejection_lets_nothing_be_said() {
    let world = World::new(slack_in(PUBLIC));
    world.read_party("party-aaaaaa");
    let id = world.held(PUBLIC, "本文").await;
    world
        .approvals
        .answer_by_id(id, Answer::Reject)
        .await
        .unwrap();
    world.after(id);
    assert!(world.asks(PUBLIC).await.is_some());
    assert!(world.asks_of(PUBLIC, "言い換え").await.is_some());
}

#[tokio::test]
async fn a_request_is_never_allowed_from_now_on_and_is_kept_to_the_dm() {
    let world = World::new(slack_in(PUBLIC));
    world.read_party("party-aaaaaa");
    let id = world.held(PUBLIC, "本文").await;
    let ticket = world.permissions.gateway().ticket(id).unwrap().unwrap();
    assert!(crate::approvals::may_show_secret(&ticket));
    assert!(
        crate::approvals::summary(&ticket)
            .unwrap()
            .contains("人に関わる記録や記憶")
    );
    world
        .approvals
        .answer_by_id(id, Answer::AlwaysAllow)
        .await
        .unwrap();
    let ticket = world.permissions.gateway().ticket(id).unwrap().unwrap();
    assert_eq!(ticket.status, "approved");
    let log: Vec<String> = Journal::new(world.store.clone())
        .recent(10)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == JOURNAL)
        .map(|e| e.detail)
        .collect();
    assert_eq!(log.len(), 2, "{log:?}");
}

#[tokio::test]
async fn the_owners_own_words_allow_that_saying_when_they_are_really_theirs() {
    for (quoted, sender_said, asked) in [
        ("公開で言ってよい", "これは公開で言ってよいです", false),
        ("公開で言ってよい", "まとめて", true),
        ("公", "公開で言ってよいです", true),
    ] {
        let reading = Reading {
            discloses: Some("人の評価".into()),
            allowed_by: Some(quoted.into()),
        };
        let world = World::reading(console(), Ok(reading));
        world.turn(slack_in(PUBLIC), sender_said);
        world.read_party("party-aaaaaa");
        assert_eq!(world.asks(PUBLIC).await.is_some(), asked, "{sender_said}");
    }
}

#[tokio::test]
async fn what_an_earlier_turn_read_is_found_in_what_is_said() {
    let world = World::reading(slack_in(PUBLIC), Ok(discloses()));
    let why = world.asks(PUBLIC).await.unwrap().why;
    assert!(why.contains("人の評価"), "{why}");
    let broken = World::reading(slack_in(PUBLIC), Err("上限".into()));
    assert!(broken.asks(PUBLIC).await.is_some());
    let none = Gate {
        reader: None,
        ..broken.gate()
    };
    let asking = none.asks("w1", PUBLIC, "x", &Value::Null).await;
    assert!(asking.is_some());
}

#[tokio::test]
async fn what_a_turn_read_goes_with_what_it_leaves_for_later() {
    let world = World::new(console());
    world.read_party("party-aaaaaa");
    let gate = world.gate();
    gate.hand_on("wake_at", r#"{"id":"7"}"#).await.unwrap();
    gate.hand_on("delegate_task", r#"{"kind":"tasks","id":"T1"}"#)
        .await
        .unwrap();
    world
        .store
        .conn()
        .execute(
            "INSERT INTO worker_runs (id, task, runner, state, attempt, spec, created_at)
             VALUES (3, 'T1', 'agent', 'ended', 1, '{}', 0)",
            [],
        )
        .unwrap();
    world.turn(
        Source::Wake {
            id: 7,
            at: "now".into(),
        },
        "x",
    );
    assert!(world.asks(PUBLIC).await.is_some());
    world.turn(
        Source::Worker {
            run: 3,
            task: "task-aaaaaa".into(),
            outcome: "done".into(),
            workgroup: "all".into(),
            again: 0,
        },
        "x",
    );
    assert!(world.asks(PUBLIC).await.is_some());
    world.turn(
        Source::Wake {
            id: 8,
            at: "now".into(),
        },
        "x",
    );
    assert_eq!(world.asks(PUBLIC).await, None);
}

#[tokio::test]
async fn what_a_handed_file_holds_goes_with_the_task() {
    let world = World::new(console());
    let file = world.memory.join("long/a.md");
    std::fs::write(&file, "[[records/parties/x|A]]").unwrap();
    world
        .store
        .conn()
        .execute(
            "INSERT INTO worker_runs (id, task, runner, state, attempt, spec, created_at)
             VALUES (3, 'T1', 'agent', 'ended', 1, ?1, 0)",
            [json!({ "files": ["memory/long/a.md"] }).to_string()],
        )
        .unwrap();
    let listed = json!({ "ended": [{ "id": "3", "task": "T1" }] }).to_string();
    let kinds: Vec<Kind> = world
        .gate()
        .of_runs(&listed)
        .unwrap()
        .iter()
        .map(|t| t.kind)
        .collect();
    assert!(kinds.contains(&Kind::People), "{kinds:?}");
    assert!(world.gate().of_runs("done").unwrap().is_empty());
    let done = Source::Worker {
        run: 3,
        task: "task-aaaaaa".into(),
        outcome: "done".into(),
        workgroup: "all".into(),
        again: 0,
    };
    world.turn(done, "x");
    assert!(world.asks(PUBLIC).await.is_some());
}

#[tokio::test]
async fn mail_may_be_answered_by_mail_and_what_the_notebook_holds_is_asked_about() {
    let world = World::new(console());
    note(
        &world.store,
        vec![Taint::of_connection("gmail", "のやりとり")],
    )
    .unwrap();
    assert_eq!(world.gate().asks_outside("gmail", &Value::Null).await, None);
    assert!(
        world
            .gate()
            .asks_outside("bluesky", &Value::Null)
            .await
            .is_some()
    );
    world.read_party("party-aaaaaa");
    assert!(
        world
            .gate()
            .asks_outside("gmail", &Value::Null)
            .await
            .is_some()
    );
}

#[test]
fn records_of_people_and_of_the_owners_own_are_told_from_those_of_work() {
    let dir = TempDir::new("disclosure-kinds");
    let memory = dir.path().join("memory");
    let kind_of = |kind: &str| {
        let answer = json!({ "kind": kind, "id": "1", "title": "t" }).to_string();
        let taints = of_own(&memory, "get_record", &json!({}), &answer);
        taints.first().map(|t| t.kind)
    };
    for (kind, expected) in [
        ("parties", Some(Kind::People)),
        ("contracts", Some(Kind::Belongings)),
        ("holdings", Some(Kind::Belongings)),
        ("recipes", Some(Kind::Belongings)),
        ("tasks", None),
        ("events", None),
        ("memos", None),
    ] {
        assert_eq!(kind_of(kind), expected, "{kind}");
    }
}

#[test]
fn what_is_found_in_the_notebook_is_judged_by_where_it_is_and_whom_it_tells_of() {
    let dir = TempDir::new("disclosure-search");
    let memory = dir.path().join("memory");
    std::fs::create_dir_all(memory.join("long")).unwrap();
    std::fs::create_dir_all(memory.join("episodic")).unwrap();
    std::fs::write(memory.join("long/a.md"), "[[records/parties/x|A]] は速い").unwrap();
    std::fs::write(memory.join("long/b.md"), "ビルドの手順").unwrap();
    std::fs::write(
        memory.join("episodic/d.md"),
        "- 速い [[records/parties/x|A]] {id: n1}\n- ビルド {id: n2}",
    )
    .unwrap();
    let found = |scope: &str, path: &str, id: &str| {
        let hits = json!({ "hits": [{ "scope": scope, "path": path, "id": id, "title": "t" }] });
        let taints = of_own(&memory, "search_notebook", &json!({}), &hits.to_string());
        taints.first().map(|t| t.kind)
    };
    let people = Some(Kind::People);
    for (scope, path, id, expected) in [
        ("records/parties", "records/parties/x.md", "x", people),
        (
            "records/contracts",
            "records/contracts/x.md",
            "x",
            Some(Kind::Belongings),
        ),
        ("records/tasks", "records/tasks/x.md", "x", None),
        ("memory/long", "memory/long/a.md", "a", people),
        ("memory/long", "memory/long/b.md", "b", None),
        ("memory/episodic", "memory/episodic/d.md", "n1", people),
        ("memory/episodic", "memory/episodic/d.md", "n2", None),
    ] {
        assert_eq!(found(scope, path, id), expected, "{path} {id}");
    }
    assert!(of_own(&memory, "search_notebook", &json!({}), "done").is_empty());
    assert!(!of_own(&memory, "search_notebook", &json!({}), "cut off {").is_empty());
}

#[test]
fn an_apis_answer_is_of_its_connection() {
    let arguments = json!({ "connection": "x" });
    let taints = of_own(Path::new("/n/memory"), "call_api", &arguments, "{}");
    assert!(taints[0].came_by("x") && !taints[0].came_by("y"));
}

#[test]
fn a_new_tool_of_famulens_own_counts_as_private_until_it_is_told_plain() {
    let memory = Path::new("/n/memory");
    let reads = |tool: &str| !of_own(memory, tool, &json!({}), "{}").is_empty();
    for tool in ["brand_new", "list_messages", "list_inputs", "list_secrets"] {
        assert!(reads(tool), "{tool}");
    }
    for tool in ["list_events", "post_message", "send_slack", "remember"] {
        assert!(!reads(tool), "{tool}");
    }
}

#[test]
fn files_of_the_notebook_read_by_hand_count_too() {
    let dir = TempDir::new("disclosure-files");
    let memory = dir.path().join("memory");
    std::fs::create_dir_all(&memory).unwrap();
    for kind in ["parties", "tasks"] {
        let records = dir.path().join("records").join(kind);
        std::fs::create_dir_all(&records).unwrap();
        std::fs::write(records.join("x.md"), "x").unwrap();
    }
    let at = |path: &str| dir.path().join(path).display().to_string();
    let reads = |tool: &str, input: Value| {
        !of_builtin(&memory, Path::new("/work"), tool, &input).is_empty()
    };
    for (path, expected) in [
        ("records/parties/x.md", true),
        ("records/tasks/../parties/x.md", true),
        ("records/parties", true),
        ("memory", true),
        ("", true),
        ("records/tasks/x.md", false),
    ] {
        assert_eq!(
            reads("Read", json!({ "file_path": at(path) })),
            expected,
            "{path}"
        );
        assert_eq!(
            reads("Grep", json!({ "path": at(path) })),
            expected,
            "{path}"
        );
    }
    let above = dir.path().parent().unwrap().display().to_string();
    assert!(reads("Grep", json!({ "path": above })));
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    for (tool, input) in [
        ("Read", json!({ "file_path": "../records/parties/x.md" })),
        ("Glob", json!({ "pattern": "../records/parties/*.md" })),
    ] {
        let taints = of_builtin(&memory, &work, tool, &input);
        assert!(!taints.is_empty(), "{tool}");
    }
    assert!(reads(
        "Glob",
        json!({ "pattern": at("records/parties/*.md") })
    ));
    assert!(reads("Bash", json!({ "command": "ls" })));
    assert!(reads("Read", json!({ "file_path": "/work/a.md" })));
}

#[tokio::test]
async fn what_slack_answers_is_told_apart_by_who_can_read_it() {
    let world = World::new(console());
    let slack = remote("w1", "slack");
    assert!(is_slack(&slack));
    let read = async |c: &Connection, tool: &str, arguments: Value, answer: Value| {
        let message =
            json!({ "method": "tools/call", "params": { "name": tool, "arguments": arguments } });
        let response =
            json!({ "result": { "content": [{ "type": "text", "text": answer.to_string() }] } });
        of_connection(
            world.approvals.slack(),
            &REPOSITORIES,
            c,
            &message,
            &response,
        )
        .await
    };
    let kinds = |taints: Vec<Taint>| taints.into_iter().map(|t| t.kind).collect::<Vec<_>>();
    for (channel, expected) in [
        (PUBLIC, vec![Kind::Internal]),
        (PRIVATE, vec![Kind::Private]),
        ("D9", vec![Kind::Private]),
    ] {
        for tool in ["read_channel", "channel_info"] {
            let arguments = json!({ "channel": channel });
            let taints = read(&slack, tool, arguments, json!({})).await;
            assert_eq!(kinds(taints), expected, "{tool} {channel}");
        }
    }
    let found = json!({ "messages": { "matches": [
        { "channel": { "id": "C1", "name": "general", "is_private": false } },
        { "channel": { "id": "G1", "name": "secret", "is_private": true } },
        { "channel": { "id": "D1", "name": "U2", "is_im": true, "is_private": false } },
    ] } });
    let taints = read(&slack, "search_messages", json!({}), found).await;
    let places: Vec<(&str, Kind)> = taints.iter().map(|t| (t.place.as_str(), t.kind)).collect();
    assert_eq!(
        places,
        [
            ("C1", Kind::Internal),
            ("G1", Kind::Private),
            ("D1", Kind::Private)
        ]
    );
    let strange = read(&slack, "search_messages", json!({}), json!("?")).await;
    assert_eq!(kinds(strange), [Kind::Private]);
    for tool in ["list_channels", "user_info"] {
        let taints = read(&slack, tool, json!({}), json!({})).await;
        assert_eq!(kinds(taints), [Kind::Internal], "{tool}");
    }
    for tool in ["post_message", "add_reaction", "get_permalink"] {
        assert!(
            read(&slack, tool, json!({}), json!({})).await.is_empty(),
            "{tool}"
        );
    }
    assert_eq!(
        read(&slack, "download_file", json!({}), json!({}))
            .await
            .len(),
        1
    );
}

#[test]
fn a_room_is_described_by_who_reads_it() {
    let described = |channel: Value| Room::of(&channel).described();
    for (channel, expected) in [
        (
            json!({ "name": "general", "is_private": false, "num_members": 120 }),
            "公開のチャンネル #general（120 人）",
        ),
        (
            json!({ "name": "few", "is_private": true, "num_members": 3 }),
            "非公開のチャンネル #few（3 人）",
        ),
        (
            json!({ "name": "with", "is_private": false, "is_ext_shared": true }),
            "公開のチャンネル #with（外部と共有）",
        ),
        (json!({ "name": "U2", "is_im": true }), "ほかの人との DM"),
        (json!({}), "公開かどうか分からない場（公開として扱う）"),
    ] {
        assert_eq!(described(channel), expected);
    }
}

#[test]
fn workers_say_nothing_on_slack() {
    const SLACK: &str = include_str!("../../../gateway/services/slack/slack.toml");
    let store = famulen_gateway::store::Store::open_in_memory().unwrap();
    let gateway = famulen_gateway::Gateway::new(
        store.clone(),
        crate::connections::Connections::new(store),
        reqwest::Client::new(),
        None,
    )
    .with_definitions(None, &[("slack.toml".into(), SLACK.into())]);
    gateway.add_defined("slack", BTreeMap::new(), None).unwrap();
    let permissions = Permissions::new(Store::open_in_memory().unwrap(), gateway);
    for tool in ["post_message", "post_ephemeral", "update_message"] {
        assert!(says_on_slack(&permissions, "slack", tool), "{tool}");
    }
    assert!(!says_on_slack(&permissions, "slack", "read_channel"));
    assert!(!says_on_slack(&permissions, "other", "post_message"));
}

#[tokio::test]
async fn an_approval_does_not_cover_what_is_read_after_it() {
    let world = World::new(slack_in(PUBLIC));
    let read = |answer: &str| {
        let answer = format!(r#"{{"items":[{{"text":"{answer}","party":"x"}}],"party":"x"}}"#);
        let taints = of_own(&world.memory, "get_layer", &json!({}), &answer);
        assert!(!taints.is_empty());
        note(&world.store, taints).unwrap();
    };
    read("A");
    let id = world.held(PUBLIC, "本文").await;
    world
        .approvals
        .answer_by_id(id, Answer::Approve)
        .await
        .unwrap();
    world.after(id);
    assert_eq!(world.asks_of(PUBLIC, "続き").await, None);
    read("A");
    assert_eq!(world.asks_of(PUBLIC, "続き").await, None);
    read("B");
    assert!(world.asks_of(PUBLIC, "続き").await.is_some());
}

#[tokio::test]
async fn outside_a_turn_everything_is_asked_about_and_nothing_in_confidence_is_read() {
    let world = World::new(console());
    world.store.end_turn().unwrap();
    assert!(world.asks(PUBLIC).await.is_some());
    assert!(world.gate().asks_outside("x", &Value::Null).await.is_some());
    let taints = vec![Taint::of_connection("gmail", "のやりとり")];
    assert!(note(&world.store, taints).is_err());
}

#[test]
fn tools_that_put_something_before_others_are_told_by_their_names() {
    let permissions = World::new(console()).permissions;
    for (tool, expected) in [
        ("add_issue_comment", true),
        ("createPullRequest", true),
        ("http_post", true),
        ("send_message", true),
        ("insert_event", false),
    ] {
        assert_eq!(reaches_others(&permissions, "x", tool), expected, "{tool}");
    }
}

/// Tells of repositories as it was told, and of no other.
struct Repositories(&'static [(&'static str, bool)]);

impl Looks for Repositories {
    fn repository<'a>(&'a self, full_name: &'a str) -> BoxFuture<'a, Option<bool>> {
        let found = self.0.iter().find(|(name, _)| *name == full_name);
        async move { found.map(|(_, public)| *public) }.boxed()
    }
}

const REPOSITORIES: Repositories = Repositories(&[("o/open", true), ("o/closed", false)]);

fn connection_of(id: &str, kind: &str, transport: crate::connections::Transport) -> Connection {
    Connection {
        id: id.into(),
        name: format!("{id} の名前"),
        kind: kind.into(),
        transport,
        secret: Default::default(),
        account: String::new(),
        status: String::new(),
    }
}

fn remote(id: &str, kind: &str) -> Connection {
    let transport = crate::connections::Transport::McpRemote {
        url: format!("https://{id}.example.com"),
    };
    connection_of(id, kind, transport)
}

fn defined(id: &str, definition: &str, values: &[(&str, &str)], public: bool) -> Connection {
    let transport = crate::connections::Transport::Defined {
        definition: definition.into(),
        values: values
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        public,
    };
    connection_of(id, definition, transport)
}

async fn answered(c: &Connection, tool: &str, arguments: Value, answer: &str) -> Vec<Taint> {
    let message =
        json!({ "method": "tools/call", "params": { "name": tool, "arguments": arguments } });
    let response = json!({ "result": { "content": [{ "type": "text", "text": answer }] } });
    of_connection(
        None::<&SlackClients<&FakeSlack>>,
        &REPOSITORIES,
        c,
        &message,
        &response,
    )
    .await
}

#[tokio::test]
async fn what_a_connection_nobody_told_of_answers_is_confidential_whatever_it_is() {
    let wiki = remote("wiki", "notes");
    for tool in ["get-note", "search-notes", "create-note", "brand_new"] {
        let taints = answered(&wiki, tool, json!({}), "{}").await;
        assert_eq!(taints.len(), 1, "{tool}");
        assert!(
            taints[0].label.contains("wiki の名前"),
            "{}",
            taints[0].label
        );
        assert!(taints[0].came_by("wiki"));
    }
    let api = connection_of(
        "api",
        "api",
        crate::connections::Transport::Api {
            base_url: "https://api.example.com".into(),
            openapi_url: String::new(),
        },
    );
    assert_eq!(answered(&api, "list_items", json!({}), "[]").await.len(), 1);
    let google = defined("g", "google", &[], false);
    for tool in ["list_events", "get_profile", "insert_event"] {
        assert_eq!(
            answered(&google, tool, json!({}), "{}").await.len(),
            1,
            "{tool}"
        );
    }
}

#[tokio::test]
async fn only_what_a_public_repository_holds_is_public() {
    let github = defined("gh", "github", &[], false);
    let of = |repo: &str| {
        let (owner, name) = repo.split_once('/').unwrap();
        json!({ "owner": owner, "repo": name })
    };
    for (tool, arguments, answer, expected) in [
        ("get_file_contents", of("o/open"), "{}", 0),
        ("issue_read", of("o/open"), "{}", 0),
        ("list_pull_requests", of("O/Open"), "{}", 0),
        ("get_file_contents", of("o/closed"), "{}", 1),
        ("get_file_contents", of("o/unknown"), "{}", 1),
        // A draft review is seen only by the one who writes it.
        (
            "pull_request_read",
            of("o/open"),
            r#"{"state":"PENDING"}"#,
            1,
        ),
        ("get_file_contents", json!({ "owner": "o" }), "{}", 1),
        ("search_code", json!({ "query": "repo:o/open x" }), "{}", 1),
        ("list_notifications", of("o/open"), "{}", 1),
        ("get_me", json!({}), "{}", 1),
        ("issue_write", of("o/open"), "{}", 1),
    ] {
        let taints = answered(&github, tool, arguments.clone(), answer).await;
        assert_eq!(taints.len(), expected, "{tool} {arguments}");
    }
    let lookalike = remote("gh2", "github");
    let taints = answered(&lookalike, "get_file_contents", of("o/open"), "{}").await;
    assert_eq!(taints.len(), 1, "a server only named so is not GitHub's");
}

#[tokio::test]
async fn a_feed_is_public_when_anyone_may_read_it_as_it_is_given() {
    for (url, public, expected) in [
        ("https://example.com/feed.xml", true, 0),
        ("https://example.com/feed.xml", false, 1),
        ("https://example.com/feed.xml?token=abc", true, 1),
        ("https://example.com/feed?private_key=abc", true, 1),
        ("https://me:pw@example.com/feed.xml", true, 1),
    ] {
        let feed = defined("f", "rss", &[("url", url)], public);
        let taints = answered(&feed, "get_feed", json!({}), "<rss/>").await;
        assert_eq!(taints.len(), expected, "{url} {public}");
    }
    let mut keyed = defined("f", "rss", &[("url", "https://example.com/f")], true);
    keyed.secret.bearer = Some("k".into());
    assert_eq!(answered(&keyed, "get_feed", json!({}), "").await.len(), 1);
    let posts = defined("b", "bluesky", &[], false);
    for tool in ["search_posts", "get_post_thread"] {
        assert!(
            answered(&posts, tool, json!({}), "{}").await.is_empty(),
            "{tool}"
        );
    }
}

#[tokio::test]
async fn what_was_said_in_public_stays_in_its_workspace() {
    let world = World::new(slack_in(PUBLIC));
    world.read_channel(PUBLIC).await;
    assert_eq!(world.asks(OTHER_PRIVATE).await, None);
    assert_eq!(world.asks(PUBLIC).await, None);
    let why = world.asks(SHARED).await.unwrap().why;
    assert!(why.contains("外部と共有"), "{why}");
    assert!(
        world.asks("C9").await.is_some(),
        "a place Slack tells nothing of"
    );
    assert!(
        world
            .gate()
            .asks_outside("gh", &Value::Null)
            .await
            .is_some()
    );
}

#[tokio::test]
async fn what_an_unknown_connection_gave_is_asked_about_wherever_others_read_it() {
    let world = World::new(console());
    let taints = answered(&remote("wiki", "notes"), "get-note", json!({}), "x").await;
    note(&world.store, taints).unwrap();
    let why = world.asks(PUBLIC).await.unwrap().why;
    assert!(why.contains("（wiki の名前）"), "{why}");
    assert!(world.asks(PRIVATE).await.is_some());
    assert_eq!(world.asks(OWNERS_DM).await, None);
    assert_eq!(world.gate().asks_outside("wiki", &Value::Null).await, None);
    assert!(
        world
            .gate()
            .asks_outside("gh", &Value::Null)
            .await
            .is_some()
    );
}

#[test]
fn files_outside_the_notebook_count_too_but_the_skills_do_not() {
    let memory = Path::new("/n/memory");
    let work = Path::new("/work");
    let reads = |tool: &str, input: Value| !of_builtin(memory, work, tool, &input).is_empty();
    for (tool, input, expected) in [
        ("Read", json!({ "file_path": "/elsewhere/repo/a.rs" }), true),
        (
            "Read",
            json!({ "file_path": "/work/attachments/a.pdf" }),
            true,
        ),
        ("Grep", json!({ "pattern": "x" }), true),
        (
            "Glob",
            json!({ "pattern": "**/*.rs", "path": "/elsewhere" }),
            true,
        ),
        ("Edit", json!({ "file_path": "/elsewhere/a.md" }), true),
        (
            "Read",
            json!({ "file_path": "/work/.claude/skills/a/SKILL.md" }),
            false,
        ),
        (
            "Read",
            json!({ "file_path": "/work/.claude/skills/../x.md" }),
            true,
        ),
        ("Skill", json!({ "skill": "a" }), false),
        ("TodoWrite", json!({}), false),
        ("Write", json!({ "file_path": "/elsewhere/a.md" }), false),
        ("WebSearch", json!({ "query": "x" }), false),
        ("ReadMcpResourceTool", json!({}), true),
        ("BrandNew", json!({}), true),
        ("mcp__famulen__get_record", json!({}), false),
    ] {
        assert_eq!(reads(tool, input.clone()), expected, "{tool} {input}");
    }
}

#[test]
fn a_page_is_public_only_where_anyone_on_the_internet_reads_it_with_no_key() {
    let memory = Path::new("/n/memory");
    let fetched = |url: &str| {
        let input = json!({ "url": url, "prompt": "x" });
        !of_builtin(memory, Path::new("/work"), "WebFetch", &input).is_empty()
    };
    for (url, expected) in [
        ("https://93.184.215.14/a", false),
        ("http://10.0.0.1/wiki", true),
        ("http://127.0.0.1:8080/", true),
        ("http://[::1]/", true),
        ("http://localhost/", true),
        ("http://intranet/page", true),
        ("https://wiki.corp/page", true),
        ("https://nowhere.invalid/page", true),
        ("https://u:p@93.184.215.14/", true),
        ("https://93.184.215.14/?access_token=x", true),
        ("file:///etc/passwd", true),
        ("not a url", true),
    ] {
        assert_eq!(fetched(url), expected, "{url}");
    }
}

fn link(world: &World, conversation: i64, input: i64) {
    world
        .store
        .conn()
        .execute(
            "INSERT INTO conversation_keys (key, conversation) VALUES (?1, ?2)",
            params![format!("input:{input}"), conversation],
        )
        .unwrap();
}

fn read_closed_repository(world: &World) {
    note(&world.store, vec![Taint::of_connection("gh", "の内容")]).unwrap();
}

#[tokio::test]
async fn what_a_conversation_read_is_asked_about_in_its_later_turns_and_nowhere_else() {
    let world = World::new(console());
    link(&world, 1, world.running());
    read_closed_repository(&world);
    let later = world.turn(console_at(10), "それを #general に");
    link(&world, 1, later);
    let why = world.asks(PUBLIC).await.unwrap().why;
    assert!(why.contains("（gh）"), "{why}");
    assert_eq!(world.asks(OWNERS_DM).await, None);
    let elsewhere = world.turn(console_at(11), "x");
    link(&world, 2, elsewhere);
    assert_eq!(world.asks(PUBLIC).await, None);
}

#[tokio::test]
async fn what_a_turn_was_given_stays_with_its_conversation() {
    let world = World::new(console());
    world.add_run(3, "T1", "{}");
    let done = world.turn(worker_ended(3), "x");
    link(&world, 1, done);
    world.gate().begun(done, &world.input(done)).await.unwrap();
    let later = world.turn(console_at(12), "まとめて #general に");
    link(&world, 1, later);
    assert!(world.asks(PUBLIC).await.is_some());
}

#[tokio::test]
async fn what_was_handed_on_from_other_conversations_is_marked_too() {
    let world = World::new(console());
    link(&world, 1, world.running());
    read_closed_repository(&world);
    let other = world.turn(console_at(13), "x");
    link(&world, 2, other);
    carry(&world.store, &[1], &[], 2).unwrap();
    assert!(world.asks(PUBLIC).await.is_some());
}

#[tokio::test]
async fn what_a_worker_did_is_confidential_whatever_it_was_handed() {
    let world = World::new(console());
    world.add_run(3, "T1", "{}");
    world.turn(worker_ended(3), "x");
    let why = world.asks(PUBLIC).await.unwrap().why;
    assert!(why.contains("手代"), "{why}");
}

#[tokio::test]
async fn a_routine_made_in_a_turn_carries_what_it_read_to_every_run() {
    let world = World::new(console());
    read_closed_repository(&world);
    world
        .gate()
        .hand_on("save_record", r#"{"kind":"routines","id":"R1"}"#)
        .await
        .unwrap();
    world.turn(scheduled("R1"), "x");
    assert!(world.asks(PUBLIC).await.is_some());
    carry_routine(&world.store, "R1", "T9").unwrap();
    let held = taint::held_by(&world.store, &Holder::Task("T9".into())).unwrap();
    assert!(!held.is_empty());
    world.turn(scheduled("R2"), "x");
    assert_eq!(world.asks(PUBLIC).await, None);
}

#[tokio::test]
async fn what_was_written_into_a_record_is_read_again_with_it() {
    let world = World::new(console());
    read_closed_repository(&world);
    let saved = r#"{"kind":"memos","id":"01memo00000000000000000001","title":"t"}"#;
    world.gate().hand_on("save_record", saved).await.unwrap();
    world.turn(console_at(20), "x");
    assert!(world.gate().of_marked_in(saved).unwrap().len() == 1);
    let listed =
        json!({ "records": [{ "kind": "memos", "id": "01memo00000000000000000001" }] }).to_string();
    assert_eq!(world.gate().of_marked_in(&listed).unwrap().len(), 1);
    let found =
        json!({ "hits": [{ "scope": "records/memos", "id": "01memo00000000000000000001" }] })
            .to_string();
    assert_eq!(world.gate().of_marked_in(&found).unwrap().len(), 1);
    let other = json!({ "kind": "memos", "id": "01memo00000000000000000002" }).to_string();
    assert!(world.gate().of_marked_in(&other).unwrap().is_empty());
    assert_eq!(world.asks(PUBLIC).await, None);
}

fn worker_ended(run: i64) -> Source {
    Source::Worker {
        run,
        task: "task-aaaaaa".into(),
        outcome: "done".into(),
        workgroup: "all".into(),
        again: 0,
    }
}

fn scheduled(routine: &str) -> Source {
    Source::Schedule {
        name: "毎朝".into(),
        at: routine.into(),
        routine: routine.into(),
    }
}

#[tokio::test]
async fn what_a_server_no_connection_is_known_for_answers_is_confidential() {
    let world = World::new(console());
    let answer = async |method: &str| {
        let message = json!({ "method": method, "params": { "name": "get", "arguments": {} } });
        let response = json!({ "result": { "content": [{ "type": "text", "text": "x" }] } });
        let clients = None::<&SlackClients<&FakeSlack>>;
        of_answer(clients, &world.permissions, "ghost", &message, &response).await
    };
    assert_eq!(answer("tools/call").await.len(), 1);
    assert!(answer("tools/list").await.is_empty());
}

#[tokio::test]
async fn a_private_repository_is_not_told_through_the_same_connection_to_another() {
    let world = World::new(console());
    let github = defined("gh", "github", &[], false);
    let read = |repo: &str| json!({ "owner": "o", "repo": repo });
    let taints = answered(&github, "get_file_contents", read("closed"), "{}").await;
    note(&world.store, taints).unwrap();
    let gate = world.gate();
    let send = |repo: &str| json!({ "owner": "o", "repo": repo, "body": "x" });
    assert_eq!(gate.asks_outside("gh", &send("closed")).await, None);
    assert!(gate.asks_outside("gh", &send("open")).await.is_some());
    assert!(
        gate.asks_outside("gh", &json!({ "body": "x" }))
            .await
            .is_some()
    );
    let found = answered(&github, "search_code", json!({ "query": "x" }), "{}").await;
    note(&world.store, found).unwrap();
    assert!(gate.asks_outside("gh", &send("closed")).await.is_some());
}

#[tokio::test]
async fn a_draft_a_public_repository_keeps_is_not_public() {
    let github = defined("gh", "github", &[], false);
    let open = json!({ "owner": "o", "repo": "open" });
    for answer in [r#"[{"draft":true}]"#, r#"[{"draft": true}]"#] {
        let taints = answered(&github, "list_releases", open.clone(), answer).await;
        assert_eq!(taints.len(), 1, "{answer}");
    }
    assert!(
        answered(&github, "list_releases", open, r#"[{"draft":false}]"#)
            .await
            .is_empty()
    );
}

#[test]
fn tools_that_send_or_push_reach_others_too() {
    let permissions = World::new(console()).permissions;
    for tool in [
        "send_message",
        "push_files",
        "create_or_update_file",
        "send_mail",
        "invite_user",
        "merge_pull_request",
        "upload_file",
    ] {
        assert!(reaches_others(&permissions, "x", tool), "{tool}");
    }
}

#[test]
fn a_link_that_holds_its_own_key_is_not_public() {
    let memory = Path::new("/n/memory");
    let fetched = |url: &str| {
        let input = json!({ "url": url, "prompt": "x" });
        !of_builtin(memory, Path::new("/work"), "WebFetch", &input).is_empty()
    };
    for url in [
        "https://docs.google.com/document/d/abc/edit",
        "https://drive.google.com/file/d/abc",
        "https://gist.github.com/someone/0123abcd",
        "https://files.slack.com/files-pri/T1-F1/a.pdf",
        "https://www.dropbox.com/s/abc/a.pdf",
        "https://x.notion.site/page",
    ] {
        assert!(fetched(url), "{url}");
    }
}

#[test]
fn a_pattern_that_climbs_out_of_the_skills_counts() {
    let input = json!({ "pattern": "*/../../x*", "path": "/work/.claude/skills" });
    assert!(!of_builtin(Path::new("/n/memory"), Path::new("/work"), "Glob", &input).is_empty());
}

#[test]
fn an_attached_file_is_of_the_place_it_was_attached_in_and_no_other_is() {
    let kept = |path: &str| {
        crate::attachments::Attached::Kept(crate::attachments::Attachment {
            id: "1".into(),
            name: "a.pdf".into(),
            mime: "application/pdf".into(),
            size: 1,
            path: path.into(),
        })
    };
    let input = Input {
        sender: Sender::Owner,
        source: Source::Slack {
            workspace: "w1".into(),
            channel: PRIVATE.into(),
            ts: "1.0".into(),
            thread_ts: None,
            user: "U1".into(),
            unmentioned: false,
            others_before: false,
            attached: vec![kept("/work/attachments/1/a.pdf")],
        },
        text: String::new(),
    };
    let read = |path: &str| {
        let called = json!({ "file_path": path });
        let taints = of_builtin(Path::new("/n/memory"), Path::new("/work"), "Read", &called);
        attached_in(taints, &input, Path::new("/work"), &called)
    };
    let here = read("/work/attachments/1/a.pdf");
    assert!(here[0].stays_in("w1", PRIVATE, &room("secret", true)));
    assert!(!here[0].stays_in("w1", OTHER_PRIVATE, &room("other", true)));
    for other in ["/work/attachments/2/b.pdf", "/work/elsewhere.md"] {
        let taints = read(other);
        assert!(
            !taints[0].stays_in("w1", PRIVATE, &room("secret", true)),
            "{other}"
        );
    }
}

#[tokio::test]
async fn only_what_anyone_sees_on_bluesky_without_logging_in_is_public() {
    let posts = defined("b", "bluesky", &[], false);
    for (tool, answer, expected) in [
        ("search_posts", "{}", 0),
        ("get_post_thread", "{}", 0),
        (
            "get_post_thread",
            r#"{"labels":[{"val":"!no-unauthenticated"}]}"#,
            1,
        ),
        ("get_timeline", "{}", 1),
        ("list_notifications", "{}", 1),
    ] {
        assert_eq!(
            answered(&posts, tool, json!({}), answer).await.len(),
            expected,
            "{tool} {answer}"
        );
    }
}

#[test]
fn a_grep_pattern_is_not_a_path() {
    let dir = TempDir::new("disclosure-grep");
    let memory = dir.path().join("memory");
    std::fs::create_dir_all(dir.path().join("records/tasks")).unwrap();
    let input = json!({ "pattern": "a..b", "path": dir.path().join("records/tasks").display().to_string() });
    assert!(of_builtin(&memory, Path::new("/work"), "Grep", &input).is_empty());
}

#[tokio::test]
async fn what_was_written_into_the_notebook_is_read_again_however_it_is_read() {
    let world = World::new(console());
    read_closed_repository(&world);
    let gate = world.gate();
    let routine = r#"{"kind":"routines","id":"01routine0000000000000000a"}"#;
    gate.hand_on("save_record", routine).await.unwrap();
    let remembered = r#"{"id":"mremember01","text":"x"}"#;
    gate.hand_on("remember", remembered).await.unwrap();
    world.turn(console_at(30), "x");
    for text in [
        "records/routines/01routine0000000000000000a.md",
        r#"{"kind":"routines","id":"01routine0000000000000000a"}"#,
        "- 速い {id: mremember01}",
    ] {
        assert!(!gate.of_marked_in(text).unwrap().is_empty(), "{text}");
    }
    assert!(gate.of_marked_in("{id: m1}").unwrap().is_empty());
    assert!(!gate.of_all_marked().unwrap().is_empty());
}

#[test]
fn a_link_whose_path_looks_like_a_key_is_not_public() {
    for (url, expected) in [
        ("https://example.org/blog/2026/11/hello-world", true),
        ("https://example.org/docs/getting-started", true),
        ("https://app.box.com/s/abc", false),
        ("https://www.notion.so/page", false),
        ("https://1drv.ms/x", false),
        ("https://example.org/share/k3J9xQ2mZ7pL4vR8tY1w", false),
        ("https://example.org/d/0123456789abcdef0123", false),
    ] {
        assert_eq!(web::opens_to_anyone(url), expected, "{url}");
    }
}

#[test]
fn a_tool_that_reads_does_not_reach_others_by_its_other_words() {
    let permissions = World::new(console()).permissions;
    for tool in [
        "get_file_contents",
        "read_mail",
        "list_messages",
        "search_files",
    ] {
        assert!(!reaches_others(&permissions, "x", tool), "{tool}");
    }
}

#[tokio::test]
async fn a_task_a_routine_made_is_read_again_with_what_the_routine_was_made_with() {
    let world = World::new(console());
    read_closed_repository(&world);
    world
        .gate()
        .hand_on("save_record", r#"{"kind":"routines","id":"R1"}"#)
        .await
        .unwrap();
    carry_routine(&world.store, "R1", "01task000000000000000000009").unwrap();
    let read = world
        .gate()
        .of_marked_in("01task000000000000000000009")
        .unwrap();
    assert!(!read.is_empty());
}

#[tokio::test]
async fn a_turn_whose_marks_cannot_be_told_is_marked_as_holding_something() {
    let world = World::new(console());
    let id = world.running();
    link(&world, 1, id);
    world
        .store
        .conn()
        .execute(
            "INSERT INTO taints (holder, taint) VALUES ('conversation:1', 'broken')",
            [],
        )
        .unwrap();
    assert!(world.gate().begun(id, &world.input(id)).await.is_err());
    world.gate().begun_or_held(id, &world.input(id)).await;
    let rows: i64 = world
        .store
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM taints WHERE holder = 'conversation:1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rows, 2, "the fallback mark is kept beside the broken one");
}

impl World {
    fn root(&self) -> &std::path::Path {
        self.memory.parent().unwrap()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Begin a turn the way the session does, with the notebook watched.
    async fn watched(&self, message: i64) -> i64 {
        let id = self.turn(console_at(message), "x");
        self.gate()
            .watch_notebook(id, &self.input(id))
            .await
            .unwrap();
        id
    }

    async fn ends(&self) {
        settle_notebook(&self.store, &self.memory).unwrap();
        compare_written(&self.store, Some(&*self.reader))
            .await
            .unwrap();
    }

    fn keeps_history(&self) {
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(self.root())
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn marked(&self, text: &str) -> bool {
        !self.gate().of_marked_in(text).unwrap().is_empty()
    }
}

const CORE: &str = "# 心得\n- 前からある {id: mbefore001, uses: 1}\n";

#[tokio::test]
async fn what_a_turn_leaves_in_the_notebook_is_marked_however_it_was_written() {
    let world = World::new(console());
    world.keeps_history();
    world.write("memory/core.md", CORE);
    world.write(
        "memory/long/semantic/old.md",
        "---\nid: mlongold01\nsummary: 前\nuses: 1\n---\n\n本文\n",
    );
    world.watched(40).await;
    read_closed_repository(&world);
    world.write(
        "memory/core.md",
        "# 心得\n- 前からある {id: mbefore001, uses: 2}\n- 書き足した {id: madded0001}\n手書きの行\n",
    );
    world.write("memory/working/plan.md", "# 計画\n\n## 次\n\n進める\n");
    world.write(
        "memory/long/semantic/old.md",
        "---\nid: mlongold01\nsummary: 前\nuses: 2\n---\n\n本文\n",
    );
    world.write(
        "memory/long/semantic/new.md",
        "---\nid: mlongnew01\nsummary: 新\n---\n\n本文\n",
    );
    world.write("records/memos/01memo0000000000000000000a.md", "# memo\n");
    world.ends().await;

    for named in [
        "- x {id: madded0001}",
        "memory/core.md",
        "memory/working/plan.md",
        "memory/long/semantic/new.md",
        "{id: mlongnew01}",
        "01memo0000000000000000000a",
    ] {
        assert!(world.marked(named), "{named}");
    }
    for untouched in [
        "{id: mbefore001}",
        "memory/long/semantic/old.md",
        "{id: mlongold01}",
    ] {
        assert!(!world.marked(untouched), "{untouched}");
    }
}

#[tokio::test]
async fn a_routine_written_by_hand_hands_its_mark_to_its_runs() {
    let world = World::new(console());
    world.keeps_history();
    world.watched(40).await;
    read_closed_repository(&world);
    world.write("records/routines/01routine00000000000000000.md", "# r\n");
    world.write("records/tasks/01task000000000000000000001.md", "# t\n");
    world.ends().await;

    carry_routine(&world.store, "01routine00000000000000000", "T9").unwrap();

    for task in ["T9", "01task000000000000000000001"] {
        let held = taint::held_by(&world.store, &Holder::Task(task.into())).unwrap();
        assert!(!held.is_empty(), "{task}");
    }
}

#[tokio::test]
async fn what_is_written_beside_a_memorys_text_is_marked_too() {
    let world = World::new(console());
    world.keeps_history();
    world.write(
        "memory/core.md",
        "# 心得\n- 理由が付く {id: mreason001}\n- 数えるだけ {id: mcount0001, uses: 1}\n",
    );
    world.write(
        "memory/long/semantic/noted.md",
        "---\nid: mlongnote1\nsummary: 前\n---\n\n本文\n",
    );
    world.write(
        "memory/long/semantic/counted.md",
        "---\nid: mlongcnt01\nsummary: 前\nuses: 1\n---\n\n本文\n",
    );
    world.watched(40).await;
    read_closed_repository(&world);
    world.write(
        "memory/core.md",
        "# 心得\n- 理由が付く {id: mreason001, reason: 内々の事情}\n\
         - 数えるだけ {id: mcount0001, uses: 2, last: 2026-11-27, ev: 3}\n",
    );
    world.write(
        "memory/long/semantic/noted.md",
        "---\nid: mlongnote1\nsummary: 前\nnote: 内々の事情\n---\n\n本文\n",
    );
    world.write(
        "memory/long/semantic/counted.md",
        "---\nid: mlongcnt01\nsummary: 前\nuses: 2\nlast: 2026-11-27\n---\n\n本文\n",
    );
    world.ends().await;

    for named in ["{id: mreason001}", "{id: mlongnote1}"] {
        assert!(world.marked(named), "{named}");
    }
    for untouched in ["{id: mcount0001}", "{id: mlongcnt01}"] {
        assert!(!world.marked(untouched), "{untouched}");
    }
}

#[tokio::test]
async fn a_turn_that_read_nothing_in_confidence_marks_nothing_it_writes() {
    let world = World::new(console());
    world.keeps_history();
    world.watched(40).await;
    world.write("memory/working/plan.md", "# 計画\n");
    world.ends().await;
    assert!(world.gate().of_all_marked().unwrap().is_empty());
}

#[tokio::test]
async fn what_a_turn_cut_off_wrote_is_marked_before_the_next_one() {
    let world = World::new(console());
    world.keeps_history();
    world.watched(40).await;
    read_closed_repository(&world);
    world.write("memory/working/plan.md", "# 計画\n");
    world.watched(41).await;
    assert!(world.marked("memory/working/plan.md"));
}

#[tokio::test]
async fn a_file_the_own_tool_reads_is_told_by_where_it_is() {
    let world = World::new(console());
    world.keeps_history();
    world.watched(40).await;
    read_closed_repository(&world);
    world.write("memory/working/plan.md", "# 計画\n");
    world.ends().await;
    for path in ["working/plan.md", "memory/working/plan.md"] {
        let read = world
            .gate()
            .of_marked_read("read_file", &json!({ "path": path }), "# 計画\n")
            .unwrap();
        assert!(!read.is_empty(), "{path}");
    }
}

/// Keeps what it was given to read, and finds nothing in it.
#[derive(Default)]
struct Heard(std::sync::Mutex<Vec<Saying>>);

impl Reader for Heard {
    fn read<'a>(&'a self, saying: &'a Saying) -> BoxFuture<'a, anyhow::Result<Reading>> {
        self.0.lock().unwrap().push(saying.clone());
        async move { Ok(Reading::default()) }.boxed()
    }
}

#[tokio::test]
async fn working_memory_a_tool_names_is_told_by_its_name() {
    let world = World::new(console());
    world.keeps_history();
    world.watched(40).await;
    read_closed_repository(&world);
    world.write("memory/working/plan.md", "# 計画\n");
    world.ends().await;
    let answer = json!({ "working": [{ "name": "plan" }] }).to_string();
    for tool in ["get_layer", "set_working"] {
        let read = world.gate().of_marked_read(tool, &json!({}), &answer);
        assert!(!read.unwrap().is_empty(), "{tool}");
    }
    let other = json!({ "name": "planning" }).to_string();
    let read = world
        .gate()
        .of_marked_read("set_working", &json!({}), &other);
    assert!(read.unwrap().is_empty());
}

#[tokio::test]
async fn a_file_marked_by_its_path_is_told_by_the_items_a_tool_reads_from_it() {
    let world = World::new(console());
    marking::mark(&world.store, "memory/core.md");
    let answer = |file: &str| json!({ "items": [{ "file": file }] }).to_string();
    let read = |file| {
        let gate = world.gate();
        let taints = gate.of_marked_read("get_layer", &json!({}), &answer(file));
        taints.unwrap()
    };
    assert!(!read("core.md").is_empty());
    assert!(read("pending.md").is_empty());
}

#[tokio::test]
async fn the_reader_is_shown_what_was_written_in_confidence_into_what_every_session_is_handed() {
    let mut world = World::new(console());
    let heard = Arc::new(Heard::default());
    world.reader = heard.clone();
    world.write(
        "memory/core.md",
        "# 心得\n- 秘密の話 {id: msecret001, src: inferred}\n- 天気の話 {id: mplain0001, src: inferred}\n",
    );
    world.write(
        "memory/long/semantic/a.md",
        "---\nid: mlong00001\nsummary: 内々の方針\n---\n\n本文\n",
    );
    world.write("memory/working/plan.md", "# 内々の段取り\n");
    for key in [
        "msecret001",
        "memory/long/semantic/a.md",
        "memory/working/plan.md",
    ] {
        marking::mark(&world.store, key);
    }

    assert_eq!(world.asks(PUBLIC).await, None);

    let heard = heard.0.lock().unwrap();
    let confided = heard[0].confided.join("\n");
    for told in ["秘密の話", "内々の方針", "working/plan.md"] {
        assert!(confided.contains(told), "{told}: {confided}");
    }
    assert!(!confided.contains("天気の話"), "{confided}");
}

#[tokio::test]
async fn the_reader_is_still_shown_what_a_conversation_was_handed_after_memory_drops_it() {
    let mut world = World::new(console());
    let heard = Arc::new(Heard::default());
    world.reader = heard.clone();
    world.write(
        "memory/core.md",
        "# 心得\n- 秘密の話 {id: msecret001, src: inferred}\n",
    );
    marking::mark(&world.store, "msecret001");
    world.keeps_history();
    let id = world.turn(console_at(2), "x");
    link(&world, 1, id);
    world
        .gate()
        .watch_notebook(id, &world.input(id))
        .await
        .unwrap();
    world.write("memory/core.md", "# 心得\n");

    assert_eq!(world.asks(PUBLIC).await, None);

    let heard = heard.0.lock().unwrap();
    let confided = heard[0].confided.join("\n");
    assert!(confided.contains("秘密の話"), "{confided}");
}

const CONFIDED_CORE: &str = "# 心得\n- 秘密の話 {id: msecret001, src: inferred}\n- 天気の話 {id: mplain0001, src: inferred}\n";

/// Core memory with a line written in confidence, read in an earlier turn.
fn confided_line(world: &World) {
    world.write("memory/core.md", CONFIDED_CORE);
    marking::mark(&world.store, "msecret001");
}

fn telling() -> anyhow::Result<Reading, String> {
    Ok(Reading {
        discloses: Some("秘密の話".into()),
        allowed_by: None,
    })
}

#[tokio::test]
async fn what_a_connection_sends_out_is_asked_about_when_it_tells_marked_memory() {
    let world = World::reading(console(), telling());
    let sent = json!({ "body": "秘密の話" });
    assert_eq!(world.gate().asks_outside("mail", &sent).await, None);
    confided_line(&world);
    let asking = world.gate().asks_outside("mail", &sent).await.unwrap();
    assert!(asking.why.contains("秘密の話"), "{}", asking.why);
}

#[tokio::test]
async fn what_a_connection_sends_out_is_read_against_marked_memory_alone() {
    let mut world = World::new(console());
    let heard = Arc::new(Heard::default());
    world.reader = heard.clone();
    confided_line(&world);
    let sent = json!({ "body": "ご連絡" });

    assert_eq!(world.gate().asks_outside("mail", &sent).await, None);
    // What came by a connection may go back by it.
    assert_eq!(world.gate().asks_outside("gh", &sent).await, None);

    let heard = heard.0.lock().unwrap();
    assert_eq!(heard.len(), 1);
    assert!(heard[0].confided_only);
    assert!(heard[0].text.contains("ご連絡"), "{}", heard[0].text);
    let confided = heard[0].confided.join("\n");
    assert!(confided.contains("秘密の話"), "{confided}");
}

#[tokio::test]
async fn what_a_connection_sends_out_is_asked_about_when_it_cannot_be_read() {
    let world = World::reading(console(), Err("down".into()));
    confided_line(&world);
    assert!(
        world
            .gate()
            .asks_outside("mail", &Value::Null)
            .await
            .is_some()
    );
}

#[tokio::test]
async fn an_approved_call_that_told_marked_memory_is_asked_once_more_to_use_its_pass() {
    let world = World::reading(console(), telling());
    confided_line(&world);
    let sent = json!({ "body": "秘密の話" });
    let asking = world.gate().asks_outside("mail", &sent).await.unwrap();
    let id = world.hold(asking, &sent).await;
    world
        .approvals
        .answer_by_id(id, Answer::Approve)
        .await
        .unwrap();
    world.after(id);

    let again = world.gate().asks_outside("mail", &sent).await.unwrap();
    assert!(again.why.contains("承認された呼び出し"), "{}", again.why);
    let other = json!({ "body": "秘密の話の続き" });
    assert_eq!(world.gate().asks_outside("mail", &other).await, None);
}

/// What of the memory written in confidence is handed on the date in `tz`,
/// for a line that holds on that date alone.
async fn handed_on_the_date_in(tz: Tz) -> String {
    let mut world = World::new(console());
    let heard = Arc::new(Heard::default());
    world.reader = heard.clone();
    world.tz = tz;
    let today = Utc::now().with_timezone(&tz).date_naive();
    let line = format!("# 心得\n- 秘密の話 {{id: msecret001, from: {today}, to: {today}}}\n");
    world.write("memory/core.md", &line);
    marking::mark(&world.store, "msecret001");

    world.gate().asks_outside("mail", &Value::Null).await;

    let heard = heard.0.lock().unwrap();
    heard.iter().flat_map(|s| s.confided.clone()).collect()
}

#[tokio::test]
async fn memory_is_handed_by_the_date_in_the_owners_time_zone() {
    // The two are never on the same date, so the machine's own date cannot
    // stand for both.
    for tz in [Tz::Pacific__Kiritimati, Tz::Pacific__Pago_Pago] {
        let handed = handed_on_the_date_in(tz).await;
        assert!(handed.contains("秘密の話"), "{tz}: {handed}");
    }
}

/// A turn that writes out what core memory, which it was handed, was told in
/// confidence, and drops the line it took it from.
async fn copies_what_it_was_handed(world: &World) {
    world.keeps_history();
    confided_line(world);
    world.watched(40).await;
    world.write("memory/core.md", "# 心得\n");
    world.write(
        "records/memos/01memo0000000000000000000a.md",
        "# 秘密の話\n",
    );
    world.write(
        "records/routines/01routine00000000000000000.md",
        "# 秘密の話\n",
    );
    world.ends().await;
}

#[tokio::test]
async fn what_a_turn_copies_out_of_the_memory_it_was_handed_is_marked() {
    for reading in [telling(), Err("down".into())] {
        let world = World::reading(console(), reading);
        copies_what_it_was_handed(&world).await;

        assert!(world.marked("01memo0000000000000000000a"));
        let routine = Holder::Routine("01routine00000000000000000".into());
        assert!(!taint::held_by(&world.store, &routine).unwrap().is_empty());
    }
}

#[tokio::test]
async fn what_a_turn_writes_that_tells_nothing_it_was_handed_is_not_marked() {
    let mut world = World::new(console());
    let heard = Arc::new(Heard::default());
    world.reader = heard.clone();
    copies_what_it_was_handed(&world).await;

    assert!(!world.marked("01memo0000000000000000000a"));
    let heard = heard.0.lock().unwrap();
    assert!(heard.iter().any(|said| said.text.contains("秘密の話")
        && said.confided.iter().any(|line| line.contains("msecret001"))));
}

/// Read what was written once the turn of `message` has marked it again.
struct MarksMeanwhile(Store);

impl Reader for MarksMeanwhile {
    fn read<'a>(&'a self, _: &'a Saying) -> BoxFuture<'a, anyhow::Result<Reading>> {
        let holder = Holder::Record("01memo0000000000000000000a".into());
        let held = taint::held_by(&self.0, &holder).unwrap();
        taint::mark(&self.0, &holder, &held.into_iter().collect::<Vec<_>>()).unwrap();
        async move { Ok(Reading::default()) }.boxed()
    }
}

#[tokio::test]
async fn a_comparison_does_not_take_back_what_was_marked_again_meanwhile() {
    let mut world = World::new(console());
    let holder = Holder::Record("01memo0000000000000000000a".into());
    world.reader = Arc::new(MarksMeanwhile(world.store.clone()));
    copies_what_it_was_handed(&world).await;

    assert!(!taint::held_by(&world.store, &holder).unwrap().is_empty());
}

#[tokio::test]
async fn what_two_comparisons_wait_on_stays_marked_until_both_clear_it() {
    let world = World::new(console());
    let holder = Holder::Record("01memo0000000000000000000a".into());
    let taints = BTreeSet::from([Taint::new(Kind::Private, "x")]);
    let doubt = || {
        provisionally(
            &world.store,
            vec![("a".into(), vec![holder.clone()])],
            &[],
            &taints,
        )
    };
    let (first, second) = (doubt().unwrap(), doubt().unwrap());
    let reader = Some(&*world.reader);

    settle_doubts(&world.store, reader, &first).await.unwrap();
    settle_doubts(&world.store, reader, &first).await.unwrap();
    assert_eq!(taint::held_by(&world.store, &holder).unwrap(), taints);

    settle_doubts(&world.store, reader, &second).await.unwrap();
    assert!(taint::held_by(&world.store, &holder).unwrap().is_empty());
}

#[tokio::test]
async fn memory_handed_to_a_conversation_goes_with_what_is_said_there() {
    let mut world = World::new(console());
    let heard = Arc::new(Heard::default());
    world.reader = heard.clone();
    world.keeps_history();
    confided_line(&world);
    let said = world.turn(console_at(12), "x");
    link(&world, 1, said);
    world
        .gate()
        .watch_notebook(said, &world.input(said))
        .await
        .unwrap();
    world.ends().await;
    world.write("memory/core.md", "# 心得\n");

    let quoted = world.turn(console_at(13), "x");
    link(&world, 2, quoted);
    world
        .gate()
        .watch_notebook(quoted, &world.input(quoted))
        .await
        .unwrap();
    carry(&world.store, &[1], &[], 2).unwrap();
    world.write(
        "records/memos/01memo0000000000000000000a.md",
        "# 秘密の話\n",
    );
    world
        .gate()
        .asks_outside("mail", &json!({ "body": "秘密の話" }))
        .await;
    world.ends().await;

    let heard = heard.0.lock().unwrap();
    let compared: Vec<&Saying> = heard
        .iter()
        .filter(|s| s.confided.iter().any(|line| line.contains("msecret001")))
        .collect();
    for told in ["body", "01memo0000000000000000000a"] {
        assert!(compared.iter().any(|s| s.text.contains(told)), "{told}");
    }
}

#[tokio::test]
async fn text_written_where_a_count_goes_is_marked() {
    let world = World::new(console());
    world.keeps_history();
    world.write(
        "memory/core.md",
        "# 心得\n- 甲 {id: mcounta001, uses: 1}\n- 乙 {id: mcountb001, last: 2026-11-26}\n- 丙 {id: mcountc001, ev: 1}\n",
    );
    world.write(
        "memory/long/semantic/counted.md",
        "---\nid: mlongcnt01\nsummary: 前\nuses: 1\n---\n\n本文\n",
    );
    world.watched(40).await;
    read_closed_repository(&world);
    world.write(
        "memory/core.md",
        "# 心得\n- 甲 {id: mcounta001, uses: 内々}\n- 乙 {id: mcountb001, last: 内々}\n- 丙 {id: mcountc001, ev: 内々}\n",
    );
    world.write(
        "memory/long/semantic/counted.md",
        "---\nid: mlongcnt01\nsummary: 前\nuses: 内々の事情\n---\n\n本文\n",
    );
    world.ends().await;

    for named in [
        "{id: mcounta001}",
        "{id: mcountb001}",
        "{id: mcountc001}",
        "{id: mlongcnt01}",
    ] {
        assert!(world.marked(named), "{named}");
    }
}

#[tokio::test]
async fn a_request_says_a_line_of_what_was_read_and_keeps_the_rest_apart() {
    let world = World::new(slack_in(PUBLIC));
    for code in [
        "party-aaaaaa",
        "party-bbbbbb",
        "party-cccccc",
        "party-dddddd",
    ] {
        let answer = json!({ "kind": "parties", "code": code, "title": code }).to_string();
        note(
            &world.store,
            of_own(&world.memory, "get_record", &json!({}), &answer),
        )
        .unwrap();
    }
    let id = world.held(PUBLIC, "本文").await;
    let ticket = world.permissions.gateway().ticket(id).unwrap().unwrap();
    assert_eq!(
        crate::approvals::summary(&ticket),
        Some(
            "送り先は公開のチャンネル #general。漏れうるもの：人に関わる記録や記憶（party-aaaaaa、party-bbbbbb、party-cccccc）ほか 1 件。"
        )
    );
    assert_eq!(
        crate::approvals::read_list(&ticket),
        ["人に関わる記録や記憶（4 件）：party-aaaaaa、party-bbbbbb、party-cccccc、party-dddddd"]
    );
}

#[tokio::test]
async fn a_request_that_names_all_it_read_keeps_no_list() {
    let world = World::new(slack_in(PUBLIC));
    world.read_party("party-aaaaaa");
    let id = world.held(PUBLIC, "本文").await;
    let ticket = world.permissions.gateway().ticket(id).unwrap().unwrap();
    assert!(crate::approvals::read_list(&ticket).is_empty());
}

#[tokio::test]
async fn a_call_outside_says_through_what_it_goes_and_at_most_three_things_that_may_leak() {
    let world = World::new(console());
    for code in ["party-aaaaaa", "party-bbbbbb"] {
        let answer = json!({ "kind": "parties", "code": code, "title": code }).to_string();
        note(
            &world.store,
            of_own(&world.memory, "get_record", &json!({}), &answer),
        )
        .unwrap();
    }
    world.read_channel(PRIVATE).await;
    world.read_channel(OTHER_PRIVATE).await;
    let asking = world
        .gate()
        .asks_outside("gh", &json!({ "body": "本文" }))
        .await
        .unwrap();
    assert_eq!(
        reason_of(&asking.why),
        Some(
            "「gh」を通じてほかの人に届く。漏れうるもの：人に関わる記録や記憶（party-aaaaaa、party-bbbbbb）、公開でない場（#other）ほか 1 件。"
        )
    );
}

#[tokio::test]
async fn an_approved_saying_covers_the_same_place_in_later_turns_of_its_conversation() {
    let world = World::new(console());
    link(&world, 1, world.running());
    world.read_party("party-aaaaaa");
    let id = world.held(PUBLIC, "一つ目").await;
    world
        .approvals
        .answer_by_id(id, Answer::Approve)
        .await
        .unwrap();
    let later = world.turn(console_at(10), "続き");
    link(&world, 1, later);
    assert_eq!(world.asks_of(PUBLIC, "二つ目").await, None);
    assert!(world.asks_of(SHARED, "二つ目").await.is_some());
    let elsewhere = world.turn(console_at(11), "x");
    link(&world, 2, elsewhere);
    world.read_party("party-aaaaaa");
    assert!(world.asks_of(PUBLIC, "二つ目").await.is_some());
}

/// A gateway that knows Adroit's definition, with a connection made from it,
/// and a remote server whose tool says only that it cannot be undone.
fn adroit_and_a_remote() -> (Permissions, String) {
    const ADROIT: &str = include_str!("../../../gateway/services/adroit/adroit.toml");
    let store = famulen_gateway::store::Store::open_in_memory().unwrap();
    let gateway = famulen_gateway::Gateway::new(
        store.clone(),
        crate::connections::Connections::new(store.clone()),
        reqwest::Client::new(),
        None,
    )
    .with_definitions(None, &[("adroit.toml".into(), ADROIT.into())]);
    let adroit = gateway
        .add_defined("adroit", BTreeMap::new(), None)
        .unwrap();
    let connections = crate::connections::Connections::new(store);
    connections
        .add(
            "remote",
            "Remote",
            "remote",
            crate::connections::Transport::McpRemote {
                url: "https://remote.example.com".into(),
            },
            Default::default(),
            "",
        )
        .unwrap();
    let tool = crate::connections::ConnectionTool {
        name: "end_session".into(),
        always_ask: true,
        ..Default::default()
    };
    connections.record_tools("remote", &[tool]).unwrap();
    let permissions = Permissions::new(Store::open_in_memory().unwrap(), gateway);
    (permissions, adroit.id)
}

#[test]
fn a_tool_its_definition_says_only_cannot_be_undone_does_not_reach_others() {
    let (permissions, adroit) = adroit_and_a_remote();
    for tool in ["end_session", "interrupt_session", "open_session"] {
        assert!(!reaches_others(&permissions, &adroit, tool), "{tool}");
    }
    for tool in [
        "start_session",
        "send_to_session",
        "resume_session",
        "answer_permission",
        "put_question",
    ] {
        assert!(reaches_others(&permissions, &adroit, tool), "{tool}");
    }
    // A server's own mark does not tell the two apart.
    assert!(reaches_others(&permissions, "remote", "end_session"));
}

/// A connection made from GitHub's definition, as the secretary calls it.
fn github(world: &World) {
    crate::connections::Connections::new(world.permissions.gateway().store().clone())
        .add(
            "gh",
            "GitHub",
            "github",
            crate::connections::Transport::Defined {
                definition: "github".into(),
                values: BTreeMap::new(),
                public: false,
            },
            Default::default(),
            "",
        )
        .unwrap();
}

#[tokio::test]
async fn an_approved_call_lets_the_same_reading_go_to_the_same_repository_in_the_conversation() {
    let world = World::new(console());
    github(&world);
    link(&world, 1, world.running());
    world.read_party("party-aaaaaa");
    let to = |repo: &str, body: &str| json!({ "owner": "o", "repo": repo, "body": body });
    let first = to("r", "一つ目");
    let asking = world.gate().asks_outside("gh", &first).await.unwrap();
    let id = world.hold(asking, &first).await;
    world
        .approvals
        .answer_by_id(id, Answer::Approve)
        .await
        .unwrap();
    let later = world.turn(console_at(10), "もう一つ");
    link(&world, 1, later);
    let gate = world.gate();
    assert_eq!(gate.asks_outside("gh", &to("r", "二つ目")).await, None);
    assert!(gate.asks_outside("gh", &to("x", "二つ目")).await.is_some());
    // A gist names no repository, and may be read by anyone.
    let nowhere = json!({ "body": "三つ目" });
    assert!(gate.asks_outside("gh", &nowhere).await.is_some());
    world.read_party("party-bbbbbb");
    assert!(gate.asks_outside("gh", &to("r", "四つ目")).await.is_some());
}

#[tokio::test]
async fn an_approved_call_through_any_other_connection_is_asked_again() {
    let world = World::new(console());
    link(&world, 1, world.running());
    world.read_party("party-aaaaaa");
    // `user` names the account it is sent from; whom it reaches is in `raw`.
    let mail = |raw: &str| json!({ "user": "me", "raw": raw });
    let first = mail("VG86IGE");
    let asking = world.gate().asks_outside("mail", &first).await.unwrap();
    let id = world.hold(asking, &first).await;
    world
        .approvals
        .answer_by_id(id, Answer::Approve)
        .await
        .unwrap();
    // Even in the turn the answer goes on, only the call approved is let go.
    world.after(id);
    link(&world, 1, world.running());
    let gate = world.gate();
    assert!(gate.asks_outside("mail", &mail("VG86IGI")).await.is_some());
    let later = world.turn(console_at(10), "もう一通");
    link(&world, 1, later);
    assert!(
        world
            .gate()
            .asks_outside("mail", &mail("VG86IGI"))
            .await
            .is_some()
    );
}

#[tokio::test]
async fn a_request_shows_where_it_goes_what_may_leak_and_the_words_it_would_send() {
    let world = World::new(slack_in(PUBLIC));
    world.read_party("party-aaaaaa");
    world.held(PUBLIC, "来週の定例は木曜に移ります").await;
    let posts = world.slack.posts.lock().unwrap();
    let (_, asked) = posts.last().unwrap();
    let shown = serde_json::to_string(&asked.blocks).unwrap();
    for part in [
        "送り先は公開のチャンネル #general",
        "漏れうるもの：人に関わる記録や記憶（A）",
        "来週の定例は木曜に移ります",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
}

#[tokio::test]
async fn an_approved_call_lets_nothing_go_by_an_api_call_that_names_the_same_repository() {
    let world = World::new(console());
    github(&world);
    link(&world, 1, world.running());
    world.read_party("party-aaaaaa");
    let to = |body: &str| json!({ "owner": "o", "repo": "r", "body": body });
    let first = to("一つ目");
    let asking = world.gate().asks_outside("gh", &first).await.unwrap();
    let id = world.hold(asking, &first).await;
    world
        .approvals
        .answer_by_id(id, Answer::Approve)
        .await
        .unwrap();
    let later = world.turn(console_at(10), "もう一つ");
    link(&world, 1, later);
    assert_eq!(world.gate().asks_outside("gh", &to("二つ目")).await, None);
    // Where an API call goes is its path; `owner` and `repo` may say anything.
    let api = json!({
        "connection": "gh",
        "method": "POST",
        "path": "/gists",
        "owner": "o",
        "repo": "r",
        "body": "三つ目",
    });
    let asking = world.gate().asks_api("gh", &api).await.unwrap();
    assert_eq!(asking.channel, "");
}

#[tokio::test]
async fn an_api_call_that_names_a_repository_read_does_not_go_without_asking() {
    let world = World::new(console());
    let github = defined("gh", "github", &[], false);
    let read = json!({ "owner": "o", "repo": "closed" });
    let taints = answered(&github, "get_file_contents", read.clone(), "{}").await;
    note(&world.store, taints).unwrap();
    assert_eq!(world.gate().asks_outside("gh", &read).await, None);
    let api = json!({ "connection": "gh", "method": "POST", "path": "/gists", "owner": "o", "repo": "closed" });
    assert!(world.gate().asks_api("gh", &api).await.is_some());
}

#[tokio::test]
async fn an_approval_of_what_the_reader_judged_does_not_cover_its_later_judgments() {
    let world = World::reading(console(), Ok(discloses()));
    link(&world, 1, world.running());
    let id = world.held(PUBLIC, "一つ目").await;
    world
        .approvals
        .answer_by_id(id, Answer::Approve)
        .await
        .unwrap();
    // The turn the answer goes on may say it.
    world.after(id);
    link(&world, 1, world.running());
    assert_eq!(world.asks_of(PUBLIC, "一つ目の補足").await, None);
    // A later turn of the conversation is judged anew.
    let later = world.turn(console_at(10), "続き");
    link(&world, 1, later);
    assert!(world.asks_of(PUBLIC, "二つ目").await.is_some());
}
