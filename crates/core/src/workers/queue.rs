//! The queue as it stands: the delegated tasks with their runs.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};

use super::{Asked, Candidate, Limits, Order, Placed, Run, Runner, Settings, Sight, State, plan};
use crate::app::App;
use crate::conversations::task_key;
use crate::models::{CapUnit, Role};
pub use crate::records::is_delegated;
use crate::records::{OWNER, Record, Records, SECRETARY, TASKS, is_over};

/// `order` as it runs when who delegated it named no runner: directly
/// wherever it can, else in Adroit if Adroit is connected. With neither, it
/// stays direct, so that it is refused with why it cannot run so.
pub fn with_default_runner(app: &App, order: Order) -> Order {
    let direct = Order {
        runner: Runner::Direct,
        ..order.clone()
    };
    let runs_directly = direct.check().is_ok() && fit(app, &direct).is_ok();
    let adroit = app
        .connections
        .list()
        .is_ok_and(|all| all.iter().any(super::adroit::is_adroit));
    if runs_directly || !adroit {
        direct
    } else {
        Order {
            runner: Runner::Adroit,
            ..order
        }
    }
}

/// A delegated task in the queue, with the newest of its runs.
#[derive(Debug, Clone)]
pub struct Queued {
    pub task: Record,
    pub code: String,
    pub placed: Placed,
    pub run: Option<Run>,
}

/// What became of the approval a start waits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    Waiting,
    Approved,
    Refused,
}

/// How the approval `ticket` stands; one that lapsed counts as refused.
pub fn approval(app: &App, ticket: Option<i64>) -> anyhow::Result<Approval> {
    let Some(ticket) = ticket else {
        return Ok(Approval::Refused);
    };
    Ok(match app.gateway.ticket(ticket)? {
        Some(t) if t.status == "held" => Approval::Waiting,
        Some(t) if matches!(t.status.as_str(), "approved" | "always_allowed") => Approval::Approved,
        _ => Approval::Refused,
    })
}

/// What a task orders, refused when it could not be run as it is.
pub fn ordered(app: &App, task: &Record, code: &str) -> anyhow::Result<Order> {
    let order = Order::of(task, code)?;
    fit(app, &order)?;
    Ok(order)
}

/// Refuse an order that hands over a tool which starts agents, or an agent's
/// directory it may not work in.
pub fn fit(app: &App, order: &Order) -> anyhow::Result<()> {
    for tool in &order.tools {
        if let Some((connection, name)) = crate::permissions::split_tool(tool) {
            anyhow::ensure!(
                !app.permissions.starts_agents(connection, name),
                "{tool} starts agents and is never handed to a worker"
            );
        }
    }
    if order.runner == super::Runner::Direct {
        use super::direct;
        if direct::workspaced(order) {
            let (checkout, _) = direct::checkout(&app.workers.direct, order)?;
            app.workers.may_work_in(&direct::worktrees(&checkout))?;
        } else if !order.directory.is_empty() {
            app.workers
                .may_work_in(std::path::Path::new(&order.directory))?;
        }
    }
    Ok(())
}

/// Write each task delegated to the agent there was before as it runs now:
/// directly, without a workspace, handed what that agent was. How many were
/// written so. Who delegated each and from where is kept for it as it is
/// written now.
pub fn rewrite_agent_tasks(records: &Records, runs: &super::Runs) -> anyhow::Result<usize> {
    let mut rewritten = 0;
    for task in records.list(TASKS)? {
        let to_agent = crate::records::sections(&task)
            .into_iter()
            .filter(|s| s.name.eq_ignore_ascii_case(super::order::DELEGATION))
            .flat_map(|s| s.fields)
            .any(|f| f.name.eq_ignore_ascii_case("Runner") && f.value.trim() == "agent");
        if !is_delegated(&task) || !to_agent {
            continue;
        }
        // One that could not be run as it was is left for the owner to mend.
        let order = match Order::of(&task, "") {
            Ok(order) => order,
            Err(error) => {
                tracing::warn!(task = task.id, %error, "a task delegated to the agent is left as it is");
                continue;
            }
        };
        let delegation = match Order::agent_digest(&task)? {
            Some(digest) => runs.delegation(&task.id, &digest)?,
            None => None,
        };
        let patch = crate::records::Patch {
            sections: vec![order.section()],
            ..Default::default()
        };
        let written = records.change(crate::notebook::Writer::Secretary, TASKS, &task.id, patch)?;
        if let Some((by, workgroup)) = delegation {
            let digest = Order::of(&written, "")?.digest()?;
            runs.delegated(&task.id, &digest, &by, &workgroup)?;
        }
        rewritten += 1;
    }
    Ok(rewritten)
}

