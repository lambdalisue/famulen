use anyhow::Result;
use rusqlite::Connection;

/// Finds the lessons and episodes that fit a text, best first. The store
/// keeps the rows; a retriever only ranks them, so another way of searching
/// can take the place of full-text search.
pub trait Retriever {
    /// Ids of lessons, active or not, that fit `text`.
    fn lessons(&self, conn: &Connection, text: &str, limit: usize) -> Result<Vec<String>>;
    /// Ids of episodes, with an outcome or not, that fit `text`.
    fn episodes(&self, conn: &Connection, text: &str, limit: usize) -> Result<Vec<String>>;
}

/// SQLite's FTS5 with the trigram tokenizer, ranked by BM25. Trigrams match
/// Japanese, which has no spaces between words, as well as English.
pub struct Fts5;

/// The most trigrams one query asks for; a long situation is cut here.
const MAX_TRIGRAMS: usize = 64;

impl Retriever for Fts5 {
    fn lessons(&self, conn: &Connection, text: &str, limit: usize) -> Result<Vec<String>> {
        rank(
            conn,
            "SELECT l.id FROM lessons_fts f JOIN lessons l ON l.seq = f.rowid \
             WHERE lessons_fts MATCH ?1 ORDER BY bm25(lessons_fts) LIMIT ?2",
            text,
            limit,
        )
    }

    fn episodes(&self, conn: &Connection, text: &str, limit: usize) -> Result<Vec<String>> {
        rank(
            conn,
            "SELECT e.id FROM episodes_fts f JOIN episodes e ON e.seq = f.rowid \
             WHERE episodes_fts MATCH ?1 ORDER BY bm25(episodes_fts) LIMIT ?2",
            text,
            limit,
        )
    }
}

fn rank(conn: &Connection, sql: &str, text: &str, limit: usize) -> Result<Vec<String>> {
    let Some(query) = query(text) else {
        return Ok(vec![]);
    };
    let mut stmt = conn.prepare_cached(sql)?;
    let ids = stmt
        .query_map(rusqlite::params![query, limit as i64], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(ids)
}

/// Any trigram of the text, so the more a row shares, the higher BM25 puts
/// it. Passing the text as one phrase would ask for all of it in order.
fn query(text: &str) -> Option<String> {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    let mut grams: Vec<String> = Vec::new();
    for w in chars.windows(3) {
        if w.iter().any(|c| c.is_whitespace()) {
            continue;
        }
        let g: String = w.iter().collect();
        if !grams.contains(&g) {
            grams.push(g);
        }
        if grams.len() == MAX_TRIGRAMS {
            break;
        }
    }
    if grams.is_empty() {
        return None;
    }
    Some(
        grams
            .iter()
            .map(|g| format!("\"{}\"", g.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

#[cfg(test)]
mod tests {
    use super::query;

    #[test]
    fn a_query_asks_for_any_trigram_and_quotes_them() {
        assert_eq!(
            query("a\"bc d").as_deref(),
            Some("\"a\"\"b\" OR \"\"\"bc\"")
        );
    }

    #[test]
    fn text_shorter_than_a_trigram_has_no_query() {
        assert_eq!(query("ab"), None);
        assert_eq!(query("a b c"), None);
    }
}
