//! In-process keyset paging over immutable, ordered query matches.

use std::{
    fmt,
    sync::{Arc, Weak},
};
use uuid::Uuid;

/// Inclusive maximum number of matches in one page.
pub const MAX_PAGE_SIZE: usize = 10_000;

/// An opaque continuation for this exact prepared query result, not a serialized token.
/// Dropping the result revokes the cursor and releases its rows and query text.
#[derive(Clone)]
pub struct Cursor {
    query: Weak<Query>,
    last: Key,
}

impl fmt::Debug for Cursor {
    /// Hide the internal continuation and the source query text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cursor").finish_non_exhaustive()
    }
}

/// One page and the exact unpaged count for the captured query, even on the final page.
#[derive(Debug)]
pub struct Page<'a, T> {
    pub rows: &'a [T],
    pub total_count: usize,
    pub next: Option<Cursor>,
}

/// Refusals produce no partial page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    InvalidSize,
    StaleRevision,
    ForeignCursor,
}

impl fmt::Display for Error {
    /// Separate input limits, stale source authority, and misplaced continuations.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidSize => "Page size must be between 1 and 10000.",
            Self::StaleRevision => "The query result is stale; run the query again.",
            Self::ForeignCursor => "The cursor does not belong to this query result.",
        })
    }
}

impl std::error::Error for Error {}

/// Stable ascending kind rank followed by UUID bytes; never a vector position.
pub(crate) type Key = (u8, Uuid);

struct Query {
    text: Box<str>,
    revision: u64,
}

/// One immutable key-sorted row collection. Producers supply a unique key per authored row.
pub(crate) struct Pages<T> {
    query: Arc<Query>,
    rows: Vec<T>,
    key: fn(&T) -> Key,
}

impl<T> fmt::Debug for Pages<T> {
    /// Summarize size and revision without exposing query text or potentially large rows.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pages").field("rows", &self.rows.len()).field("revision", &self.query.revision).finish_non_exhaustive()
    }
}

impl<T> Pages<T> {
    /// Prepare a stable order once. Page reads neither re-sort nor re-run the query.
    pub(crate) fn new(text: &str, revision: u64, mut rows: Vec<T>, key: fn(&T) -> Key) -> Self {
        rows.sort_unstable_by_key(key);
        Self { query: Arc::new(Query { text: text.into(), revision }), rows, key }
    }

    /// Inspect the captured query text without copying it.
    pub(crate) fn text(&self) -> &str {
        &self.query.text
    }

    /// The stable unpaged rows; callers cannot reorder or replace them.
    pub(crate) fn rows(&self) -> &[T] {
        &self.rows
    }

    /// Read at most `size` rows after an optional continuation. The producer must check the
    /// exact source session/snapshot rather than treating equal numeric revisions as authority.
    pub(crate) fn page(&self, size: usize, after: Option<&Cursor>, is_current: bool) -> Result<Page<'_, T>, Error> {
        if !is_current {
            return Err(Error::StaleRevision);
        }
        if !(1..=MAX_PAGE_SIZE).contains(&size) {
            return Err(Error::InvalidSize);
        }
        let start = if let Some(cursor) = after {
            if !cursor.query.ptr_eq(&Arc::downgrade(&self.query)) {
                return Err(Error::ForeignCursor);
            }
            self.rows.partition_point(|row| (self.key)(row) <= cursor.last)
        } else {
            0
        };
        let end = start.saturating_add(size).min(self.rows.len());
        let rows = self.rows.get(start..end).unwrap_or_default();
        let next = rows.last().filter(|_| end < self.rows.len()).map(|row| Cursor { query: Arc::downgrade(&self.query), last: (self.key)(row) });
        Ok(Page { rows, total_count: self.rows.len(), next })
    }
}

#[cfg(test)]
mod tests;
