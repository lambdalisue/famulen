use std::path::{Path, PathBuf};

use serde_json::Value;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("engram-cli-{}", ulid::Ulid::generate()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(db: &Path, args: &[&str]) -> Vec<Value> {
    let mut all = vec!["famulen-engram", "--db", db.to_str().unwrap()];
    all.extend_from_slice(args);
    let mut out = Vec::new();
    famulen_engram::cli::run(all, &mut out).unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn id(lines: &[Value]) -> String {
    lines[0]["id"].as_str().unwrap().to_string()
}

#[test]
fn record_outcome_evolve_and_recall_end_to_end() {
    let dir = Dir::new();
    let db = dir.0.join("deep/engram.sqlite3");
    let a = id(&run(
        &db,
        &["record", "friday deploy of api", "deployed", "broke"],
    ));
    let b = id(&run(&db, &["record", "friday deploy of web", "deployed"]));
    let c = id(&run(
        &db,
        &["record", "friday deploy of worker", "deployed"],
    ));
    run(&db, &["outcome", &a, "corrected", "wait for monday"]);
    run(&db, &["outcome", &b, "failure"]);
    let out = run(&db, &["outcome", &c, "failure"]);
    assert_eq!(out[0]["verdict"], "failure");

    // A stand-in for the model: it drafts one lesson from a and b, and
    // scores 1 whenever the lesson is in front of it.
    let llm = format!(
        r#"input=$(cat); case "$input" in *"TASK: distill"*) echo '{{"lessons":[{{"text":"do not deploy on friday","evidence":["{a}","{b}"]}}]}}';; *"do not deploy on friday"*) echo '{{"score":1}}';; *) echo '{{"score":0}}';; esac"#
    );
    let out = run(&db, &["evolve", "--llm", &llm]);
    assert_eq!(out[0]["action"], "adopt");
    assert_eq!(out.last().unwrap()["version"], 1);

    let out = run(&db, &["recall", "can I deploy on friday?"]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["lessons"][0]["text"], "do not deploy on friday");
    assert!(!out[0]["examples"].as_array().unwrap().is_empty());
}

#[test]
fn recall_takes_its_limits_as_options() {
    let dir = Dir::new();
    let db = dir.0.join("engram.sqlite3");
    for i in 0..3 {
        let e = id(&run(&db, &["record", &format!("deploy case {i}"), "x"]));
        run(&db, &["outcome", &e, "success"]);
    }
    let out = run(&db, &["recall", "deploy", "--examples", "1"]);
    assert_eq!(out[0]["examples"].as_array().unwrap().len(), 1);
}

#[test]
fn a_failing_model_command_fails_evolve() {
    let dir = Dir::new();
    let db = dir.0.join("engram.sqlite3");
    let a = id(&run(&db, &["record", "x deploy", "y"]));
    run(&db, &["outcome", &a, "failure"]);
    let args = vec![
        "famulen-engram",
        "--db",
        db.to_str().unwrap(),
        "evolve",
        "--llm",
        "echo nope >&2; exit 3",
    ];
    let err = famulen_engram::cli::run(args, &mut Vec::new()).unwrap_err();
    assert!(format!("{err:#}").contains("nope"), "{err:#}");
}
