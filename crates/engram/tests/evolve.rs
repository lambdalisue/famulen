use std::cell::{Cell, RefCell};

use chrono::{DateTime, Duration, TimeZone, Utc};
use famulen_engram::{
    Action, Config, Distiller, Draft, Episode, Judge, Lesson, Retriever, Store, Verdict, evolve,
};
use rusqlite::Connection;

fn t(minutes: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0).unwrap() + Duration::minutes(minutes)
}

/// Every lesson is relevant everywhere, and an episode is found by a word of
/// the query that its situation contains, so a test decides exactly which
/// episodes a draft is replayed on.
struct Words;

impl Retriever for Words {
    fn lessons(&self, conn: &Connection, _text: &str, limit: usize) -> anyhow::Result<Vec<String>> {
        let mut stmt = conn.prepare("SELECT id FROM lessons ORDER BY seq LIMIT ?1")?;
        let ids = stmt
            .query_map([limit as i64], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        Ok(ids)
    }

    fn episodes(&self, conn: &Connection, text: &str, limit: usize) -> anyhow::Result<Vec<String>> {
        let mut stmt = conn.prepare("SELECT id, situation FROM episodes ORDER BY seq")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        let words: Vec<&str> = text.split_whitespace().collect();
        Ok(rows
            .into_iter()
            .filter(|(_, s)| words.iter().any(|w| s.split_whitespace().any(|x| x == *w)))
            .map(|(id, _)| id)
            .take(limit)
            .collect())
    }
}

fn store() -> Store {
    Store::open_in_memory_with(Box::new(Words)).unwrap()
}

/// Hands out the drafts of each night in turn, then nothing.
struct Drafts(RefCell<Vec<Vec<Draft>>>);

impl Drafts {
    fn new(nights: Vec<Vec<Draft>>) -> Self {
        Self(RefCell::new(nights))
    }
}

impl Distiller for Drafts {
    fn distill(&self, _episodes: &[Episode], _lessons: &[Lesson]) -> anyhow::Result<Vec<Draft>> {
        let mut nights = self.0.borrow_mut();
        Ok(if nights.is_empty() {
            vec![]
        } else {
            nights.remove(0)
        })
    }
}

/// Scores by a rule over the lesson texts and the episode's situation.
struct Rule<F: Fn(&[&str], &Episode) -> f64> {
    rule: F,
    calls: Cell<usize>,
}

fn rule<F: Fn(&[&str], &Episode) -> f64>(rule: F) -> Rule<F> {
    Rule {
        rule,
        calls: Cell::new(0),
    }
}

impl<F: Fn(&[&str], &Episode) -> f64> Judge for Rule<F> {
    fn judge(&self, lessons: &[&str], episode: &Episode) -> anyhow::Result<f64> {
        self.calls.set(self.calls.get() + 1);
        Ok((self.rule)(lessons, episode))
    }
}

fn has(lessons: &[&str], word: &str) -> bool {
    lessons.iter().any(|l| l.contains(word))
}

fn draft(body: &str, evidence: &[&str]) -> Draft {
    Draft {
        body: body.into(),
        evidence: evidence.iter().map(|s| s.to_string()).collect(),
        replaces: vec![],
    }
}

/// Records an episode about `situation` and gives it `verdict` at once.
fn done(s: &Store, at: i64, situation: &str, verdict: Verdict) -> String {
    let id = s.record(t(at), situation, "did it", None, &[]).unwrap();
    s.outcome(t(at), &id, verdict, None).unwrap();
    id
}

fn active(s: &Store) -> Vec<String> {
    s.active_lessons()
        .unwrap()
        .into_iter()
        .map(|l| l.body)
        .collect()
}

fn actions(changes: &[famulen_engram::Change]) -> Vec<(Action, String)> {
    changes
        .iter()
        .map(|c| (c.action, c.reason.clone()))
        .collect()
}

/// Two corrections about deploying on friday back the lesson, and a third
/// friday deploy the lesson was not drawn from shows it helps elsewhere.
fn friday(s: &Store) -> (String, String, String) {
    let a = done(s, 0, "friday deploy of api", Verdict::Corrected);
    let b = done(s, 1, "friday deploy of web", Verdict::Failure);
    let c = done(s, 2, "friday deploy of worker", Verdict::Failure);
    (a, b, c)
}

fn helps_on_friday(lessons: &[&str], e: &Episode) -> f64 {
    if has(lessons, "friday") && e.situation.contains("friday") {
        1.0
    } else {
        0.0
    }
}

#[test]
fn adopts_a_lesson_backed_by_several_episodes_that_also_helps_another() {
    let s = store();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    let report = evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();

    assert_eq!(active(&s), vec!["do not deploy on friday"]);
    assert_eq!(report.version, Some(1));
    assert_eq!(report.changes[0].action, Action::Adopt);
    let lesson = s.active_lessons().unwrap().remove(0);
    assert_eq!(lesson.evidence, vec![a, b]);
}

#[test]
fn an_adopted_lesson_is_returned_by_recall() {
    let s = Store::open_in_memory().unwrap();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();

    let r = s
        .recall("may I deploy on friday?", &Default::default())
        .unwrap();
    assert_eq!(r.lessons[0].text, "do not deploy on friday");
}

#[test]
fn a_run_that_fails_halfway_keeps_nothing() {
    let s = store();
    let (a, b, _) = friday(&s);
    let x1 = done(&s, 3, "standup notes x", Verdict::Corrected);
    let x2 = done(&s, 4, "standup notes y", Verdict::Corrected);
    done(&s, 5, "standup notes z", Verdict::Corrected);
    let d = Drafts::new(vec![vec![
        draft("do not deploy on friday", &[&a, &b]),
        draft("keep standup notes short", &[&x1, &x2]),
    ]]);
    struct Breaks;
    impl Judge for Breaks {
        fn judge(&self, lessons: &[&str], e: &Episode) -> anyhow::Result<f64> {
            if has(lessons, "standup") {
                anyhow::bail!("the model is gone");
            }
            Ok(helps_on_friday(lessons, e))
        }
    }
    assert!(evolve(&s, &d, &Breaks, &Config::default(), t(10)).is_err());
    assert!(active(&s).is_empty());
    assert!(s.latest_version().unwrap().is_none());
    assert!(s.changes().unwrap().is_empty());
}

#[test]
fn a_single_correction_is_not_adopted() {
    let s = store();
    let (a, _, _) = friday(&s);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a])]]);
    let report = evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();

    assert!(active(&s).is_empty());
    assert_eq!(report.version, None);
    assert_eq!(
        actions(&report.changes),
        vec![(Action::Reject, "thin_evidence".into())]
    );
}

