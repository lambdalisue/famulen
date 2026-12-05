//! The command line: every answer is one JSON object per line.

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use chrono::Utc;
use clap::{Parser, Subcommand};
use serde_json::json;

use crate::{CommandModel, Config, Limits, Store, Verdict, evolve};

#[derive(Parser)]
#[command(
    version,
    about = "A memory of lessons that grows each night from what happened"
)]
struct Cli {
    /// The database file; by default `famulen/engram.sqlite3` in the XDG
    /// data directory.
    #[arg(long, global = true, env = "FAMULEN_ENGRAM_DB")]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Return the lessons and past examples that fit a situation.
    Recall {
        situation: String,
        /// Lessons at most.
        #[arg(long, default_value_t = Limits::default().lessons)]
        lessons: usize,
        /// Examples at most.
        #[arg(long, default_value_t = Limits::default().examples)]
        examples: usize,
        /// Characters of text at most over all lessons and examples.
        #[arg(long, default_value_t = Limits::default().chars)]
        max_chars: usize,
    },
    /// Record a situation and the decision made in it; prints its id.
    Record {
        situation: String,
        decision: String,
        result: Option<String>,
        /// A lesson the decision followed (repeatable).
        #[arg(long = "used")]
        used: Vec<String>,
    },
    /// Tell how a recorded episode turned out.
    Outcome {
        id: String,
        /// success, failure or corrected.
        verdict: Verdict,
        note: Option<String>,
    },
    /// Distill, replay and adopt lessons; run nightly.
    Evolve {
        /// The shell command of the model: the prompt goes to its standard
        /// input and the answer is read from its standard output.
        #[arg(long, env = "FAMULEN_ENGRAM_LLM")]
        llm: Option<String>,
    },
}

fn default_db() -> Result<PathBuf> {
    let data = match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => match std::env::var_os("HOME") {
            Some(h) => PathBuf::from(h).join(".local/share"),
            None => bail!("no HOME to find the data directory in; pass --db"),
        },
    };
    Ok(data.join("famulen/engram.sqlite3"))
}

pub fn run<I, T>(args: I, out: &mut dyn Write) -> Result<()>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = Cli::try_parse_from(args)?;
    let path = match cli.db {
        Some(p) => p,
        None => default_db()?,
    };
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let store = Store::open(&path)?;
    let now = Utc::now();
    match cli.command {
        Cmd::Recall {
            situation,
            lessons,
            examples,
            max_chars,
        } => {
            let limits = Limits {
                lessons,
                examples,
                chars: max_chars,
            };
            line(out, &store.recall(&situation, &limits)?)?;
        }
        Cmd::Record {
            situation,
            decision,
            result,
            used,
        } => {
            let id = store.record(now, &situation, &decision, result.as_deref(), &used)?;
            line(out, &json!({ "id": id }))?;
        }
        Cmd::Outcome { id, verdict, note } => {
            store.outcome(now, &id, verdict, note.as_deref())?;
            line(out, &json!({ "id": id, "verdict": verdict }))?;
        }
        Cmd::Evolve { llm } => {
            let Some(llm) = llm else {
                bail!("evolve needs a model command: pass --llm or set FAMULEN_ENGRAM_LLM");
            };
            let model = CommandModel::new(llm);
            let report = evolve(&store, &model, &model, &Config::default(), now)?;
            for c in &report.changes {
                line(out, c)?;
            }
            line(out, &json!({ "version": report.version }))?;
        }
    }
    Ok(())
}

fn line(out: &mut dyn Write, value: &impl serde::Serialize) -> Result<()> {
    serde_json::to_writer(&mut *out, value)?;
    out.write_all(b"\n")?;
    Ok(())
}
