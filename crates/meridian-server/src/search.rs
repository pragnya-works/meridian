//! Searching what was said in threads.

use crate::{Runtime, RuntimeResult};
use meridian_core::search::SearchQuery;
use meridian_store::MessageMatches;

/// How many threads a search names unless it asks for another number.
const DEFAULT_MATCHES: usize = 20;
/// The most threads one search names.
pub const MAX_MATCHES: usize = 50;

impl Runtime {
    /// The threads with a message that matches `query`. A query with no words
    /// matches nothing.
    pub async fn search_messages(
        &self,
        query: &str,
        limit: Option<usize>,
    ) -> RuntimeResult<MessageMatches> {
        let Some(query) = SearchQuery::parse(query) else {
            return Ok(MessageMatches::default());
        };
        let limit = limit.unwrap_or(DEFAULT_MATCHES).clamp(1, MAX_MATCHES);
        Ok(self.store.search_messages(query, limit).await?)
    }
}
