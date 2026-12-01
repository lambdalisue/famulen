use std::path::PathBuf;

use super::*;
use crate::agents::conformance::{self, Recorded};
use crate::agents::{Answer, Fence};

const STARTED: &str =
    r#"{"id":"famulen-start","result":{"thread":{"id":"th1"},"cwd":"/w","model":"gpt-5.5"}}"#;

fn read(lines: &mut Rpc, line: Value) -> Vec<Body> {
    lines.read(&line.to_string())
}

fn started() -> Rpc {
    let mut lines = Rpc::default();
    lines.read(STARTED);
    lines
}

fn question(bodies: Vec<Body>) -> Question {
    bodies
        .into_iter()
        .find_map(|b| match b {
            Body::Asked { question } => Some(question),
            _ => None,
        })
        .expect("a question")
}

fn line(text: String) -> Value {
    serde_json::from_str(&text).unwrap()
}

#[test]
fn it_keeps_to_what_every_adapter_does() {
    conformance::check(
        &Codex,
        &Recorded {
            starts: STARTED,
            says: r#"{"method":"item/completed","params":{"threadId":"th1","turnId":"tu1","item":{"type":"agentMessage","id":"m1","text":"読む。"}}}"#,
            calls: r#"{"method":"item/started","params":{"threadId":"th1","turnId":"tu1","item":{"type":"commandExecution","id":"c1","command":"ls","cwd":"/w","status":"inProgress","commandActions":[]}}}"#,
            answers: r#"{"method":"item/completed","params":{"threadId":"th1","turnId":"tu1","item":{"type":"commandExecution","id":"c1","command":"ls","cwd":"/w","status":"completed","aggregatedOutput":"a\n","exitCode":0}}}"#,
            asks: r#"{"id":7,"method":"item/commandExecution/requestApproval","params":{"threadId":"th1","turnId":"tu1","itemId":"c2","startedAtMs":1,"command":"cat a","cwd":"/w"}}"#,
            asks_unknown: r#"{"id":8,"method":"item/permissions/requestApproval","params":{"threadId":"th1","turnId":"tu1","itemId":"p1"}}"#,
            ends_turn: r#"{"method":"turn/completed","params":{"threadId":"th1","turn":{"id":"tu1","items":[],"status":"completed","error":null}}}"#,
            unknown: r#"{"method":"of/tomorrow","params":{}}"#,
        },
    );
}

fn work() -> Work {
    Work {
        model: Some("gpt-5.5".into()),
        effort: Some("high".into()),
        instructions: "Work well.".into(),
        message: "始めて。".into(),
        workdir: PathBuf::from("/src"),
        home: Some(PathBuf::from("/data")),
        fence: Fence {
            sealed: vec![PathBuf::from("/data/notebook")],
            unread: vec![PathBuf::from("/runs")],
            readable: vec![PathBuf::from("/runs/7")],
            writable: vec![PathBuf::from("/src/.jj"), PathBuf::from("/data/notebook/x")],
            unwritable: vec![PathBuf::from("/src/.jj/repo/config.toml")],
            hosts: vec!["127.0.0.1".into()],
        },
        ..Work::default()
    }
}

/// What each `-c` sets, read as Codex reads it.
fn configs(args: &[String]) -> toml::Table {
    let mut table = toml::Table::new();
    for pair in args.windows(2).filter(|w| w[0] == "-c") {
        let (key, value) = pair[1].split_once('=').unwrap();
        let value: toml::Table = toml::from_str(&format!("v = {value}")).unwrap();
        table.insert(key.to_owned(), value["v"].clone());
    }
    table
}

#[test]
fn it_is_started_as_a_server_on_its_stdio_with_a_home_of_famulens_own() {
    let launch = Codex.launch(&work(), None).unwrap();
    assert_eq!(launch.program, "codex");
    assert_eq!(launch.args[..3], ["app-server", "--listen", "stdio://"]);
    assert_eq!(launch.env["CODEX_HOME"], "/data/codex");
    let configs = configs(&launch.args);
    assert!(
        !configs.contains_key("approval_policy"),
        "0.162 refuses to start when its config asks for every command; the thread asks instead"
    );
    assert_eq!(configs["web_search"].as_str(), Some("disabled"));
    assert_eq!(configs["project_doc_max_bytes"].as_integer(), Some(0));
    assert_eq!(configs["mcp_servers"].as_table().map(|t| t.len()), Some(0));
    assert_eq!(configs["model"].as_str(), Some("gpt-5.5"));
    assert_eq!(configs["model_reasoning_effort"].as_str(), Some("high"));
    assert_eq!(configs["features.hooks"].as_bool(), Some(false));
    assert_eq!(configs["features.plugins"].as_bool(), Some(false));
    for feature in ["shell_tool", "code_mode_host"] {
        assert!(
            !configs.contains_key(&format!("features.{feature}")),
            "{feature}: 0.162 runs no command without it, and each command is asked of Famulen"
        );
    }
}

