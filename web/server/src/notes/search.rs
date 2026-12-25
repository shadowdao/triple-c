//! Finding notes by words, with the full text search of Postgres. It knows no language:
//! a word finds itself and longer ones that begin with it.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{Note, Row};
use crate::secrets::SHARED_FOR;

/// How many notes one search finds at most.
pub const MOST: usize = 10;
/// How many characters of a note's text it shows.
const EXCERPT: usize = 300;
/// How many of them may be before what was found.
const BEFORE: usize = 60;

/// What a search found, the best first.
pub struct Found {
    /// Each with an excerpt in place of its text.
    pub notes: Vec<Note>,
    pub are_more: bool,
}

/// Why there was no search.
#[derive(Debug)]
pub enum NoSearch {
    /// There is nothing in the words that could be found.
    NoWord,
    Failed(anyhow::Error),
}

#[derive(sqlx::FromRow)]
struct FoundRow {
    #[sqlx(flatten)]
    row: Row,
    words: Option<Vec<String>>,
}

/// The notes that `user` may read and that have one of `words`: those of `project`
/// first, then those with most of the words, then those with most of them in the title.
/// Without words, the latest.
pub async fn search(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    words: &str,
    project: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Found, NoSearch> {
    let most = MOST as i64 + 1;
    let rows: Result<Vec<FoundRow>, _> = match words.trim().is_empty() {
        true => {
            let latest = sqlx::query_as(concat!(
                "SELECT ",
                super::columns!(),
                ", NULL::text[] AS words FROM notes n ",
                super::joins!(),
                " WHERE n.deleted_at IS NULL AND ",
                super::may_read!(),
                " ORDER BY coalesce(n.project = $3, false) DESC, n.changed_at DESC, n.id LIMIT $4"
            ));
            let latest = latest.bind(user).bind(now - SHARED_FOR);
            latest.bind(project).bind(most).fetch_all(&mut **tx).await
        }
        false => {
            // Each word is looked up in the index by itself. One query for all of them would
            // need the words of each note again, to count them: 1 s for 13,000 long notes
            // that have the words, and not 75 ms.
            let query = sqlx::query_as(concat!(
                "WITH words AS MATERIALIZED (
                     SELECT lexeme,
                         (quote_literal(lexeme) || CASE WHEN length(lexeme) > 1 THEN ':*' ELSE '' END)
                             ::tsquery AS q
                     FROM unnest(to_tsvector('simple'::regconfig, $5))
                     ORDER BY positions[1] LIMIT 16
                 ), found AS (
                     SELECT n.id, count(*) AS count FROM words w JOIN notes n ON n.search @@ w.q
                     WHERE n.deleted_at IS NULL AND ",
                super::may_read!(),
                "    GROUP BY n.id
                 )
                 SELECT ",
                super::columns!(),
                ", (SELECT array_agg(lexeme) FROM words) AS words
                 FROM found JOIN notes n ON n.id = found.id ",
                super::joins!(),
                " ORDER BY coalesce(n.project = $3, false) DESC, found.count DESC,
                     (SELECT count(*) FROM words w
                      WHERE to_tsvector('simple'::regconfig, translate(n.title, $6, $7)) @@ w.q) DESC,
                     n.changed_at DESC, n.id
                 LIMIT $4"
            ));
            let words = apart(words);
            if !words.chars().any(char::is_alphanumeric) {
                return Err(NoSearch::NoWord);
            }
            let query = query.bind(user).bind(now - SHARED_FOR).bind(project);
            let query = query.bind(most).bind(words);
            // As in the migration.
            let query = query.bind(PUNCTUATION).bind(" ".repeat(PUNCTUATION.len()));
            query.fetch_all(&mut **tx).await
        }
    };
    let mut rows = rows
        .context("cannot search the notes")
        .map_err(NoSearch::Failed)?;
    let are_more = rows.len() > MOST;
    rows.truncate(MOST);
    let notes = rows
        .into_iter()
        .map(|found| {
            let mut note = Note::from(found.row);
            note.text = excerpt(&note.text, &found.words.unwrap_or_default());
            note
        })
        .collect();
    Ok(Found { notes, are_more })
}

const PUNCTUATION: &str = r##"!"#$%&'()*+,-./:;<=>?@[\]^_`{|}~"##;

/// The words with spaces for ASCII's punctuation, which `notes.search` has none of, and
/// for what the database would not take.
fn apart(words: &str) -> String {
    let is_between = |c: char| c.is_control() || PUNCTUATION.contains(c);
    words.replace(is_between, " ")
}

/// A piece of `text` around the first of `words`, or its beginning.
fn excerpt(text: &str, words: &[String]) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= EXCERPT {
        return text.into();
    }
    let found = (0..chars.len()).find(|&at| {
        let is_begin = at == 0 || !chars[at - 1].is_alphanumeric();
        is_begin && words.iter().any(|word| begins(&chars[at..], word))
    });
    let mut from = found.unwrap_or(0).saturating_sub(BEFORE);
    if from > 0 {
        // Not in the middle of a word, if there is another before what was found.
        let space = chars[from..from + BEFORE].iter();
        from += space
            .clone()
            .position(|c| c.is_whitespace())
            .map_or(0, |at| at + 1);
    }
    let room = EXCERPT - 2;
    let to = (from + room).min(chars.len());
    let from = from.min(to.saturating_sub(room));
    let piece: String = chars[from..to].iter().collect();
    let before = if from > 0 { "…" } else { "" };
    let after = if to < chars.len() { "…" } else { "" };
    format!("{before}{piece}{after}")
}

/// Whether `text` begins with `word`, which is in lower case.
fn begins(text: &[char], word: &str) -> bool {
    let mut lower = text.iter().flat_map(|c| c.to_lowercase());
    word.chars().all(|c| lower.next() == Some(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_excerpt_is_around_the_first_word_that_was_found() {
        let word = |word: &str| [word.to_owned()];
        assert_eq!(excerpt("short", &word("x")), "short");
        let long = "wört ".repeat(200) + "Größe " + &"wört ".repeat(200);
        let piece = excerpt(&long, &word("größ"));
        assert!(
            piece.contains("Größe") && piece.starts_with("…wört"),
            "{piece}"
        );
        assert!(piece.ends_with('…') && piece.chars().count() <= EXCERPT);
        for (text, words) in [
            (long.clone(), word("nothing")),
            ("x".repeat(1000), word("x")),
            ("a ".repeat(500) + "end", word("end")),
            ("x".repeat(1000) + " end", word("end")),
        ] {
            let piece = excerpt(&text, &words);
            assert!(piece.chars().count() <= EXCERPT, "{piece}");
            assert!(words[0] != "end" || piece.ends_with("end"), "{piece}");
        }
    }

    #[test]
    fn the_same_punctuation_is_left_out_as_in_the_database() {
        let migration = include_str!("../../migrations/0019_notes.sql");
        let written = PUNCTUATION.replace('\'', "''");
        assert_eq!(migration.matches(&*written).count(), 2);
        assert_eq!(PUNCTUATION.len(), 32);
        assert_eq!(apart("a.b_c\0d"), "a b c d");
    }
}