#[test]
fn the_same_episode_named_twice_counts_once() {
    let s = store();
    let (a, _, _) = friday(&s);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &a])]]);
    evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();
    assert!(active(&s).is_empty());
}

#[test]
fn evidence_without_an_outcome_does_not_count() {
    let s = store();
    let a = done(&s, 0, "friday deploy of api", Verdict::Corrected);
    let b = s
        .record(t(1), "friday deploy of web", "did it", None, &[])
        .unwrap();
    done(&s, 2, "friday deploy of worker", Verdict::Failure);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();
    assert!(active(&s).is_empty());
}

#[test]
fn a_draft_with_no_other_episode_to_replay_is_not_adopted() {
    let s = store();
    let a = done(&s, 0, "friday deploy of api", Verdict::Corrected);
    let b = done(&s, 1, "friday deploy of web", Verdict::Failure);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    let report = evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();

    assert!(active(&s).is_empty());
    assert_eq!(
        actions(&report.changes),
        vec![(Action::Reject, "no_held_out".into())]
    );
}

#[test]
fn a_draft_that_only_helps_the_episodes_it_came_from_is_not_adopted() {
    let s = store();
    let (a, b, _) = friday(&s);
    let (ea, eb) = (a.clone(), b.clone());
    let judge = rule(move |l: &[&str], e: &Episode| {
        if has(l, "friday") && (e.id == ea || e.id == eb) {
            1.0
        } else {
            0.0
        }
    });
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    let report = evolve(&s, &d, &judge, &Config::default(), t(10)).unwrap();

    assert!(active(&s).is_empty());
    assert_eq!(
        actions(&report.changes),
        vec![(Action::Reject, "no_gain_elsewhere".into())]
    );
}

