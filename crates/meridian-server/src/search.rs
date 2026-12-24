use crate::Runtime;
use crate::error::RuntimeResult;
use meridian_core::search::SearchQuery;
use meridian_store::MessageMatches;

const DEFAULT_MATCHES: usize = 20;
pub const MAX_MATCHES: usize = 50;

impl Runtime {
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
