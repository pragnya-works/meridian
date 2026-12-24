use super::TICKET_TTL;
use axum::http::HeaderMap;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

pub(super) struct AuthState {
    master_token: Option<String>,
    tickets: Mutex<HashMap<String, Instant>>,
}

impl AuthState {
    pub(super) fn new(master_token: Option<String>) -> Self {
        Self {
            master_token,
            tickets: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn bearer_valid(&self, headers: &HeaderMap) -> bool {
        let Some(master_token) = &self.master_token else {
            return true;
        };
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|token| constant_time_eq(token.as_bytes(), master_token.as_bytes()))
    }

    pub(super) fn issue_ticket(&self) -> String {
        let ticket = uuid::Uuid::new_v4().simple().to_string();
        self.tickets
            .lock()
            .expect("auth ticket mutex poisoned")
            .insert(ticket.clone(), Instant::now() + TICKET_TTL);
        ticket
    }

    pub(super) fn ticket_valid(&self, ticket: &str) -> bool {
        let mut tickets = self.tickets.lock().expect("auth ticket mutex poisoned");
        let now = Instant::now();
        tickets.retain(|_, expires| *expires > now);
        tickets.remove(ticket).is_some()
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |diff, (left, right)| diff | (left ^ right))
        == 0
}
