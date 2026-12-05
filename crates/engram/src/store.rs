use std::collections::HashSet;
use std::path::Path;
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::evolve::{Action, Change};
use crate::search::{Fts5, Retriever};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS episodes (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    at TEXT NOT NULL,
    situation TEXT NOT NULL,
    decision TEXT NOT NULL,
    result TEXT,
    verdict TEXT CHECK (verdict IN ('success', 'failure', 'corrected')),
    note TEXT,
    outcome_at TEXT
);
CREATE VIRTUAL TABLE IF NOT EXISTS episodes_fts USING fts5 (
    situation, decision, content = 'episodes', content_rowid = 'seq', tokenize = 'trigram'
);
CREATE TRIGGER IF NOT EXISTS episodes_ai AFTER INSERT ON episodes BEGIN
    INSERT INTO episodes_fts (rowid, situation, decision) VALUES (new.seq, new.situation, new.decision);
END;
CREATE TABLE IF NOT EXISTS lessons (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    body TEXT NOT NULL,
    evidence TEXT NOT NULL,
    adopted_at TEXT NOT NULL,
    active INTEGER NOT NULL,
    hits INTEGER NOT NULL DEFAULT 0,
    misses INTEGER NOT NULL DEFAULT 0,
    last_hit_at TEXT,
    -- A draft being replayed by a run of the night; recall never sees one.
    draft INTEGER NOT NULL DEFAULT 0
);
CREATE VIRTUAL TABLE IF NOT EXISTS lessons_fts USING fts5 (
    body, content = 'lessons', content_rowid = 'seq', tokenize = 'trigram'
);
CREATE TRIGGER IF NOT EXISTS lessons_ai AFTER INSERT ON lessons BEGIN
    INSERT INTO lessons_fts (rowid, body) VALUES (new.seq, new.body);
END;
CREATE TRIGGER IF NOT EXISTS lessons_ad AFTER DELETE ON lessons BEGIN
    INSERT INTO lessons_fts (lessons_fts, rowid, body) VALUES ('delete', old.seq, old.body);
END;
CREATE TABLE IF NOT EXISTS uses (
    episode TEXT NOT NULL REFERENCES episodes (id),
    lesson TEXT NOT NULL REFERENCES lessons (id),
    PRIMARY KEY (episode, lesson)
);
CREATE TABLE IF NOT EXISTS versions (
    number INTEGER PRIMARY KEY,
    at TEXT NOT NULL,
    lessons TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS changes (
    seq INTEGER PRIMARY KEY,
    at TEXT NOT NULL,
    version INTEGER,
    action TEXT NOT NULL,
    lesson TEXT,
    reason TEXT NOT NULL,
    score_before REAL,
    score_after REAL,
    replaced TEXT NOT NULL
);
"#;

/// How an episode turned out, as told afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Success,
    Failure,
    /// The owner corrected the decision; the note says how.
    Corrected,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Success => "success",
            Verdict::Failure => "failure",
            Verdict::Corrected => "corrected",
        }
    }
}

impl FromStr for Verdict {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "success" => Ok(Verdict::Success),
            "failure" => Ok(Verdict::Failure),
            "corrected" => Ok(Verdict::Corrected),
            _ => bail!("unknown verdict {s:?}: expected success, failure or corrected"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Episode {
    pub id: String,
    pub at: DateTime<Utc>,
    pub situation: String,
    pub decision: String,
    pub result: Option<String>,
    pub verdict: Option<Verdict>,
    pub note: Option<String>,
    pub outcome_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Lesson {
    pub id: String,
    pub body: String,
    /// The episodes the lesson was drawn from.
    pub evidence: Vec<String>,
    pub adopted_at: DateTime<Utc>,
    pub active: bool,
    /// Episodes that used the lesson and went well.
    pub hits: u32,
    /// Episodes that used the lesson and failed or were corrected.
    pub misses: u32,
    pub last_hit_at: Option<DateTime<Utc>>,
}

/// One adopted set of lessons.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub number: i64,
    pub at: DateTime<Utc>,
    pub lessons: Vec<String>,
}

/// How much `recall` returns at most.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub lessons: usize,
    pub examples: usize,
    /// Characters of text over every lesson and example together.
    pub chars: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            lessons: 5,
            examples: 3,
            chars: 2000,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Recall {
    pub lessons: Vec<Recalled>,
    pub examples: Vec<Example>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Recalled {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Example {
    pub id: String,
    pub situation: String,
    pub decision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    pub outcome: Option<Verdict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Example {
    fn texts(&mut self) -> Vec<&mut String> {
        let mut v = vec![&mut self.situation, &mut self.decision];
        v.extend(self.result.as_mut());
        v.extend(self.note.as_mut());
        v
    }

    fn chars(&self) -> usize {
        [
            Some(&self.situation),
            Some(&self.decision),
            self.result.as_ref(),
            self.note.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|s| s.chars().count())
        .sum()
    }
}

impl Recall {
    /// Characters of text it holds, the measure `Limits::chars` bounds.
    pub fn chars(&self) -> usize {
        self.lessons
            .iter()
            .map(|l| l.text.chars().count())
            .sum::<usize>()
            + self.examples.iter().map(Example::chars).sum::<usize>()
    }
}

pub struct Store {
    conn: Connection,
    retriever: Box<dyn Retriever>,
}

pub(crate) fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn parse_ts(s: &str) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, e.into())
        })
}

fn parse_ids(s: &str) -> rusqlite::Result<Vec<String>> {
    serde_json::from_str(s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, e.into())
    })
}