/// Keep who wrote a delegated task, and in which workgroup they did.
pub fn written(app: &App, task: &Record, by: crate::notebook::Writer) -> anyhow::Result<()> {
    use crate::notebook::Writer;
    if !is_delegated(task) {
        return Ok(());
    }
    let Ok(order) = Order::of(task, "") else {
        return Ok(());
    };
    let (who, workgroup) = match by {
        Writer::Owner => (OWNER, String::new()),
        Writer::Secretary => (SECRETARY, app.workgroups.working()?),
        Writer::Lookout | Writer::Worker => return Ok(()),
    };
    let ordered = app
        .workers
        .runs
        .delegated(&task.id, &order.digest()?, who, &workgroup)?;
    if ordered && who == SECRETARY {
        app.conversations.move_to_running(task_key(&task.id))?;
    }
    Ok(())
}

/// The workgroups a task's connections must be in to be used without asking:
/// those it is in, and where the secretary worked when it wrote the task, so
/// that naming another workgroup widens nothing. None when the task is not as
/// the owner or the secretary wrote it through Famulen.
pub fn scopes(app: &App, task: &str, order: &Order) -> anyhow::Result<Vec<String>> {
    let Some((by, workgroup)) = app.workers.runs.delegation(task, &order.digest()?)? else {
        return Ok(Vec::new());
    };
    let mut scopes = order.workgroups.clone();
    if by == SECRETARY {
        scopes.push(workgroup);
    }
    if scopes.is_empty() {
        scopes.push(crate::workgroups::ALL.to_owned());
    }
    Ok(scopes)
}

pub fn limits(app: &App, now: DateTime<Utc>) -> anyhow::Result<Limits> {
    let settings = Settings::load(&app.store)?;
    let used = app.models.used_today(Role::Worker, app.tz(), now)?.1;
    let agents_left = match app.models.assignment(Role::Worker)? {
        None => Some(0),
        Some(_) if !app.models.within_cap(Role::Worker, app.tz(), now)? => Some(0),
        Some(a) if a.cap_unit == CapUnit::Calls => a
            .cap
            .map(|cap| (cap - used as f64).ceil().max(0.0) as usize),
        // What a run will cost is not known before it ends.
        Some(_) => None,
    };
    Ok(Limits {
        slots: settings.slots as usize,
        paused: settings.paused,
        agents_left,
    })
}

/// How often a session is read while it is watched, and once its run ended.
const WATCH_EVERY: Duration = Duration::from_secs(4);
const WATCH_ENDED_EVERY: Duration = Duration::from_secs(30);

/// A run with what can be seen of it, read anew; and why it could not be.
pub async fn watch(app: &App, id: i64) -> anyhow::Result<(Run, Sight, String)> {
    let run = app
        .workers
        .runs
        .get(id)?
        .ok_or_else(|| anyhow::anyhow!("no run #{id}"))?;
    let every = if run.state == State::Ended {
        WATCH_ENDED_EVERY
    } else {
        WATCH_EVERY
    };
    if !run.session.is_empty() && app.workers.sights.due(id, every) {
        let why = match super::adroit::watch(app, &run).await {
            Ok(()) => String::new(),
            Err(error) => format!("{error:#}"),
        };
        app.workers.sights.troubled(id, why);
    }
    let sight = app.workers.sights.of(id);
    let why = app.workers.sights.trouble(id);
    Ok((run, sight, why))
}