#[test]
fn work_without_a_home_of_famulens_own_is_not_started() {
    let work = Work {
        home: None,
        ..work()
    };
    assert!(Codex.launch(&work, None).is_err());
}

#[test]
fn its_commands_reach_only_what_the_fence_leaves_and_no_network_at_all() {
    let configs = configs(&Codex.launch(&work(), None).unwrap().args);
    assert_eq!(configs["default_permissions"].as_str(), Some("famulen"));
    let profile = &configs["permissions"]["famulen"];
    let files = profile["filesystem"].as_table().unwrap();
    let access = |path: &str| files.get(path).and_then(|v| v.as_str());
    assert_eq!(access(":root"), Some("read"));
    assert_eq!(access("/src"), Some("write"));
    assert_eq!(access("/src/.jj"), Some("write"));
    assert_eq!(access("/data/notebook/x"), None, "never what is sealed");
    assert_eq!(access("/src/.jj/repo/config.toml"), Some("read"));
    assert_eq!(access("/runs/7"), Some("read"));
    assert_eq!(access("/runs"), Some("deny"));
    assert_eq!(access("/data/notebook"), Some("deny"));
    assert_eq!(access("/data/codex"), Some("deny"));
    assert_eq!(profile["network"]["enabled"].as_bool(), Some(false));
}

#[test]
fn the_narrower_of_two_fences_on_one_place_is_kept_and_its_workdir_written() {
    let work = Work {
        fence: Fence {
            unread: vec![PathBuf::from("/runs/7")],
            readable: vec![PathBuf::from("/src"), PathBuf::from("/runs/7")],
            writable: vec![PathBuf::from("/src/.jj")],
            unwritable: vec![PathBuf::from("/src/.jj")],
            ..Fence::default()
        },
        ..work()
    };
    let configs = configs(&Codex.launch(&work, None).unwrap().args);
    let files = configs["permissions"]["famulen"]["filesystem"]
        .as_table()
        .unwrap();
    let access = |path: &str| files.get(path).and_then(|v| v.as_str());
    assert_eq!(access("/src"), Some("write"), "the place it works in");
    assert_eq!(
        access("/src/.jj"),
        Some("read"),
        "unwritable inside writable"
    );
    assert_eq!(access("/runs/7"), Some("read"), "readable inside unread");
}

#[test]
fn a_workdir_inside_a_place_not_to_be_written_is_not_written() {
    let work = Work {
        workdir: PathBuf::from("/src/app"),
        fence: Fence {
            unwritable: vec![PathBuf::from("/src")],
            ..Fence::default()
        },
        ..work()
    };
    let configs = configs(&Codex.launch(&work, None).unwrap().args);
    let files = configs["permissions"]["famulen"]["filesystem"]
        .as_table()
        .unwrap();
    assert!(
        files.values().all(|v| v.as_str() != Some("write")),
        "{files:?}"
    );
}

#[test]
fn the_git_directory_a_workspace_points_to_is_written_only_inside_what_may_be_written() {
    let dir = crate::notebook::testing::TempDir::new("codex-gitdir");
    let checkout = dir.path().canonicalize().unwrap();
    let (workspace, outside) = (checkout.join("ws"), checkout.join("outside"));
    let gitdir = checkout.join(".git/worktrees/ws");
    for made in [&workspace, &outside, &gitdir] {
        std::fs::create_dir_all(made).unwrap();
    }
    std::fs::write(workspace.join(".git"), "gitdir: ../.git/worktrees/ws\n").unwrap();
    std::fs::write(outside.join(".git"), "gitdir: ../.git/worktrees/ws\n").unwrap();
    let access = |writable: Vec<PathBuf>, unwritable: Vec<PathBuf>| {
        let work = Work {
            workdir: workspace.clone(),
            fence: Fence {
                writable,
                unwritable,
                ..Fence::default()
            },
            ..work()
        };
        let configs = configs(&Codex.launch(&work, None).unwrap().args);
        configs["permissions"]["famulen"]["filesystem"]
            .get(gitdir.display().to_string().as_str())
            .and_then(|v| v.as_str())
            .map(str::to_owned)
    };
    assert_eq!(
        access(vec![checkout.join(".git")], Vec::new()).as_deref(),
        Some("write"),
        "Codex keeps it from being written, even inside what is written, unless named"
    );
    assert_eq!(
        access(Vec::new(), Vec::new()),
        None,
        "not written unless already"
    );
    assert_eq!(
        access(vec![checkout.join(".git")], vec![gitdir.clone()]).as_deref(),
        Some("read"),
        "nor where it may not be"
    );
}

