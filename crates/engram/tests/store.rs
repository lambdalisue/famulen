use chrono::{DateTime, Duration, TimeZone, Utc};
use famulen_engram::{Limits, Store, Verdict};

fn t(minutes: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0).unwrap() + Duration::minutes(minutes)
}

fn store() -> Store {
    Store::open_in_memory().unwrap()
}

#[test]
fn record_returns_a_new_id_for_each_episode() {
    let s = store();
    let a = s
        .record(t(0), "deploy on friday", "deployed", None, &[])
        .unwrap();
    let b = s
        .record(t(1), "deploy on friday", "deployed", None, &[])
        .unwrap();
    assert_ne!(a, b);
    let e = s.episode(&a).unwrap().unwrap();
    assert_eq!(e.situation, "deploy on friday");
    assert_eq!(e.verdict, None);
}

#[test]
fn outcome_adds_a_verdict_and_note_later() {
    let s = store();
    let id = s
        .record(
            t(0),
            "reply to the landlord",
            "replied tersely",
            Some("sent"),
            &[],
        )
        .unwrap();
    s.outcome(t(5), &id, Verdict::Corrected, Some("be polite"))
        .unwrap();
    let e = s.episode(&id).unwrap().unwrap();
    assert_eq!(e.result.as_deref(), Some("sent"));
    assert_eq!(e.verdict, Some(Verdict::Corrected));
    assert_eq!(e.note.as_deref(), Some("be polite"));
    assert_eq!(e.outcome_at, Some(t(5)));
}

#[test]
fn outcome_for_an_unknown_episode_is_an_error() {
    let s = store();
    assert!(s.outcome(t(0), "nope", Verdict::Success, None).is_err());
}

#[test]
fn outcome_counts_hits_and_misses_on_the_lessons_the_episode_used() {
    let s = store();
    let lesson = s.insert_lesson(t(0), "ask before deploying", &[]).unwrap();
    let a = s
        .record(t(1), "deploy", "asked", None, std::slice::from_ref(&lesson))
        .unwrap();
    let b = s
        .record(
            t(2),
            "deploy",
            "did not ask",
            None,
            std::slice::from_ref(&lesson),
        )
        .unwrap();
    s.outcome(t(3), &a, Verdict::Success, None).unwrap();
    s.outcome(t(4), &b, Verdict::Failure, None).unwrap();
    let l = s.lesson(&lesson).unwrap().unwrap();
    assert_eq!((l.hits, l.misses), (1, 1));
    // A changed verdict moves the count rather than adding to it.
    s.outcome(t(5), &b, Verdict::Success, None).unwrap();
    let l = s.lesson(&lesson).unwrap().unwrap();
    assert_eq!((l.hits, l.misses), (2, 0));
}

#[test]
fn record_refuses_a_lesson_it_does_not_know() {
    let s = store();
    assert!(s.record(t(0), "x", "y", None, &["nope".into()]).is_err());
}

#[test]
fn recall_returns_matching_active_lessons_and_examples_with_an_outcome() {
    let s = store();
    let on = s
        .insert_lesson(t(0), "never deploy on friday evening", &[])
        .unwrap();
    let off = s
        .insert_lesson(t(0), "deploy on friday is fine", &[])
        .unwrap();
    s.set_active(&off, false).unwrap();
    let done = s
        .record(t(1), "deploy on friday", "deployed", None, &[])
        .unwrap();
    s.outcome(t(2), &done, Verdict::Failure, Some("broke prod"))
        .unwrap();
    s.record(t(3), "deploy on friday", "waiting", None, &[])
        .unwrap();

    let r = s
        .recall("should I deploy on friday?", &Limits::default())
        .unwrap();
    let lessons: Vec<_> = r.lessons.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(lessons, vec![on.as_str()]);
    let examples: Vec<_> = r.examples.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(examples, vec![done.as_str()]);
    assert_eq!(r.examples[0].outcome, Some(Verdict::Failure));
}