/// The delegated tasks that are not over, in the order they start.
pub fn queue(app: &App, now: DateTime<Utc>) -> anyhow::Result<Vec<Queued>> {
    let all: BTreeMap<String, Record> = app
        .records
        .list(TASKS)?
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect();
    let codes = app.records.codes(TASKS)?;
    let code_of = |id: &str| codes.get(id).cloned().unwrap_or_else(|| id.to_owned());
    let mut runs: BTreeMap<String, Run> = app
        .workers
        .runs
        .latest()?
        .into_iter()
        .map(|r| (r.task.clone(), r))
        .collect();
    let mut candidates = Vec::new();
    for task in all.values().filter(|t| is_delegated(t) && !is_over(t)) {
        let text = |name: &str| task.body.value(name).unwrap_or_default();
        let open = runs.get(&task.id).filter(|r| r.state != State::Ended);
        let asked = match open {
            Some(run) if run.state == State::Asking => approval(app, run.ticket)?,
            _ => Approval::Waiting,
        };
        candidates.push(Candidate {
            task: task.id.clone(),
            priority: text("Priority"),
            due: text("Due"),
            start: text("Start"),
            blocked: !Records::blockers(&all, task).is_empty(),
            pending: matches!(text("Status").as_str(), "" | "pending"),
            // An open run is started as it was ordered then.
            runner: match open {
                Some(run) => Ok(run.order.runner),
                None => ordered(app, task, &code_of(&task.id))
                    .map(|o| o.runner)
                    .map_err(|e| e.to_string()),
            },
            run: open.map(|r| r.state),
            retry_due: open.is_some_and(|r| r.retry_at <= now.timestamp()),
            asked: if asked == Approval::Approved {
                Asked::Approved
            } else {
                Asked::NotYet
            },
        });
    }
    // A run whose task is gone or no longer delegated takes its slot until it
    // is stopped.
    let slots_of_others = runs
        .values()
        .filter(|r| r.state.takes_slot() && !candidates.iter().any(|c| c.task == r.task))
        .count();
    let mut limits = limits(app, now)?;
    limits.slots = limits.slots.saturating_sub(slots_of_others);
    let local = now.with_timezone(&app.tz()).naive_local();
    Ok(plan(&candidates, &limits, local)
        .into_iter()
        .map(|placed| Queued {
            task: all[&placed.task].clone(),
            code: code_of(&placed.task),
            run: runs.remove(&placed.task),
            placed,
        })
        .collect())
}

#[cfg(test)]
mod default_runner_tests {
    use super::*;
    use crate::connections::{Secret, Transport};
    use crate::notebook::Writer;
    use crate::notebook::testing::TempDir;
    use crate::workers::Direct;

    #[test]
    fn a_task_delegated_to_the_agent_there_was_before_is_written_to_run_directly() {
        let (tmp, records) = crate::records::testing::records("queue-agent");
        let runs = super::super::Runs::new(crate::store::Store::open_in_memory().unwrap());
        let delegated = |title: &str, tools: &str| {
            let fields = [("Runner", "direct"), ("Tools", tools)];
            let fields = if tools.is_empty() {
                &fields[..1]
            } else {
                &fields[..]
            };
            let patch = super::super::order::tests::delegated(title, fields);
            let task = records.add(Writer::Secretary, TASKS, patch).unwrap();
            let path = tmp.path().join(format!("records/tasks/{}.md", task.id));
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, text.replace("Runner: direct", "Runner: agent")).unwrap();
            // Who delegated it was kept by what it ordered then.
            let task = records.need(TASKS, &task.id).unwrap();
            let then = Order::agent_digest(&task).unwrap().unwrap();
            runs.delegated(&task.id, &then, SECRETARY, "work").unwrap();
            task.id
        };
        let asks = delegated("尋ねる", "mcp__mail__search");
        let bare = delegated("何も持たない", "");