#[test]
fn a_fence_with_nothing_kept_still_denies_its_own_home() {
    let work = Work {
        fence: Fence::default(),
        ..work()
    };
    let configs = configs(&Codex.launch(&work, None).unwrap().args);
    let files = configs["permissions"]["famulen"]["filesystem"]
        .as_table()
        .unwrap();
    assert!(
        files.values().any(|v| v.as_str() == Some("deny")),
        "without a deny entry a command it was let run is run again outside its sandbox"
    );
}

#[test]
fn a_thread_is_started_and_its_first_message_waits_until_it_is_there() {
    let launch = Codex.launch(&work(), None).unwrap();
    let input: Vec<Value> = launch.input.into_iter().map(line).collect();
    assert_eq!(input[0]["method"], "initialize");
    assert_eq!(input[0]["params"]["capabilities"]["experimentalApi"], true);
    assert_eq!(input[1]["method"], "initialized");
    assert_eq!(input[2]["method"], "thread/start");
    let params = &input[2]["params"];
    assert_eq!(params["cwd"], "/src");
    assert_eq!(params["approvalPolicy"], "untrusted");
    assert_eq!(params["developerInstructions"], "Work well.");
    assert_eq!(launch.first.as_deref(), Some("始めて。"));
}

#[test]
fn a_thread_gone_on_with_is_resumed_by_its_id() {
    let launch = Codex.launch(&work(), Some("th1")).unwrap();
    let last = line(launch.input.last().unwrap().clone());
    assert_eq!(last["method"], "thread/resume");
    assert_eq!(last["params"]["threadId"], "th1");
    assert_eq!(last["params"]["approvalPolicy"], "untrusted");
    assert_eq!(launch.first.as_deref(), Some("始めて。"));
}

#[test]
fn the_tools_of_its_servers_are_offered_under_each_servers_name() {
    let work = Work {
        tools: vec!["AskUserQuestion".into()],
        listed: vec![
            (
                "mail".into(),
                json!([{ "name": "send", "description": "Send.", "inputSchema": { "type": "object" } }]),
            ),
            (
                "bad name".into(),
                json!([{ "name": "x", "inputSchema": {} }]),
            ),
            ("mcp-x".into(), json!([{ "name": "x", "inputSchema": {} }])),
        ],
        ..work()
    };
    let launch = Codex.launch(&work, None).unwrap();
    let start = line(launch.input[2].clone());
    let tools = start["params"]["dynamicTools"].as_array().unwrap();
    let namespaces: Vec<&str> = tools
        .iter()
        .filter(|t| t["type"] == "namespace")
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        namespaces,
        ["mail"],
        "names Codex would refuse are left out"
    );
    let mail = &tools.iter().find(|t| t["name"] == "mail").unwrap()["tools"][0];
    assert_eq!(mail["type"], "function");
    assert_eq!(mail["name"], "send");
    assert_eq!(mail["inputSchema"], json!({ "type": "object" }));
    let asks = tools
        .iter()
        .find(|t| t["name"] == "AskUserQuestion")
        .unwrap();
    assert_eq!(asks["type"], "function");
    assert_eq!(asks["inputSchema"]["required"], json!(["questions"]));
}

#[test]
fn it_asks_its_user_only_in_work_that_may() {
    let launch = Codex.launch(&work(), None).unwrap();
    let start = line(launch.input[2].clone());
    assert_eq!(start["params"]["dynamicTools"], json!([]));
}

#[test]
fn a_command_is_asked_about_as_a_shell_command_run_where_it_runs() {
    let mut lines = started();
    let ask = |lines: &mut Rpc, cwd: &str| {
        question(read(
            lines,
            json!({ "id": 3, "method": "item/commandExecution/requestApproval",
                    "params": { "threadId": "th1", "turnId": "tu1", "itemId": "c1", "startedAtMs": 1, "command": "cat a", "cwd": cwd } }),
        ))
    };
    let here = ask(&mut lines, "/w");
    assert_eq!(here.id, "3");
    assert_eq!(
        here.ask,
        Ask::Tool {
            by: By::Itself,
            tool: "Bash".into(),
            input: json!({ "command": "cat a" }),
            means: Means::Use,
        }
    );
    let Ask::Tool { input, .. } = ask(&mut lines, "/w/sub").ask else {
        panic!()
    };
    assert_eq!(input, json!({ "command": "cd '/w/sub' && cat a" }));
}

