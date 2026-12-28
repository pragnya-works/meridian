use crate::domain::{Checkpoint, Message, Run, RuntimeRequest, TurnItem};
use crate::git::GitOperation;
use chrono::{DateTime, Utc};

pub trait Record: Clone {
    fn id(&self) -> &str;
    fn place(&self) -> (i64, &str);
}

pub fn find<'a, T: Record>(records: &'a [T], id: &str) -> Option<&'a T> {
    records.iter().rfind(|record| record.id() == id)
}

pub(super) fn put<T: Record>(records: &mut Vec<T>, record: &T) {
    let known = records.iter().rposition(|held| held.id() == record.id());
    if let Some(at) = known {
        if records[at].place() == record.place() {
            records[at] = record.clone();
            return;
        }
        records.remove(at);
    }
    let before = records
        .iter()
        .rposition(|held| held.place() <= record.place());
    records.insert(before.map_or(0, |at| at + 1), record.clone());
}

macro_rules! records {
    ($($record:ty => |$held:ident| $place:expr),* $(,)?) => {$(
        impl Record for $record {
            fn id(&self) -> &str {
                self.id.as_str()
            }

            fn place(&self) -> (i64, &str) {
                let $held = self;
                $place
            }
        }
    )*};
}

fn saved_time(time: DateTime<Utc>) -> i64 {
    time.timestamp_micros()
}

records! {
    Run => |run| (run.ordinal.into(), ""),
    TurnItem => |item| (item.ordinal.into(), ""),
    Checkpoint => |checkpoint| (checkpoint.ordinal.into(), ""),
    Message => |message| (saved_time(message.created_at), message.id.as_str()),
    RuntimeRequest => |request| (saved_time(request.created_at), request.id.as_str()),
    GitOperation => |operation| (saved_time(operation.created_at), operation.id.as_str()),
}
