use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use anyhow::{Result, bail};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

use crate::store::{Episode, Lesson, Store};

/// Writes drafts of lessons from judged episodes.
pub trait Distiller {
    /// `episodes` are judged, newest first; `lessons` are the active ones,
    /// which a draft may replace.
    fn distill(&self, episodes: &[Episode], lessons: &[Lesson]) -> Result<Vec<Draft>>;
}

/// Replays an episode with lessons in front of it.
pub trait Judge {
    /// How far following `lessons` in the episode's situation leads to the
    /// recorded good decision or away from the recorded bad one: 1 all the
    /// way, 0 no matter, -1 toward the bad one.
    fn judge(&self, lessons: &[&str], episode: &Episode) -> Result<f64>;
}

/// A lesson the distiller proposes.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub body: String,
    /// The episodes it was drawn from.
    pub evidence: Vec<String>,
    /// Active lessons it takes the place of, such as duplicates it merges.
    pub replaces: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Distinct judged episodes a draft must be drawn from.
    pub min_evidence: usize,
    /// Episodes besides the evidence a draft is replayed on.
    pub replay: usize,
    /// Judged episodes handed to the distiller, newest first.
    pub window: usize,
    /// Lessons put in front of the judge for one episode, as recall would.
    pub context: usize,
    /// Misses after which a lesson missing more than it hits is retired.
    pub retire_misses: u32,
    /// Days after which a lesson that has not hit is retired.
    pub stale_days: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_evidence: 2,
            replay: 8,
            window: 50,
            context: 5,
            retire_misses: 3,
            stale_days: 60,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// A draft became a lesson.
    Adopt,
    /// A draft became a lesson in place of others.
    Merge,
    /// A draft was not adopted.
    Reject,
    /// A lesson was made inactive.
    Retire,
    /// The lessons went back to an earlier version.
    Rollback,
    /// A lesson adopted in the same run was taken back.
    Revert,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Adopt => "adopt",
            Action::Merge => "merge",
            Action::Reject => "reject",
            Action::Retire => "retire",
            Action::Rollback => "rollback",
            Action::Revert => "revert",
        }
    }
}

impl FromStr for Action {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "adopt" => Action::Adopt,
            "merge" => Action::Merge,
            "reject" => Action::Reject,
            "retire" => Action::Retire,
            "rollback" => Action::Rollback,
            "revert" => Action::Revert,
            _ => bail!("unknown action {s:?}"),
        })
    }
}

/// One entry of the change log: what changed and why.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Change {
    pub action: Action,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lesson: Option<String>,
    /// A short machine-readable reason, such as `gain` or `thin_evidence`.
    pub reason: String,
    /// The version the run that made the change ended in, if it made one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    /// The replay score without the change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<f64>,
    /// The replay score with the change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub replaced: Vec<String>,
}

impl Change {
    fn new(action: Action, lesson: Option<String>, reason: &str) -> Self {
        Self {
            action,
            lesson,
            reason: reason.into(),
            version: None,
            before: None,
            after: None,
            replaced: vec![],
        }
    }

    fn scored(mut self, before: f64, after: f64) -> Self {
        self.before = Some(before);
        self.after = Some(after);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    /// The version the lessons are now in, if this run made one.
    pub version: Option<i64>,
    pub changes: Vec<Change>,
}

/// Replays episodes and remembers each answer, so the same lessons and
/// episode are judged once per run.
struct Replay<'a> {
    store: &'a Store,
    judge: &'a dyn Judge,
    context: usize,
    seen: RefCell<HashMap<(Vec<String>, String), f64>>,
}