        assert_eq!(rewrite_agent_tasks(&records, &runs).unwrap(), 2);
        let order = |id: &str| Order::of(&records.need(TASKS, id).unwrap(), "t").unwrap();
        let read = order(&asks);
        assert_eq!(
            (read.runner, read.permissions.as_str(), read.tools.clone()),
            (
                Runner::Direct,
                super::super::order::READ_ONLY,
                vec!["mcp__mail__search".to_owned()]
            )
        );
        assert_eq!(order(&bare).tools, [super::super::order::NOTHING_BUILT_IN]);
        assert_eq!(
            runs.delegation(&asks, &read.digest().unwrap()).unwrap(),
            Some((SECRETARY.to_owned(), "work".to_owned())),
            "who delegated it, and from where, is still known"
        );
        let text =
            std::fs::read_to_string(tmp.path().join(format!("records/tasks/{asks}.md"))).unwrap();
        assert!(text.contains("- Runner: direct"), "{text}");
        assert_eq!(rewrite_agent_tasks(&records, &runs).unwrap(), 0, "once");
    }

    #[test]
    fn work_on_code_runs_directly_by_default_and_in_adroit_only_where_it_cannot() {
        let dir = TempDir::new("default-runner");
        let repo = TempDir::new("default-runner-repo");
        let checkout = repo.path().canonicalize().unwrap();
        std::fs::create_dir_all(checkout.join(".jj/repo")).unwrap();
        let elsewhere = TempDir::new("default-runner-elsewhere");
        let mut app = crate::runtime::testing::app(dir.path());
        let fenced = Direct {
            fenced: true,
            ..Direct::new()
        };
        app.workers = app.workers.clone().with_direct(fenced.clone());
        let order = Order {
            title: "Add b".into(),
            request: "add b".into(),
            runner: Runner::Adroit,
            directory: checkout.display().to_string(),
            worktree: true,
            ..Order::default()
        };
        let unfit = [
            Order {
                permissions: "read_only".into(),
                ..order.clone()
            },
            Order {
                agent: "codex".into(),
                ..order.clone()
            },
            Order {
                directory: elsewhere.path().display().to_string(),
                ..order.clone()
            },
            Order {
                directory: String::new(),
                ..order.clone()
            },
        ];
        let chosen = |app: &App, order: &Order| with_default_runner(app, order.clone());

        let direct = chosen(&app, &order);
        assert_eq!(direct.runner, Runner::Direct);
        assert_eq!(
            direct.worktree, order.worktree,
            "a workspace is what was asked"
        );
        // Work in a directory of no checkout of jj, that asks for no
        // workspace, runs directly without one.
        let plain = Order {
            directory: elsewhere.path().display().to_string(),
            worktree: false,
            ..order.clone()
        };
        assert_eq!(chosen(&app, &plain).runner, Runner::Direct);
        assert!(!super::super::direct::workspaced(&plain));
        // Without Adroit, what cannot run directly is still told as direct, so
        // that it is refused with why.
        for other in &unfit {
            assert_eq!(chosen(&app, other).runner, Runner::Direct, "{other:?}");
        }

        app.connections
            .add(
                "adroit",
                "Adroit",
                "adroit",
                Transport::Defined {
                    definition: super::super::adroit::ADROIT.into(),
                    values: Default::default(),
                    public: false,
                },
                Secret::default(),
                "",
            )
            .unwrap();
        assert_eq!(chosen(&app, &order).runner, Runner::Direct);
        for other in &unfit {
            let adroit = chosen(&app, other);
            assert_eq!(adroit.runner, Runner::Adroit, "{other:?}");
            assert_eq!(adroit.worktree, other.worktree);
        }
        app.workers = app.workers.clone().with_direct(Direct {
            fenced: false,
            ..fenced
        });
        assert_eq!(chosen(&app, &order).runner, Runner::Adroit);
    }
}