const EPISODE: &str =
    "SELECT id, at, situation, decision, result, verdict, note, outcome_at FROM episodes";
const LESSON: &str =
    "SELECT id, body, evidence, adopted_at, active, hits, misses, last_hit_at FROM lessons";

fn episode(r: &Row) -> rusqlite::Result<Episode> {
    let verdict: Option<String> = r.get(5)?;
    Ok(Episode {
        id: r.get(0)?,
        at: parse_ts(&r.get::<_, String>(1)?)?,
        situation: r.get(2)?,
        decision: r.get(3)?,
        result: r.get(4)?,
        // The CHECK constraint keeps anything else out.
        verdict: verdict.map(|v| v.parse().expect("verdict checked by the schema")),
        note: r.get(6)?,
        outcome_at: r
            .get::<_, Option<String>>(7)?
            .map(|s| parse_ts(&s))
            .transpose()?,
    })
}

fn lesson(r: &Row) -> rusqlite::Result<Lesson> {
    Ok(Lesson {
        id: r.get(0)?,
        body: r.get(1)?,
        evidence: parse_ids(&r.get::<_, String>(2)?)?,
        adopted_at: parse_ts(&r.get::<_, String>(3)?)?,
        active: r.get(4)?,
        hits: r.get(5)?,
        misses: r.get(6)?,
        last_hit_at: r
            .get::<_, Option<String>>(7)?
            .map(|s| parse_ts(&s))
            .transpose()?,
    })
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, Box::new(Fts5))
    }

    pub fn open_with(path: &Path, retriever: Box<dyn Retriever>) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        Self::init(conn, retriever)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::open_in_memory_with(Box::new(Fts5))
    }

    pub fn open_in_memory_with(retriever: Box<dyn Retriever>) -> Result<Self> {
        Self::init(Connection::open_in_memory()?, retriever)
    }

    fn init(conn: Connection, retriever: Box<dyn Retriever>) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn, retriever })
    }

    /// Runs `f` so that all it writes stays or none of it does. The write
    /// lock is taken at the start, so another process writing meanwhile makes
    /// it wait out the busy timeout instead of failing halfway; keep `f`
    /// short, and never call a model inside it.
    fn atomic<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(&self.conn) {
            Ok(v) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(v)
            }
            Err(e) => {
                // The error that made it roll back is the one worth telling.
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Records an episode and returns its id. `used` names the lessons the
    /// decision followed, so its outcome counts for or against them.
    pub fn record(
        &self,
        at: DateTime<Utc>,
        situation: &str,
        decision: &str,
        result: Option<&str>,
        used: &[String],
    ) -> Result<String> {
        self.atomic(|tx| {
        let id = ulid::Ulid::generate().to_string();
        tx.execute(
            "INSERT INTO episodes (id, at, situation, decision, result) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, ts(at), situation, decision, result],
        )?;
        for lesson in used {
            let known: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM lessons WHERE id = ?1 AND draft = 0",
                    [lesson],
                    |r| r.get(0),
                )
                .optional()?;
            if known.is_none() {
                bail!("unknown lesson {lesson}");
            }
            tx.execute(
                "INSERT OR IGNORE INTO uses (episode, lesson) VALUES (?1, ?2)",
                params![id, lesson],
            )?;
        }
        Ok(id)
        })
    }

    /// Tells how an episode turned out. Telling it again replaces the verdict
    /// and moves the counts of the lessons it used.
    pub fn outcome(
        &self,
        at: DateTime<Utc>,
        id: &str,
        verdict: Verdict,
        note: Option<&str>,
    ) -> Result<()> {
        self.atomic(|tx| {
        let before = tx
            .query_row("SELECT verdict FROM episodes WHERE id = ?1", [id], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()?
            .ok_or_else(|| anyhow!("unknown episode {id}"))?
            .map(|v| v.parse::<Verdict>())
            .transpose()?;
        tx.execute(
            "UPDATE episodes SET verdict = ?2, note = coalesce(?3, note), outcome_at = ?4 WHERE id = ?1",
            params![id, verdict.as_str(), note, ts(at)],
        )?;
        let count = |v: Verdict, by: i64| -> Result<()> {
            let column = if v == Verdict::Success {
                "hits"
            } else {
                "misses"
            };
            tx.execute(
                &format!(
                    "UPDATE lessons SET {column} = {column} + ?2 \
                     WHERE id IN (SELECT lesson FROM uses WHERE episode = ?1)"
                ),
                params![id, by],
            )?;
            Ok(())
        };
        if let Some(v) = before {
            count(v, -1)?;
        }
        count(verdict, 1)?;
        if verdict == Verdict::Success {
            tx.execute(
                "UPDATE lessons SET last_hit_at = ?2 \
                 WHERE id IN (SELECT lesson FROM uses WHERE episode = ?1)",
                params![id, ts(at)],
            )?;
        }
        Ok(())
        })
    }

    pub fn episode(&self, id: &str) -> Result<Option<Episode>> {
        Ok(self
            .conn
            .query_row(&format!("{EPISODE} WHERE id = ?1"), [id], episode)
            .optional()?)
    }

    /// Episodes with an outcome, newest first.
    pub fn judged_episodes(&self, limit: usize) -> Result<Vec<Episode>> {
        let mut stmt = self.conn.prepare(&format!(
            "{EPISODE} WHERE verdict IS NOT NULL ORDER BY seq DESC LIMIT ?1"
        ))?;
        Ok(stmt
            .query_map([limit as i64], episode)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Episodes whose outcome was told after `t`, oldest first.
    pub fn judged_since(&self, t: DateTime<Utc>) -> Result<Vec<Episode>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{EPISODE} WHERE outcome_at > ?1 ORDER BY seq"))?;
        Ok(stmt
            .query_map([ts(t)], episode)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn insert_lesson(
        &self,
        at: DateTime<Utc>,
        body: &str,
        evidence: &[String],
    ) -> Result<String> {
        let id = ulid::Ulid::generate().to_string();
        self.conn.execute(
            "INSERT INTO lessons (id, body, evidence, adopted_at, active) VALUES (?1, ?2, ?3, ?4, 1)",
            params![id, body, serde_json::to_string(evidence)?, ts(at)],
        )?;
        Ok(id)
    }

    /// Keeps a draft as an inactive lesson, so it is ranked against
    /// situations the same way recall would rank it once adopted.
    pub(crate) fn insert_draft(
        &self,
        at: DateTime<Utc>,
        body: &str,
        evidence: &[String],
    ) -> Result<String> {
        let id = ulid::Ulid::generate().to_string();
        self.conn.execute(
            "INSERT INTO lessons (id, body, evidence, adopted_at, active, draft) \
             VALUES (?1, ?2, ?3, ?4, 0, 1)",
            params![id, body, serde_json::to_string(evidence)?, ts(at)],
        )?;
        Ok(id)
    }

    /// Drops every draft still kept, such as those of a run that failed.
    pub(crate) fn drop_drafts(&self) -> Result<()> {
        self.conn
            .execute("DELETE FROM lessons WHERE draft = 1", [])?;
        Ok(())
    }

    /// Writes what a run of the night decided, at once: the drafts in
    /// `adopted` become lessons and the other drafts go, exactly `set` is
    /// active, a new version is kept if `new_version`, and the changes are
    /// logged with it. Fails if another run made a version since `expected`.
    pub(crate) fn settle(
        &self,
        at: DateTime<Utc>,
        expected: Option<i64>,
        set: &HashSet<String>,
        adopted: &[String],
        new_version: bool,
        changes: &mut [Change],
    ) -> Result<Option<i64>> {
        self.atomic(|tx| {
            let latest: Option<i64> =
                tx.query_row("SELECT max(number) FROM versions", [], |r| r.get(0))?;
            if latest != expected {
                bail!("another run changed the lessons meanwhile; run evolve again");
            }
            for id in adopted {
                tx.execute("UPDATE lessons SET draft = 0 WHERE id = ?1", [id])?;
            }
            tx.execute("DELETE FROM lessons WHERE draft = 1", [])?;
            activate(tx, set)?;
            let version = if new_version {
                Some(insert_version(tx, at, set)?)
            } else {
                None
            };
            for c in changes.iter_mut() {
                c.version = version;
                log(tx, at, c)?;
            }
            Ok(version)
        })
    }

    pub fn set_active(&self, id: &str, active: bool) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE lessons SET active = ?2 WHERE id = ?1",
            params![id, active],
        )?;
        if n == 0 {
            bail!("unknown lesson {id}");
        }
        Ok(())
    }

    pub fn lesson(&self, id: &str) -> Result<Option<Lesson>> {
        Ok(self
            .conn
            .query_row(&format!("{LESSON} WHERE id = ?1"), [id], lesson)
            .optional()?)
    }

    pub fn active_lessons(&self) -> Result<Vec<Lesson>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{LESSON} WHERE active = 1 ORDER BY seq"))?;
        Ok(stmt
            .query_map([], lesson)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Lessons of `among` that fit `situation`, best first.
    pub(crate) fn fitting(
        &self,
        situation: &str,
        among: &HashSet<String>,
        limit: usize,
    ) -> Result<Vec<Lesson>> {
        if among.is_empty() || limit == 0 {
            return Ok(vec![]);
        }
        let ids = pick(
            limit,
            |n| self.retriever.lessons(&self.conn, situation, n),
            |id| Ok(among.contains(id)),
        )?;
        let mut out = Vec::new();
        for id in ids {
            out.extend(self.lesson(&id)?);
        }
        Ok(out)
    }

    /// Judged episodes that fit `text`, best first.
    pub(crate) fn fitting_episodes(&self, text: &str, limit: usize) -> Result<Vec<Episode>> {
        let ids = pick(
            limit,
            |n| self.retriever.episodes(&self.conn, text, n),
            |id| Ok(self.episode(id)?.is_some_and(|e| e.verdict.is_some())),
        )?;
        let mut out = Vec::new();
        for id in ids {
            out.extend(self.episode(&id)?);
        }
        Ok(out)
    }

    /// The active lessons and judged past episodes that fit a situation,
    /// within `limits`.
    pub fn recall(&self, situation: &str, limits: &Limits) -> Result<Recall> {
        let active: HashSet<String> = self.active_lessons()?.into_iter().map(|l| l.id).collect();
        let mut budget = limits.chars;
        let mut lessons = Vec::new();
        for l in self.fitting(situation, &active, limits.lessons)? {
            let mut text = l.body;
            if !fit(&mut budget, &mut [&mut text], lessons.is_empty()) {
                break;
            }
            lessons.push(Recalled { id: l.id, text });
        }
        let mut examples = Vec::new();
        if budget > 0 {
            for e in self.fitting_episodes(situation, limits.examples)? {
                let mut ex = Example {
                    id: e.id,
                    situation: e.situation,
                    decision: e.decision,
                    result: e.result,
                    outcome: e.verdict,
                    note: e.note,
                };
                let first = lessons.is_empty() && examples.is_empty();
                if !fit(&mut budget, &mut ex.texts(), first) {
                    break;
                }
                examples.push(ex);
            }
        }
        Ok(Recall { lessons, examples })
    }

    pub fn version(&self, number: i64) -> Result<Option<Version>> {
        Ok(self
            .conn
            .query_row(
                "SELECT number, at, lessons FROM versions WHERE number = ?1",
                [number],
                version,
            )
            .optional()?)
    }

    pub fn latest_version(&self) -> Result<Option<Version>> {
        Ok(self
            .conn
            .query_row(
                "SELECT number, at, lessons FROM versions ORDER BY number DESC LIMIT 1",
                [],
                version,
            )
            .optional()?)
    }

    /// Makes the lessons of version `number` the active ones again, as a new
    /// version.
    pub fn restore(&self, number: i64, at: DateTime<Utc>) -> Result<i64> {
        self.atomic(|tx| {
            let v = tx
                .query_row(
                    "SELECT number, at, lessons FROM versions WHERE number = ?1",
                    [number],
                    version,
                )
                .optional()?
                .ok_or_else(|| anyhow!("unknown version {number}"))?;
            let set: HashSet<String> = v.lessons.into_iter().collect();
            activate(tx, &set)?;
            let n = insert_version(tx, at, &set)?;
            log(
                tx,
                at,
                &Change {
                    action: Action::Rollback,
                    lesson: None,
                    reason: format!("restored_version_{number}"),
                    version: Some(n),
                    before: None,
                    after: None,
                    replaced: vec![],
                },
            )?;
            Ok(n)
        })
    }

    /// Every change ever made to the lessons, oldest first.
    pub fn changes(&self) -> Result<Vec<Change>> {
        let mut stmt = self.conn.prepare(
            "SELECT action, lesson, reason, version, score_before, score_after, replaced FROM changes ORDER BY seq",
        )?;
        Ok(stmt
            .query_map([], |r| {
                Ok(Change {
                    action: r
                        .get::<_, String>(0)?
                        .parse()
                        .expect("action written by log"),
                    lesson: r.get(1)?,
                    reason: r.get(2)?,
                    version: r.get(3)?,
                    before: r.get(4)?,
                    after: r.get(5)?,
                    replaced: parse_ids(&r.get::<_, String>(6)?)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
}

/// The first `limit` ids that `keep` accepts, from a ranking asked for more
/// and more rows until enough are found or the ranking runs out, so rows
/// left out (inactive lessons, episodes without an outcome) never crowd out
/// the rest however many there are.
fn pick(
    limit: usize,
    rank: impl Fn(usize) -> Result<Vec<String>>,
    keep: impl Fn(&str) -> Result<bool>,
) -> Result<Vec<String>> {
    if limit == 0 {
        return Ok(vec![]);
    }
    let mut want = limit.saturating_mul(4).max(16);
    loop {
        let ranked = rank(want)?;
        let exhausted = ranked.len() < want;
        let mut out = Vec::new();
        for id in ranked {
            if keep(&id)? {
                out.push(id);
                if out.len() == limit {
                    return Ok(out);
                }
            }
        }
        if exhausted {
            return Ok(out);
        }
        want = want.saturating_mul(4);
    }
}

fn insert_version(conn: &Connection, at: DateTime<Utc>, lessons: &HashSet<String>) -> Result<i64> {
    let mut ids: Vec<&String> = lessons.iter().collect();
    ids.sort();
    conn.execute(
        "INSERT INTO versions (at, lessons) VALUES (?1, ?2)",
        params![ts(at), serde_json::to_string(&ids)?],
    )?;
    Ok(conn.last_insert_rowid())
}

fn log(conn: &Connection, at: DateTime<Utc>, c: &Change) -> Result<()> {
    conn.execute(
        "INSERT INTO changes (at, version, action, lesson, reason, score_before, score_after, replaced) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            ts(at),
            c.version,
            c.action.as_str(),
            c.lesson,
            c.reason,
            c.before,
            c.after,
            serde_json::to_string(&c.replaced)?
        ],
    )?;
    Ok(())
}

fn activate(conn: &Connection, lessons: &HashSet<String>) -> Result<()> {
    conn.execute("UPDATE lessons SET active = 0", [])?;
    for id in lessons {
        if conn.execute("UPDATE lessons SET active = 1 WHERE id = ?1", [id])? == 0 {
            bail!("unknown lesson {id}");
        }
    }
    Ok(())
}

fn version(r: &Row) -> rusqlite::Result<Version> {
    Ok(Version {
        number: r.get(0)?,
        at: parse_ts(&r.get::<_, String>(1)?)?,
        lessons: parse_ids(&r.get::<_, String>(2)?)?,
    })
}

/// Takes the texts' characters from `budget`. An item that does not fit is
/// left out, unless it is the first, which is cut to fit so a recall is never
/// empty only because one item is long.
fn fit(budget: &mut usize, texts: &mut [&mut String], first: bool) -> bool {
    let need: usize = texts.iter().map(|t| t.chars().count()).sum();
    if need <= *budget {
        *budget -= need;
        return true;
    }
    if !first || *budget == 0 {
        return false;
    }
    for t in texts.iter_mut() {
        let n = t.chars().count();
        if n <= *budget {
            *budget -= n;
        } else {
            let keep = budget.saturating_sub(1);
            **t = t.chars().take(keep).collect::<String>() + if *budget > 0 { "…" } else { "" };
            *budget = 0;
        }
    }
    true
}