impl Replay<'_> {
    fn score(&self, lessons: Vec<String>, e: &Episode) -> Result<f64> {
        if lessons.is_empty() {
            // Without lessons nothing steers the decision either way.
            return Ok(0.0);
        }
        let key = (lessons, e.id.clone());
        if let Some(s) = self.seen.borrow().get(&key) {
            return Ok(*s);
        }
        let texts: Vec<&str> = key.0.iter().map(String::as_str).collect();
        let s = self.judge.judge(&texts, e)?;
        if !s.is_finite() {
            bail!("the judge scored episode {} as {s}", e.id);
        }
        let s = s.clamp(-1.0, 1.0);
        self.seen.borrow_mut().insert(key, s);
        Ok(s)
    }

    /// The lessons of `set` recall would put in front of this episode.
    fn context(&self, set: &HashSet<String>, e: &Episode) -> Result<Vec<String>> {
        Ok(self
            .store
            .fitting(&e.situation, set, self.context)?
            .into_iter()
            .map(|l| l.body)
            .collect())
    }

    fn set(&self, set: &HashSet<String>, episodes: &[Episode]) -> Result<f64> {
        let mut total = 0.0;
        for e in episodes {
            total += self.score(self.context(set, e)?, e)?;
        }
        Ok(total)
    }
}