#[test]
fn a_draft_that_makes_the_lessons_worse_is_not_adopted() {
    let s = store();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![
        vec![draft("do not deploy on friday", &[&a, &b])],
        vec![draft("always deploy on friday", &[&a, &b])],
    ]);
    let judge = rule(|l: &[&str], e: &Episode| {
        if !e.situation.contains("friday") {
            0.0
        } else if has(l, "always") {
            -1.0
        } else if has(l, "do not") {
            1.0
        } else {
            0.0
        }
    });
    evolve(&s, &d, &judge, &Config::default(), t(10)).unwrap();
    let report = evolve(&s, &d, &judge, &Config::default(), t(20)).unwrap();

    assert_eq!(active(&s), vec!["do not deploy on friday"]);
    assert_eq!(
        actions(&report.changes),
        vec![(Action::Reject, "worse".into())]
    );
    assert_eq!(report.version, None);
}

#[test]
fn lessons_that_are_worse_together_are_all_reverted() {
    let s = store();
    let a1 = done(&s, 0, "alpha one", Verdict::Failure);
    let a2 = done(&s, 1, "alpha two", Verdict::Failure);
    done(&s, 2, "alpha three", Verdict::Failure);
    let b1 = done(&s, 3, "beta one", Verdict::Failure);
    let b2 = done(&s, 4, "beta two", Verdict::Failure);
    done(&s, 5, "beta three", Verdict::Failure);
    let d = Drafts::new(vec![vec![
        draft("alpha", &[&a1, &a2]),
        draft("beta", &[&b1, &b2]),
    ]]);
    // Each lesson helps its own third episode, but once both are there the
    // alpha episodes go wrong.
    let judge = rule(|l: &[&str], e: &Episode| {
        let (alpha, beta) = (has(l, "alpha"), has(l, "beta"));
        match e.situation.as_str() {
            s if s.starts_with("alpha") && alpha && beta => -1.0,
            "alpha three" if alpha => 1.0,
            "beta three" if beta => 1.0,
            _ => 0.0,
        }
    });
    let report = evolve(&s, &d, &judge, &Config::default(), t(10)).unwrap();

    assert!(active(&s).is_empty());
    assert_eq!(report.version, None);
    let reverted = report
        .changes
        .iter()
        .filter(|c| c.action == Action::Revert)
        .count();
    assert_eq!(reverted, 2);
}

#[test]
fn a_new_version_that_does_worse_on_later_episodes_is_rolled_back() {
    let s = store();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    // The lesson helped on the episodes it was judged on, but the friday
    // episodes that come after it show it was wrong.
    let judge = rule(|l: &[&str], e: &Episode| {
        if !has(l, "friday") || !e.situation.contains("friday") {
            0.0
        } else if e.situation.contains("later") {
            -1.0
        } else {
            1.0
        }
    });
    evolve(&s, &d, &judge, &Config::default(), t(10)).unwrap();
    assert_eq!(active(&s).len(), 1);

    done(&s, 11, "later friday deploy", Verdict::Success);
    let report = evolve(&s, &d, &judge, &Config::default(), t(20)).unwrap();

    assert!(active(&s).is_empty());
    assert_eq!(report.changes[0].action, Action::Rollback);
    assert_eq!(report.version, Some(2));
    assert!(s.version(2).unwrap().unwrap().lessons.is_empty());
}

#[test]
fn a_version_that_holds_up_on_later_episodes_is_kept() {
    let s = store();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();
    done(&s, 11, "later friday deploy", Verdict::Success);
    let report = evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(20)).unwrap();
    assert_eq!(active(&s).len(), 1);
    assert_eq!(report.version, None);
}

