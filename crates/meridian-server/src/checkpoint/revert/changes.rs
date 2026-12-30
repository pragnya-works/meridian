use super::{Change, GONE, Wanted};
use crate::checkpoint::files::Entry;
use crate::checkpoint::staging::{Base, records};
use std::collections::{BTreeMap, HashMap};

pub(super) fn diff_tree<'a>(before: &'a str, after: &'a str) -> [&'a str; 8] {
    [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        before,
        after,
    ]
}

pub(super) fn changes(store: &Base, before: &str, after: &str) -> Result<Vec<Change>, String> {
    let raw = store
        .git_bytes(&diff_tree(before, after), None, false)
        .map_err(|error| {
            if [before, after].iter().any(|commit| lacks(store, commit)) {
                GONE.to_owned()
            } else {
                error
            }
        })?;
    Ok(parse_changes(&raw))
}

fn lacks(store: &Base, commit: &str) -> bool {
    !store.repo.join("HEAD").exists()
        || store
            .command(&["cat-file", "-e", commit], false)
            .output()
            .is_ok_and(|output| output.status.code() == Some(1))
}

pub(super) fn parse_changes(raw: &[u8]) -> Vec<Change> {
    let mut records = records(raw);
    let mut changes = Vec::new();
    while let (Some(change), Some(path)) = (records.next(), records.next()) {
        let change = String::from_utf8_lossy(change);
        let fields = change
            .trim_start_matches(':')
            .split(' ')
            .collect::<Vec<_>>();
        let [old_mode, new_mode, old_id, new_id, ..] = fields[..] else {
            continue;
        };
        let entry = |mode: &str, id: &str| {
            (mode != "000000").then(|| Entry {
                mode: mode.to_owned(),
                id: id.to_owned(),
            })
        };
        changes.push(Change {
            path: path.to_vec(),
            before: entry(old_mode, old_id),
            after: entry(new_mode, new_id),
        });
    }
    changes
}

pub(super) fn entries(
    base: &Base,
    tree: &str,
    wanted: &BTreeMap<Vec<u8>, Wanted>,
) -> Result<HashMap<Vec<u8>, Entry>, String> {
    let listed = base.git_bytes(&["ls-tree", "-r", "-z", "--full-tree", tree], None, false)?;
    Ok(records(&listed)
        .filter_map(|record| {
            let tab = record.iter().position(|byte| *byte == b'\t')?;
            let path = &record[tab + 1..];
            if !wanted.contains_key(path) {
                return None;
            }
            let fields = String::from_utf8_lossy(&record[..tab]).into_owned();
            let mut fields = fields.split(' ');
            Some((
                path.to_vec(),
                Entry {
                    mode: fields.next()?.to_owned(),
                    id: fields.nth(1)?.to_owned(),
                },
            ))
        })
        .collect())
}