#[test]
fn recall_matches_japanese_without_spaces() {
    let s = store();
    let id = s
        .insert_lesson(t(0), "大家への返信は丁寧語で書く", &[])
        .unwrap();
    s.insert_lesson(t(0), "金曜の夕方には反映しない", &[])
        .unwrap();
    let r = s
        .recall("大家さんへの返信を書く", &Limits::default())
        .unwrap();
    assert_eq!(r.lessons.first().map(|l| l.id.as_str()), Some(id.as_str()));
    assert_eq!(r.lessons.len(), 1);
}

#[test]
fn recall_returns_no_more_items_than_the_limits() {
    let s = store();
    for i in 0..10 {
        s.insert_lesson(t(i), &format!("deploy rule number {i}"), &[])
            .unwrap();
        let e = s
            .record(t(i), &format!("deploy case {i}"), "x", None, &[])
            .unwrap();
        s.outcome(t(i), &e, Verdict::Success, None).unwrap();
    }
    let limits = Limits {
        lessons: 3,
        examples: 2,
        chars: 10_000,
    };
    let r = s.recall("deploy", &limits).unwrap();
    assert_eq!(r.lessons.len(), 3);
    assert_eq!(r.examples.len(), 2);
}

#[test]
fn recall_keeps_its_text_within_the_character_limit() {
    let s = store();
    for i in 0..5 {
        s.insert_lesson(t(i), &format!("deploy {i} {}", "z".repeat(100)), &[])
            .unwrap();
    }
    let limits = Limits {
        lessons: 5,
        examples: 5,
        chars: 150,
    };
    let r = s.recall("deploy", &limits).unwrap();
    assert!(r.chars() <= 150, "{} chars", r.chars());
    assert_eq!(r.lessons.len(), 1);
}

#[test]
fn recall_shortens_a_single_item_longer_than_the_limit() {
    let s = store();
    s.insert_lesson(t(0), &format!("deploy {}", "z".repeat(500)), &[])
        .unwrap();
    let limits = Limits {
        lessons: 5,
        examples: 5,
        chars: 50,
    };
    let r = s.recall("deploy", &limits).unwrap();
    assert_eq!(r.lessons.len(), 1);
    assert!(r.chars() <= 50);
}

#[test]
fn recall_of_a_situation_too_short_to_search_is_empty() {
    let s = store();
    s.insert_lesson(t(0), "ab", &[]).unwrap();
    let r = s.recall("ab", &Limits::default()).unwrap();
    assert!(r.lessons.is_empty());
}

#[test]
fn a_database_file_keeps_what_was_recorded() {
    let dir = std::env::temp_dir().join(format!("engram-test-{}", ulid::Ulid::generate()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("engram.sqlite3");
    let id = Store::open(&path)
        .unwrap()
        .record(t(0), "a", "b", None, &[])
        .unwrap();
    assert!(Store::open(&path).unwrap().episode(&id).unwrap().is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn inactive_lessons_never_crowd_out_an_active_one() {
    let s = store();
    for i in 0..50 {
        let id = s
            .insert_lesson(t(i), &format!("deploy friday deploy friday {i}"), &[])
            .unwrap();
        s.set_active(&id, false).unwrap();
    }
    let on = s.insert_lesson(t(60), "deploy notes", &[]).unwrap();
    let limits = Limits {
        lessons: 1,
        ..Limits::default()
    };
    let r = s.recall("deploy friday", &limits).unwrap();
    assert_eq!(
        r.lessons.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(),
        vec![on.as_str()]
    );
}

#[test]
fn episodes_without_an_outcome_never_crowd_out_an_example() {
    let s = store();
    for i in 0..50 {
        s.record(
            t(i),
            &format!("deploy friday deploy friday {i}"),
            "x",
            None,
            &[],
        )
        .unwrap();
    }
    let judged = s.record(t(60), "deploy notes", "x", None, &[]).unwrap();
    s.outcome(t(61), &judged, Verdict::Success, None).unwrap();
    let limits = Limits {
        examples: 1,
        ..Limits::default()
    };
    let r = s.recall("deploy friday", &limits).unwrap();
    assert_eq!(
        r.examples.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec![judged.as_str()]
    );
}

#[test]
fn restoring_an_unknown_version_changes_nothing() {
    let s = store();
    assert!(s.restore(1, t(0)).is_err());
    assert!(s.latest_version().unwrap().is_none());
    assert!(s.changes().unwrap().is_empty());
}