#[test]
fn every_change_to_the_lessons_leaves_a_version_to_go_back_to() {
    let s = store();
    let (a, b, _) = friday(&s);
    let x1 = done(&s, 3, "standup notes x", Verdict::Corrected);
    let x2 = done(&s, 4, "standup notes y", Verdict::Corrected);
    done(&s, 5, "standup notes z", Verdict::Corrected);
    let d = Drafts::new(vec![
        vec![draft("do not deploy on friday", &[&a, &b])],
        vec![draft("keep standup notes short", &[&x1, &x2])],
    ]);
    let judge = rule(|l: &[&str], e: &Episode| {
        if (has(l, "friday") && e.situation.contains("friday"))
            || (has(l, "standup") && e.situation.contains("standup"))
        {
            1.0
        } else {
            0.0
        }
    });
    evolve(&s, &d, &judge, &Config::default(), t(10)).unwrap();
    evolve(&s, &d, &judge, &Config::default(), t(20)).unwrap();
    assert_eq!(s.version(1).unwrap().unwrap().lessons.len(), 1);
    assert_eq!(s.version(2).unwrap().unwrap().lessons.len(), 2);

    s.restore(1, t(30)).unwrap();
    assert_eq!(active(&s), vec!["do not deploy on friday"]);
    assert_eq!(s.version(3).unwrap().unwrap().lessons.len(), 1);
}

#[test]
fn a_draft_can_merge_lessons_it_replaces() {
    let s = store();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();
    let old = s.active_lessons().unwrap().remove(0).id;

    let mut merged = draft("do not deploy on friday or before a holiday", &[&a, &b]);
    merged.replaces = vec![old.clone()];
    let d = Drafts::new(vec![vec![merged]]);
    let report = evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(20)).unwrap();

    assert_eq!(
        active(&s),
        vec!["do not deploy on friday or before a holiday"]
    );
    assert!(!s.lesson(&old).unwrap().unwrap().active);
    assert_eq!(report.changes[0].action, Action::Merge);
}

#[test]
fn a_draft_the_same_as_an_active_lesson_is_not_added_again() {
    let s = store();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![
        vec![draft("do not deploy on friday", &[&a, &b])],
        vec![draft("Do not deploy on  Friday", &[&a, &b])],
    ]);
    evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();
    let report = evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(20)).unwrap();
    assert_eq!(active(&s).len(), 1);
    assert_eq!(
        actions(&report.changes),
        vec![(Action::Reject, "duplicate".into())]
    );
}

#[test]
fn a_lesson_that_keeps_missing_is_retired() {
    let s = store();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();
    let lesson = s.active_lessons().unwrap().remove(0).id;
    for i in 0..3 {
        let e = s
            .record(
                t(11 + i),
                "release notes",
                "did it",
                None,
                std::slice::from_ref(&lesson),
            )
            .unwrap();
        s.outcome(t(11 + i), &e, Verdict::Failure, None).unwrap();
    }
    let report = evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(20)).unwrap();
    assert!(active(&s).is_empty());
    assert_eq!(
        actions(&report.changes),
        vec![(Action::Retire, "missing".into())]
    );
}

#[test]
fn a_lesson_that_has_not_helped_for_long_is_retired() {
    let s = store();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();
    let later = t(10) + Duration::days(Config::default().stale_days + 1);
    let report = evolve(&s, &d, &rule(helps_on_friday), &Config::default(), later).unwrap();
    assert!(active(&s).is_empty());
    assert_eq!(
        actions(&report.changes),
        vec![(Action::Retire, "stale".into())]
    );
}

#[test]
fn the_judge_is_asked_once_for_the_same_lessons_and_episode() {
    let s = store();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    let judge = rule(helps_on_friday);
    evolve(&s, &d, &judge, &Config::default(), t(10)).unwrap();
    // Three episodes with the draft; without lessons nothing is asked, and
    // the final check reuses the answers.
    assert_eq!(judge.calls.get(), 3);
}