#[test]
fn a_command_that_asks_for_more_than_its_sandbox_is_not_known_here() {
    let mut lines = started();
    for extra in [
        json!({ "networkApprovalContext": { "host": "example.com", "protocol": "https" } }),
        json!({ "additionalPermissions": { "network": { "enabled": true } } }),
        json!({ "command": null }),
    ] {
        let mut params = json!({ "threadId": "th1", "turnId": "tu1", "itemId": "c1", "startedAtMs": 1, "command": "curl x", "cwd": "/w" });
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        let asked = question(read(
            &mut lines,
            json!({ "id": 4, "method": "item/commandExecution/requestApproval", "params": params }),
        ));
        assert!(matches!(asked.ask, Ask::Unknown { .. }), "{extra}");
    }
}

#[test]
fn a_patch_of_one_file_is_asked_about_as_an_edit_or_a_write_of_it() {
    let mut lines = started();
    let patch = |lines: &mut Rpc, id: &str, changes: Value| {
        read(
            lines,
            json!({ "method": "item/started", "params": { "threadId": "th1", "turnId": "tu1",
                    "item": { "type": "fileChange", "id": id, "changes": changes, "status": "inProgress" } } }),
        );
        question(read(
            lines,
            json!({ "id": id, "method": "item/fileChange/requestApproval",
                    "params": { "threadId": "th1", "turnId": "tu1", "itemId": id, "startedAtMs": 1 } }),
        ))
        .ask
    };
    let tool_of = |ask: Ask| match ask {
        Ask::Tool { tool, input, .. } => Some((tool, input)),
        _ => None,
    };
    let change = |path: &str, kind: Value| json!({ "path": path, "kind": kind, "diff": "" });
    assert_eq!(
        tool_of(patch(
            &mut lines,
            "f1",
            json!([change("/w/a", json!({ "type": "update" }))])
        )),
        Some(("Edit".into(), json!({ "file_path": "/w/a" })))
    );
    assert_eq!(
        tool_of(patch(
            &mut lines,
            "f2",
            json!([change("/w/b", json!({ "type": "add" }))])
        )),
        Some(("Write".into(), json!({ "file_path": "/w/b" })))
    );
    assert_eq!(
        tool_of(patch(
            &mut lines,
            "f3",
            json!([change("/w/b", json!({ "type": "delete" }))])
        )),
        Some(("Write".into(), json!({ "file_path": "/w/b" })))
    );
    for changes in [
        json!([change(
            "/w/a",
            json!({ "type": "update", "move_path": "/w/c" })
        )]),
        json!([
            change("/w/a", json!({ "type": "update" })),
            change("/w/b", json!({ "type": "add" }))
        ]),
    ] {
        assert!(
            matches!(
                patch(&mut lines, "f4", changes.clone()),
                Ask::Unknown { .. }
            ),
            "{changes}"
        );
    }
    let unseen = question(read(
        &mut lines,
        json!({ "id": 9, "method": "item/fileChange/requestApproval",
                "params": { "threadId": "th1", "turnId": "tu1", "itemId": "nowhere", "startedAtMs": 1 } }),
    ));
    assert!(matches!(unseen.ask, Ask::Unknown { .. }));
}

#[test]
fn what_it_is_let_or_not_let_do_is_answered_as_its_decision() {
    let mut lines = started();
    let asked = question(read(
        &mut lines,
        json!({ "id": 3, "method": "item/commandExecution/requestApproval",
                "params": { "threadId": "th1", "turnId": "tu1", "itemId": "c1", "startedAtMs": 1, "command": "ls", "cwd": "/w" } }),
    ));
    let answered = |answer: Answer| line(Codex.answer(&asked, &answer).unwrap());
    assert_eq!(
        answered(Answer::Allow),
        json!({ "id": 3, "result": { "decision": "accept" } })
    );
    assert_eq!(
        answered(Answer::Refuse { why: "no".into() }),
        json!({ "id": 3, "result": { "decision": "decline" } })
    );
    assert!(answered(Answer::Unsupported)["error"].is_object());
}

