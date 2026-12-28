use super::*;
use crate::migrations::migrated;

fn waiting(files: &[Vec<u8>]) -> Connection {
    let connection = migrated(Connection::open_in_memory().unwrap()).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE message_attachments (
               message_id TEXT NOT NULL REFERENCES projection_messages(message_id) ON DELETE CASCADE,
               ordinal INTEGER NOT NULL, size INTEGER NOT NULL, content BLOB NOT NULL,
               PRIMARY KEY (message_id, ordinal));
             INSERT INTO projection_messages VALUES ('msg_a','thr_a',NULL,'','','','','','{}');",
        )
        .unwrap();
    for (index, file) in files.iter().enumerate() {
        connection
            .execute(
                "INSERT INTO message_attachments VALUES ('msg_a',?1,?2,?3)",
                params![index as i64, file.len() as i64, file],
            )
            .unwrap();
    }
    connection
}

fn limit_pages(connection: &Connection, pages: i64) {
    connection
        .query_row(&format!("PRAGMA max_page_count={pages}"), [], |_| Ok(()))
        .unwrap();
}

#[test]
fn a_full_disk_stops_the_upgrade_without_losing_anything_and_it_resumes() {
    let files = [vec![1; 400_000], vec![2; 400_000], vec![3; 400_000]];
    let mut connection = waiting(&files);
    let readable = |connection: &Connection| {
        let id = MessageId::parse("msg_a").unwrap();
        for (index, file) in files.iter().enumerate() {
            let found = attachment_bytes(connection, &id, index).unwrap();
            assert_eq!(found.as_ref(), Some(file));
        }
    };
    let pages: i64 = connection
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    limit_pages(&connection, pages + 5);
    let error = upgrade_next(&mut connection).unwrap_err().to_string();
    assert!(error.contains("full"), "the cause is named: {error}");
    readable(&connection);

    limit_pages(&connection, pages + 120);
    let mut moved = 0;
    while let AttachmentUpgrade::Moved { .. } = upgrade_next(&mut connection).unwrap() {
        moved += 1;
        readable(&connection);
    }
    assert_eq!(
        moved, 3,
        "room for one more file is enough to move them all"
    );
    assert!(!awaits_upgrade(&connection).unwrap());
    readable(&connection);
}