#[test]
fn every_change_is_logged_with_its_reason() {
    let s = store();
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![vec![
        draft("do not deploy on friday", &[&a, &b]),
        draft("thin", &[&a]),
    ]]);
    evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();
    let log = s.changes().unwrap();
    let got: Vec<_> = log
        .iter()
        .map(|c| (c.action, c.reason.as_str(), c.version))
        .collect();
    assert_eq!(
        got,
        vec![
            (Action::Adopt, "gain", Some(1)),
            (Action::Reject, "thin_evidence", Some(1)),
        ]
    );
}

#[test]
fn a_draft_is_judged_only_where_recall_would_show_it() {
    let s = store();
    let x1 = done(&s, 0, "standup notes x", Verdict::Corrected);
    let x2 = done(&s, 1, "standup notes y", Verdict::Corrected);
    done(&s, 2, "standup notes z", Verdict::Corrected);
    let (a, b, _) = friday(&s);
    let d = Drafts::new(vec![
        vec![draft("keep standup notes short", &[&x1, &x2])],
        vec![draft("do not deploy on friday", &[&a, &b])],
    ]);
    let judge = rule(|l: &[&str], e: &Episode| {
        if (has(l, "friday") && e.situation.contains("friday"))
            || (has(l, "standup") && e.situation.contains("standup"))
        {
            1.0
        } else {
            0.0
        }
    });
    // Recall would show one lesson, and the older standup lesson always
    // ranks first, so the friday draft never reaches a friday episode.
    let config = Config {
        context: 1,
        ..Config::default()
    };
    evolve(&s, &d, &judge, &config, t(10)).unwrap();
    let report = evolve(&s, &d, &judge, &config, t(20)).unwrap();
    assert_eq!(active(&s), vec!["keep standup notes short"]);
    assert_eq!(
        actions(&report.changes),
        vec![(Action::Reject, "no_gain_elsewhere".into())]
    );
}

#[test]
fn a_lesson_keeps_as_evidence_only_the_episodes_that_counted() {
    let s = store();
    let (a, b, _) = friday(&s);
    let open = s
        .record(t(3), "friday deploy of db", "did it", None, &[])
        .unwrap();
    let d = Drafts::new(vec![vec![draft(
        "do not deploy on friday",
        &[&a, "nope", &open, &b, &a],
    )]]);
    evolve(&s, &d, &rule(helps_on_friday), &Config::default(), t(10)).unwrap();
    assert_eq!(s.active_lessons().unwrap()[0].evidence, vec![a, b]);
}

#[test]
fn episodes_can_be_recorded_while_the_models_are_asked() {
    let dir = std::env::temp_dir().join(format!("engram-evolve-{}", ulid::Ulid::generate()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("engram.sqlite3");
    let s = Store::open(&path).unwrap();
    let (a, b, _) = friday(&s);
    let secretary = Store::open(&path).unwrap();
    let recorded = RefCell::new(Vec::new());
    // Each judge call stands for minutes of a model; the secretary records
    // and judges episodes in the meantime, before and after the run's first
    // write.
    let judge = rule(|l: &[&str], e: &Episode| {
        let id = secretary
            .record(t(30), "standup notes", "wrote them", None, &[])
            .unwrap();
        secretary
            .outcome(t(30), &id, Verdict::Success, None)
            .unwrap();
        recorded.borrow_mut().push(id);
        helps_on_friday(l, e)
    });
    let d = Drafts::new(vec![vec![draft("do not deploy on friday", &[&a, &b])]]);
    let report = evolve(&s, &d, &judge, &Config::default(), t(10)).unwrap();

    assert_eq!(report.version, Some(1));
    assert_eq!(active(&s), vec!["do not deploy on friday"]);
    assert!(!recorded.borrow().is_empty());
    for id in recorded.borrow().iter() {
        assert!(s.episode(id).unwrap().unwrap().verdict.is_some());
    }
    drop((s, secretary));
    std::fs::remove_dir_all(dir).unwrap();
}