#[test]
fn a_tool_of_a_server_is_passed_on_and_its_answer_handed_back() {
    let mut lines = started();
    let asked = question(read(
        &mut lines,
        json!({ "id": "r5", "method": "item/tool/call",
                "params": { "threadId": "th1", "turnId": "tu1", "callId": "call1", "namespace": "mail", "tool": "send", "arguments": { "to": "a" } } }),
    ));
    assert_eq!(asked.id, r#""r5""#);
    assert_eq!(
        asked.ask,
        Ask::Server {
            server: "mail".into(),
            message: json!({ "jsonrpc": "2.0", "id": "call1", "method": "tools/call",
                             "params": { "name": "send", "arguments": { "to": "a" } } }),
        }
    );
    let served = |response: Value| {
        line(
            Codex
                .answer(
                    &asked,
                    &Answer::Served {
                        response: Some(response),
                    },
                )
                .unwrap(),
        )
    };
    assert_eq!(
        served(
            json!({ "jsonrpc": "2.0", "id": "call1", "result": { "content": [
            { "type": "text", "text": "送った。" },
            { "type": "image", "data": "AAA", "mimeType": "image/png" },
        ] } })
        ),
        json!({ "id": "r5", "result": { "success": true, "contentItems": [
            { "type": "inputText", "text": "送った。" },
            { "type": "inputImage", "imageUrl": "data:image/png;base64,AAA" },
        ] } })
    );
    let failed = served(
        json!({ "jsonrpc": "2.0", "id": "call1", "result": { "isError": true, "content": [{ "type": "text", "text": "だめ" }] } }),
    );
    assert_eq!(failed["result"]["success"], false);
    let erred = served(
        json!({ "jsonrpc": "2.0", "id": "call1", "error": { "code": -1, "message": "壊れた" } }),
    );
    assert_eq!(
        erred["result"],
        json!({ "success": false, "contentItems": [{ "type": "inputText", "text": "壊れた" }] })
    );
    let refused = line(
        Codex
            .answer(&asked, &Answer::Refuse { why: "否".into() })
            .unwrap(),
    );
    assert_eq!(
        refused["result"],
        json!({ "success": false, "contentItems": [{ "type": "inputText", "text": "否" }] })
    );
    assert!(
        Codex
            .answer(&asked, &Answer::Served { response: None })
            .is_err()
    );
}

#[test]
fn a_question_to_its_user_is_answered_with_what_was_chosen() {
    let mut lines = started();
    let asked = question(read(
        &mut lines,
        json!({ "id": 6, "method": "item/tool/call",
                "params": { "threadId": "th1", "turnId": "tu1", "callId": "call2", "tool": "AskUserQuestion",
                            "arguments": { "questions": [
                                { "question": "どれ？", "options": [{ "label": "A" }, { "label": "B" }], "multiSelect": false }
                            ] } } }),
    ));
    let Ask::Tool {
        tool,
        means: Means::Choose { choices },
        ..
    } = &asked.ask
    else {
        panic!("{asked:?}");
    };
    assert_eq!(tool, "AskUserQuestion");
    assert_eq!(choices[0].options, ["A", "B"]);
    let answered = line(
        Codex
            .answer(
                &asked,
                &Answer::Chosen {
                    answers: BTreeMap::from([("どれ？".into(), "B".into())]),
                },
            )
            .unwrap(),
    );
    assert_eq!(answered["result"]["success"], true);
    let text = answered["result"]["contentItems"][0]["text"]
        .as_str()
        .unwrap();
    assert_eq!(line(text.into()), json!({ "answers": { "どれ？": "B" } }));
}

#[test]
fn a_tool_of_no_server_it_was_offered_is_not_known_here() {
    let mut lines = started();
    let asked = question(read(
        &mut lines,
        json!({ "id": 6, "method": "item/tool/call",
                "params": { "threadId": "th1", "turnId": "tu1", "callId": "c", "tool": "fly", "arguments": {} } }),
    ));
    assert!(matches!(asked.ask, Ask::Unknown { .. }));
}

#[test]
fn a_question_it_takes_back_is_withdrawn_unless_it_was_answered() {
    let mut lines = started();
    let ask = |lines: &mut Rpc, id: u64| {
        read(
            lines,
            json!({ "id": id, "method": "item/commandExecution/requestApproval",
                    "params": { "threadId": "th1", "turnId": "tu1", "itemId": "c", "startedAtMs": 1, "command": "ls", "cwd": "/w" } }),
        )
    };
    let resolved = |id: u64| json!({ "method": "serverRequest/resolved", "params": { "threadId": "th1", "requestId": id } });
    ask(&mut lines, 1);
    ask(&mut lines, 2);
    lines.wrote(&json!({ "id": 1, "result": { "decision": "accept" } }).to_string());
    let withdrawn = |bodies: Vec<Body>| {
        bodies
            .into_iter()
            .filter(|b| matches!(b, Body::Withdrawn { .. }))
            .collect::<Vec<_>>()
    };
    assert_eq!(withdrawn(read(&mut lines, resolved(1))), []);
    assert_eq!(
        withdrawn(read(&mut lines, resolved(2))),
        [Body::Withdrawn {
            question: "2".into()
        }]
    );
}

#[test]
fn what_is_said_and_done_in_a_turn_is_told_as_it_happens() {
    let mut lines = started();
    let mut read = |line: Value| read(&mut lines, line);
    let item = |method: &str, item: Value| json!({ "method": method, "params": { "threadId": "th1", "turnId": "tu1", "item": item } });
    let begun = read(
        json!({ "method": "turn/started", "params": { "threadId": "th1", "turn": { "id": "tu1", "items": [], "status": "inProgress" } } }),
    );
    assert!(
        begun.is_empty(),
        "it stands at work since it started: {begun:?}"
    );
    assert_eq!(
        read(
            json!({ "method": "item/agentMessage/delta", "params": { "threadId": "th1", "turnId": "tu1", "itemId": "m1", "delta": "読" } })
        ),
        [Body::SaidMore {
            message: "m1".into(),
            text: "読".into()
        }]
    );
    assert_eq!(
        read(item(
            "item/completed",
            json!({ "type": "reasoning", "id": "r1", "summary": ["考えた"], "content": [] })
        )),
        [Body::Thought {
            message: "r1".into(),
            text: "考えた".into()
        }]
    );
    assert_eq!(
        read(item(
            "item/started",
            json!({ "type": "dynamicToolCall", "id": "d1", "namespace": "mail", "tool": "send", "arguments": { "to": "a" }, "status": "inProgress" })
        )),
        [Body::ToolCalled {
            call: "d1".into(),
            tool: "mcp__mail__send".into(),
            input: json!({ "to": "a" })
        }]
    );
    assert_eq!(
        read(item(
            "item/completed",
            json!({ "type": "dynamicToolCall", "id": "d1", "namespace": "mail", "tool": "send", "arguments": {}, "status": "completed",
                                           "contentItems": [{ "type": "inputText", "text": "送った" }], "success": true })
        )),
        [Body::ToolAnswered {
            call: "d1".into(),
            ok: true,
            output: "送った".into()
        }]
    );
    assert_eq!(
        read(item(
            "item/completed",
            json!({ "type": "fileChange", "id": "f1", "status": "completed",
                                           "changes": [{ "path": "/w/a", "kind": { "type": "update" }, "diff": "--- a/w/a\n+++ b/w/a\n@@ -1 +1 @@\n-x\n+y\n" }] })
        )),
        [
            Body::FileChanged {
                call: "f1".into(),
                path: "/w/a".into(),
                diff: "@@ -1 +1 @@\n-x\n+y\n".into()
            },
            Body::ToolAnswered {
                call: "f1".into(),
                ok: true,
                output: String::new()
            }
        ]
    );
    assert_eq!(
        read(item(
            "item/completed",
            json!({ "type": "commandExecution", "id": "c1", "command": "false", "cwd": "/w", "status": "failed", "aggregatedOutput": "", "exitCode": 1 })
        )),
        [Body::ToolAnswered {
            call: "c1".into(),
            ok: false,
            output: String::new()
        }]
    );
    assert_eq!(
        read(
            json!({ "method": "turn/plan/updated", "params": { "threadId": "th1", "turnId": "tu1", "explanation": null,
                     "plan": [{ "step": "読む", "status": "completed" }, { "step": "書く", "status": "inProgress" }] } })
        ),
        [Body::Planned {
            steps: vec![
                PlanStep {
                    id: "0".into(),
                    title: "読む".into(),
                    status: "completed".into(),
                    weight: 1.0,
                    ..PlanStep::default()
                },
                PlanStep {
                    id: "1".into(),
                    title: "書く".into(),
                    status: "in_progress".into(),
                    weight: 1.0,
                    ..PlanStep::default()
                },
            ]
        }]
    );
    assert_eq!(
        read(
            json!({ "method": "thread/tokenUsage/updated", "params": { "threadId": "th1", "turnId": "tu1", "tokenUsage": {
            "total": { "totalTokens": 9, "inputTokens": 5, "cachedInputTokens": 2, "outputTokens": 4, "reasoningOutputTokens": 1 },
            "last": { "totalTokens": 9, "inputTokens": 5, "cachedInputTokens": 2, "outputTokens": 4, "reasoningOutputTokens": 1 } } } })
        ),
        [Body::Used {
            of: Counted::Message("th1".into()),
            model: None,
            input: 5,
            cached: 2,
            output: 4
        }],
        "its totals so far, of the whole thread"
    );
}

#[test]
fn a_turn_ends_with_what_it_said_last_or_what_went_wrong() {
    let mut lines = started();
    let mut read = |line: Value| read(&mut lines, line);
    read(
        json!({ "method": "item/completed", "params": { "threadId": "th1", "turnId": "tu1", "item": { "type": "agentMessage", "id": "m1", "text": "済み" } } }),
    );
    let ended = read(
        json!({ "method": "turn/completed", "params": { "threadId": "th1", "turn": { "id": "tu1", "items": [], "status": "completed", "error": null } } }),
    );
    assert_eq!(
        ended,
        [
            Body::TurnEnded {
                ok: true,
                text: "済み".into()
            },
            Body::Stands {
                standing: Standing::Idle
            }
        ]
    );
    read(
        json!({ "method": "turn/started", "params": { "threadId": "th1", "turn": { "id": "tu2", "items": [], "status": "inProgress" } } }),
    );
    let failed = read(
        json!({ "method": "turn/completed", "params": { "threadId": "th1", "turn": { "id": "tu2", "items": [], "status": "failed",
                                                                                                    "error": { "message": "落ちた" } } } }),
    );
    assert!(failed.contains(&Body::TurnEnded {
        ok: false,
        text: "落ちた".into()
    }));
}

#[test]
fn a_thread_that_cannot_be_started_ends_its_turn_as_gone_wrong() {
    let mut lines = Rpc::default();
    for input in Codex.launch(&work(), Some("th9")).unwrap().input {
        lines.wrote(&input);
    }
    let resume_id = Codex.launch(&work(), Some("th9")).unwrap().input[2].clone();
    let id = line(resume_id)["id"].clone();
    let bodies = lines.read(
        &json!({ "id": id, "error": { "code": -32600, "message": "no rollout found" } })
            .to_string(),
    );
    assert!(
        bodies
            .iter()
            .any(|b| matches!(b, Body::TurnEnded { ok: false, text } if text.contains("no rollout found"))),
        "{bodies:?}"
    );
}

#[test]
fn a_thread_once_there_is_started_and_ready_for_its_first_message() {
    let mut lines = Rpc::default();
    let bodies = lines.read(STARTED);
    assert_eq!(
        bodies,
        [
            Body::Started {
                conversation: "th1".into()
            },
            Body::Ready,
            Body::Stands {
                standing: Standing::Working
            }
        ]
    );
}

#[test]
fn what_is_sent_starts_a_turn_or_joins_the_one_under_way() {
    let mut lines = Rpc::default();
    assert!(
        lines.send("a", When::Between).is_err(),
        "nothing is sent before there is a thread"
    );
    lines.read(STARTED);
    let between = line(lines.send("a", When::Between).unwrap());
    assert_eq!(between["method"], "turn/start");
    assert_eq!(between["params"]["threadId"], "th1");
    assert_eq!(
        between["params"]["input"],
        json!([{ "type": "text", "text": "a", "text_elements": [] }])
    );
    assert_eq!(
        line(lines.send("a", When::Now).unwrap())["method"],
        "turn/start"
    );
    lines.read(r#"{"method":"turn/started","params":{"threadId":"th1","turn":{"id":"tu1","items":[],"status":"inProgress"}}}"#);
    let now = line(lines.send("b", When::Now).unwrap());
    assert_eq!(now["method"], "turn/steer");
    assert_eq!(now["params"]["expectedTurnId"], "tu1");
    let stop = line(lines.interrupt().unwrap());
    assert_eq!(stop["method"], "turn/interrupt");
    assert_eq!(
        stop["params"],
        json!({ "threadId": "th1", "turnId": "tu1" })
    );
    assert_ne!(
        between["id"], now["id"],
        "each request has an id of its own"
    );
}

#[test]
fn a_turn_started_by_another_is_learned_of_from_what_was_written() {
    let mut lines = started();
    let mut other = lines.snapshot();
    let start = other.send("a", When::Between).unwrap();
    lines.wrote(&start);
    let id = line(start)["id"].clone();
    lines.read(&json!({ "id": id, "result": { "turn": { "id": "tu7", "items": [], "status": "inProgress" } } }).to_string());
    let steer = line(lines.send("b", When::Now).unwrap());
    assert_eq!(steer["params"]["expectedTurnId"], "tu7");
}

#[test]
fn a_turn_that_cannot_start_ends_rather_than_being_waited_for() {
    let mut lines = started();
    let mut other = lines.snapshot();
    let start = other.send("a", When::Between).unwrap();
    lines.wrote(&start);
    let id = line(start)["id"].clone();
    let bodies = lines.read(
        &json!({ "id": id, "error": { "code": -32600, "message": "input too large" } }).to_string(),
    );
    assert!(
        bodies.iter().any(|b| matches!(
            b,
            Body::TurnEnded { ok: false, text } if text.contains("input too large")
        )),
        "{bodies:?}"
    );
}

#[test]
fn a_server_that_cannot_be_started_ends_the_turn() {
    let mut lines = Codex.codec();
    let bodies = lines.read(
        &json!({ "id": "famulen-init", "error": { "code": -32600, "message": "no" } }).to_string(),
    );
    assert!(
        bodies
            .iter()
            .any(|b| matches!(b, Body::TurnEnded { ok: false, .. })),
        "{bodies:?}"
    );
}

#[test]
fn versions_it_was_not_made_for_are_told_apart() {
    for (version, is) in [
        ("0.162.1", true),
        ("0.162.0", true),
        ("0.161.9", false),
        ("0.163.0", false),
        ("1.162.0", false),
        ("", false),
    ] {
        assert_eq!(supported(version), is, "{version}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn its_login_is_asked_of_famulens_home_not_the_owners() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = crate::notebook::testing::TempDir::new("codex-probe");
    let program = dir.path().join("codex");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\ncase \"$1 $2\" in '--version ') echo 'codex-cli 0.162.1';; 'login status') echo \"$CODEX_HOME\" > {}/asked; [ -f \"$CODEX_HOME/auth.json\" ] || exit 1;; *) exit 2;; esac\n",
            dir.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let home = dir.path().join("data");

    let unknown = Codex.probe(program.to_str(), None).await.unwrap();
    assert_eq!(unknown.version, "0.162.1");
    assert!(unknown.supported);
    assert_eq!(
        unknown.logged_in, None,
        "the login it would see is the owner's, not Famulen's"
    );
    assert!(!dir.path().join("asked").exists());

    assert_eq!(
        Codex
            .probe(program.to_str(), Some(&home))
            .await
            .unwrap()
            .logged_in,
        Some(false)
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("asked"))
            .unwrap()
            .trim(),
        home.join("codex").display().to_string()
    );
    std::fs::create_dir_all(home.join("codex")).unwrap();
    std::fs::write(home.join("codex/auth.json"), "{}").unwrap();
    assert_eq!(
        Codex
            .probe(program.to_str(), Some(&home))
            .await
            .unwrap()
            .logged_in,
        Some(true)
    );

    assert!(Codex.probe(Some("/nowhere/codex"), None).await.is_err());
}

#[test]
fn a_thread_is_found_where_codex_keeps_it_in_famulens_home_and_nothing_else_is() {
    let dir = crate::notebook::testing::TempDir::new("codex-find");
    let day = dir.path().join("codex/sessions/2026/12/01");
    std::fs::create_dir_all(&day).unwrap();
    std::fs::write(day.join("rollout-2026-12-01T10-00-00-th1.jsonl"), "{}\n").unwrap();
    let kept = |id: &str| Codex.find(Some(dir.path()), id);
    assert!(kept("th1"));
    for not in ["th2", "", "../th1", "*"] {
        assert!(!kept(not), "{not}");
    }
    assert!(!Codex.find(None, "th1"));
}

#[cfg(unix)]
#[tokio::test]
async fn it_is_not_started_at_a_version_it_was_not_made_for() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = crate::notebook::testing::TempDir::new("codex-pinned");
    let codex = |version: &str| {
        let program = dir.path().join(format!("codex-{version}"));
        std::fs::write(
            &program,
            format!("#!/bin/sh\ncase \"$1\" in --version) echo 'codex-cli {version}';; *) exit 0;; esac\n"),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        program.display().to_string()
    };
    let (made_for, newer) = (codex("0.162.4"), codex("0.163.0"));
    assert!(
        super::super::startable(&Codex, Some(&made_for), None)
            .await
            .is_ok()
    );
    let refused = super::super::startable(&Codex, Some(&newer), None)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("0.163.0"), "{refused:#}");
    assert!(
        super::super::startable(&Codex, Some("/nowhere/codex"), None)
            .await
            .is_err()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn it_is_not_started_without_a_login_in_famulens_home_and_tells_how_to_log_in() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = crate::notebook::testing::TempDir::new("codex-login");
    let program = dir.path().join("codex");
    std::fs::write(
        &program,
        "#!/bin/sh\ncase \"$1 $2\" in '--version ') echo 'codex-cli 0.162.1';; 'login status') [ -f \"$CODEX_HOME/auth.json\" ] || exit 1;; *) exit 2;; esac\n",
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let home = dir.path().join("data");
    let startable = || super::super::startable(&Codex, program.to_str(), Some(&home));

    let refused = startable().await.unwrap_err().to_string();
    assert!(
        refused.contains(&format!(
            "CODEX_HOME={} codex login",
            home.join("codex").display()
        )),
        "{refused}"
    );
    std::fs::create_dir_all(home.join("codex")).unwrap();
    std::fs::write(home.join("codex/auth.json"), "{}").unwrap();
    assert!(startable().await.is_ok());
}