fn normalize(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The night's tidying: go back if the last version did worse on what
/// happened since, retire lessons that keep missing or no longer hit, and
/// adopt the drafts that replay better than the current lessons.
///
/// The models are asked outside any transaction, since that takes minutes
/// and episodes go on being recorded meanwhile; what the run decided is
/// written in one short transaction at the end. If any step fails, nothing
/// of the run is kept. One run at a time: a run that finds another made a
/// version meanwhile fails.
pub fn evolve(
    store: &Store,
    distiller: &dyn Distiller,
    judge: &dyn Judge,
    config: &Config,
    now: DateTime<Utc>,
) -> Result<Report> {
    // Drafts a failed run left behind.
    store.drop_drafts()?;
    let report = run(store, distiller, judge, config, now);
    if report.is_err() {
        // The error that stopped the run is the one worth telling.
        let _ = store.drop_drafts();
    }
    report
}

fn run(
    store: &Store,
    distiller: &dyn Distiller,
    judge: &dyn Judge,
    config: &Config,
    now: DateTime<Utc>,
) -> Result<Report> {
    let replay = Replay {
        store,
        judge,
        context: config.context,
        seen: RefCell::default(),
    };
    let mut changes = Vec::new();
    let latest = store.latest_version()?;
    let mut set: HashSet<String> = store.active_lessons()?.into_iter().map(|l| l.id).collect();

    if let Some(v) = &latest {
        let later = store.judged_since(v.at)?;
        if !later.is_empty() {
            let previous: HashSet<String> = match store.version(v.number - 1)? {
                Some(p) => p.lessons.into_iter().collect(),
                None => HashSet::new(),
            };
            let now_score = replay.set(&set, &later)?;
            let then_score = replay.set(&previous, &later)?;
            if now_score < then_score {
                set = previous;
                changes.push(
                    Change::new(
                        Action::Rollback,
                        None,
                        &format!("worse_than_version_{}", v.number - 1),
                    )
                    .scored(now_score, then_score),
                );
            }
        }
    }

    let mut lessons = Vec::new();
    for id in &set {
        lessons.extend(store.lesson(id)?);
    }
    lessons.sort_by_key(|l| l.adopted_at);
    let stale = Duration::days(config.stale_days);
    lessons.retain(|l| {
        let reason = if l.misses >= config.retire_misses && l.misses > l.hits {
            "missing"
        } else if now - l.last_hit_at.unwrap_or(l.adopted_at) > stale {
            "stale"
        } else {
            return true;
        };
        set.remove(&l.id);
        changes.push(Change::new(Action::Retire, Some(l.id.clone()), reason));
        false
    });

    let episodes = store.judged_episodes(config.window)?;
    let drafts = if episodes.is_empty() {
        vec![]
    } else {
        distiller.distill(&episodes, &lessons)?
    };

    let before_drafts = set.clone();
    let mut replayed: Vec<Episode> = Vec::new();
    let mut adopted: Vec<String> = Vec::new();
    for d in drafts {
        let body = d.body.trim().to_string();
        if body.is_empty() {
            changes.push(Change::new(Action::Reject, None, "empty"));
            continue;
        }
        let mut bodies = HashSet::new();
        for id in &set {
            bodies.extend(store.lesson(id)?.map(|l| normalize(&l.body)));
        }
        if bodies.contains(&normalize(&body)) {
            changes.push(Change::new(Action::Reject, None, "duplicate"));
            continue;
        }

        let mut evidence: Vec<Episode> = Vec::new();
        for id in &d.evidence {
            if evidence.iter().any(|e| &e.id == id) {
                continue;
            }
            evidence.extend(store.episode(id)?.filter(|e| e.verdict.is_some()));
        }
        if evidence.len() < config.min_evidence {
            changes.push(Change::new(Action::Reject, None, "thin_evidence"));
            continue;
        }

        let held_out: Vec<Episode> = store
            .fitting_episodes(&body, config.replay + evidence.len())?
            .into_iter()
            .filter(|e| !evidence.iter().any(|x| x.id == e.id))
            .take(config.replay)
            .collect();
        if held_out.is_empty() {
            changes.push(Change::new(Action::Reject, None, "no_held_out"));
            continue;
        }

        let replaces: HashSet<String> = d
            .replaces
            .iter()
            .filter(|id| set.contains(*id))
            .cloned()
            .collect();
        let ids: Vec<String> = evidence.iter().map(|e| e.id.clone()).collect();
        // The draft goes in as an inactive row, so that in each episode it is
        // put in front of the judge only where recall would return it.
        let draft = store.insert_draft(now, &body, &ids)?;
        let mut with_draft: HashSet<String> = set.difference(&replaces).cloned().collect();
        with_draft.insert(draft.clone());
        let mut before = 0.0;
        let mut after = 0.0;
        let mut gain_elsewhere = 0.0;
        for (e, held) in evidence
            .iter()
            .map(|e| (e, false))
            .chain(held_out.iter().map(|e| (e, true)))
        {
            let b = replay.score(replay.context(&set, e)?, e)?;
            let a = replay.score(replay.context(&with_draft, e)?, e)?;
            before += b;
            after += a;
            if held {
                gain_elsewhere += a - b;
            }
        }

        let action = if replaces.is_empty() {
            Action::Adopt
        } else {
            Action::Merge
        };
        let reason = if after < before {
            Err("worse")
        } else if gain_elsewhere > 0.0 {
            Ok("gain")
        } else if !replaces.is_empty() && gain_elsewhere >= 0.0 {
            // A merge only has to do as well as what it replaces.
            Ok("no_worse")
        } else {
            Err("no_gain_elsewhere")
        };
        for e in evidence.into_iter().chain(held_out) {
            if !replayed.iter().any(|x| x.id == e.id) {
                replayed.push(e);
            }
        }
        match reason {
            Err(reason) => {
                changes.push(Change::new(Action::Reject, None, reason).scored(before, after));
            }
            Ok(reason) => {
                set = with_draft;
                adopted.push(draft.clone());
                let mut c = Change::new(action, Some(draft), reason).scored(before, after);
                c.replaced = replaces.into_iter().collect();
                c.replaced.sort();
                changes.push(c);
            }
        }
    }

    if !adopted.is_empty() {
        let before = replay.set(&before_drafts, &replayed)?;
        let after = replay.set(&set, &replayed)?;
        if after < before {
            for id in &adopted {
                changes.push(
                    Change::new(Action::Revert, Some(id.clone()), "worse_together")
                        .scored(before, after),
                );
            }
            set = before_drafts;
        }
    }

    let expected = latest.as_ref().map(|v| v.number);
    let last: HashSet<String> = latest
        .map(|v| v.lessons.into_iter().collect())
        .unwrap_or_default();
    let version = store.settle(now, expected, &set, &adopted, set != last, &mut changes)?;
    Ok(Report { version, changes })
}
