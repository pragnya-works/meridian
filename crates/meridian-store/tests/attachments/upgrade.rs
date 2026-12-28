use super::{LIMIT, Saved, described, pretend_size};
use meridian_core::ids::MessageId;
use meridian_store::{AttachmentUpgrade, StoreError};

const OLD_TABLE: &str = "CREATE TABLE IF NOT EXISTS message_attachments (
  message_id TEXT NOT NULL REFERENCES projection_messages(message_id) ON DELETE CASCADE,
  ordinal INTEGER NOT NULL,
  size INTEGER NOT NULL,
  content BLOB NOT NULL,
  PRIMARY KEY (message_id, ordinal)
);";

const TO_OLD: &str = "INSERT INTO message_attachments
  SELECT message_id,ordinal,size,content FROM attachment_refs JOIN attachment_blobs USING(sha256)
   ORDER BY attachment_refs.rowid;
DELETE FROM attachment_refs;";

const FORGET_NEW: &str = "DROP TABLE attachment_refs; DROP TABLE attachment_blobs;";

impl Saved {
    fn as_an_older_build_left_it(&self) {
        let sql = self.sql();
        for step in [OLD_TABLE, TO_OLD, FORGET_NEW] {
            sql.execute_batch(step).unwrap();
        }
    }

    async fn upgrade(&self) -> (usize, usize) {
        let mut moved = 0;
        loop {
            match self.store.upgrade_next_attachment().await.unwrap() {
                AttachmentUpgrade::Moved { mislabeled } => {
                    assert_eq!(mislabeled, None);
                    moved += 1;
                }
                AttachmentUpgrade::Finished { unplaced } => return (moved, unplaced),
            }
        }
    }

    fn has_old_table(&self) -> bool {
        let query = "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='message_attachments')";
        self.sql().query_row(query, [], |row| row.get(0)).unwrap()
    }
}

async fn assert_reads(saved: &Saved, expected: &[(&MessageId, usize, &[u8])]) {
    for (message, index, bytes) in expected {
        let found = saved.read(message, *index).await;
        assert_eq!(found.as_deref(), Some(*bytes), "{message} {index}");
    }
}

#[tokio::test]
async fn an_older_database_keeps_every_file_and_loses_the_duplicates() {
    let saved = Saved::new().await;
    let (_, first) = saved.send(&[b"same", b"one"]).await;
    let (_, second) = saved.send(&[b"same", b""]).await;
    let expected: [(&MessageId, usize, &[u8]); 4] = [
        (&first, 0, b"same"),
        (&first, 1, b"one"),
        (&second, 0, b"same"),
        (&second, 1, b""),
    ];
    saved.as_an_older_build_left_it();
    let saved = saved.reopen().await;
    assert_eq!((saved.count("old"), saved.count("refs")), (4, 0));
    assert_reads(&saved, &expected).await;

    for left in [3, 2, 1, 0] {
        let step = saved.store.upgrade_next_attachment().await.unwrap();
        assert_eq!(step, AttachmentUpgrade::Moved { mislabeled: None });
        assert_eq!((saved.count("old"), saved.count("refs")), (left, 4 - left));
        assert_reads(&saved, &expected).await;
    }
    assert_eq!(saved.upgrade().await, (0, 0));
    assert!(!saved.has_old_table());
    assert_eq!((saved.count("blobs"), saved.count("refs")), (3, 4));
    assert_reads(&saved, &expected).await;
    assert_eq!(
        saved.upgrade().await,
        (0, 0),
        "a second run has nothing to do"
    );
    let saved = saved.reopen().await;
    assert!(!saved.has_old_table());
    assert_reads(&saved, &expected).await;
}

#[tokio::test]
async fn a_database_without_old_files_has_nothing_to_upgrade() {
    let saved = Saved::new().await;
    assert!(!saved.has_old_table());
    assert_eq!(saved.upgrade().await, (0, 0));
    saved.sql().execute_batch(OLD_TABLE).unwrap();
    assert_eq!(saved.upgrade().await, (0, 0));
    assert!(!saved.has_old_table());
}

#[tokio::test]
async fn an_upgrade_cut_short_goes_on_where_it_stopped() {
    let saved = Saved::new().await;
    let (_, first) = saved.send(&[b"one", b"two", b"three"]).await;
    let expected: [(&MessageId, usize, &[u8]); 3] = [
        (&first, 0, b"one"),
        (&first, 1, b"two"),
        (&first, 2, b"three"),
    ];
    saved.as_an_older_build_left_it();
    let saved = saved.reopen().await;
    let broken = "CREATE TRIGGER broken BEFORE DELETE ON message_attachments
        WHEN OLD.ordinal=1 BEGIN SELECT RAISE(ABORT,'pulled the plug'); END;";
    saved.sql().execute_batch(broken).unwrap();
    saved.store.upgrade_next_attachment().await.unwrap();
    for _ in 0..2 {
        let error = saved.store.upgrade_next_attachment().await.unwrap_err();
        assert!(error.to_string().contains("pulled the plug"), "{error}");
        let counts = (
            saved.count("old"),
            saved.count("refs"),
            saved.count("blobs"),
        );
        assert_eq!(counts, (2, 1, 1), "the row it failed on is untouched");
        assert_reads(&saved, &expected).await;
    }
    let saved = saved.reopen().await;
    saved.sql().execute_batch("DROP TRIGGER broken").unwrap();
    assert_eq!(saved.upgrade().await, (2, 0));
    assert_reads(&saved, &expected).await;
}

#[tokio::test]
async fn a_copy_that_does_not_match_never_replaces_the_original() {
    let saved = Saved::new().await;
    let (_, message) = saved.send(&[b"precious"]).await;
    saved.as_an_older_build_left_it();
    let saved = saved.reopen().await;
    let corrupting = "CREATE TRIGGER corrupting AFTER INSERT ON attachment_blobs
        BEGIN UPDATE attachment_blobs SET content=zeroblob(size); END;";
    saved.sql().execute_batch(corrupting).unwrap();
    let error = saved.store.upgrade_next_attachment().await.unwrap_err();
    assert!(matches!(error, StoreError::AttachmentNotMoved));
    assert_eq!((saved.count("old"), saved.count("blobs")), (1, 0));
    assert_reads(&saved, &[(&message, 0, b"precious")]).await;
}

#[tokio::test]
async fn files_of_unknown_messages_are_left_alone_and_old_labels_do_not_block() {
    let saved = Saved::new().await;
    let (_, message) = saved.send(&[b"labelled", b"wrongly"]).await;
    saved.as_an_older_build_left_it();
    let saved = saved.reopen().await;
    let sql = saved.sql();
    sql.execute_batch(
        "PRAGMA foreign_keys=OFF;
         INSERT INTO message_attachments VALUES ('msg_gone',0,4,CAST('lost' AS BLOB));
         UPDATE message_attachments SET size=6,content=CAST('edited' AS BLOB) WHERE ordinal=1;",
    )
    .unwrap();
    let step = async || saved.store.upgrade_next_attachment().await.unwrap();
    assert_eq!(step().await, AttachmentUpgrade::Moved { mislabeled: None });
    let mislabeled = Some(message.clone());
    assert_eq!(step().await, AttachmentUpgrade::Moved { mislabeled });
    for _ in 0..2 {
        assert_eq!(step().await, AttachmentUpgrade::Finished { unplaced: 1 });
    }
    assert_eq!((saved.count("old"), saved.count("refs")), (1, 2));
    assert_reads(
        &saved,
        &[(&message, 0, b"labelled"), (&message, 1, b"edited")],
    )
    .await;
}

#[tokio::test]
async fn files_added_by_an_older_build_after_an_upgrade_are_moved_next_time() {
    let saved = Saved::new().await;
    let (thread, before) = saved.send(&[b"before"]).await;
    saved.as_an_older_build_left_it();
    let saved = saved.reopen().await;
    assert_eq!(saved.upgrade().await, (1, 0));

    let (_, during) = saved.send(&[b"during"]).await;
    let sql = saved.sql();
    sql.execute_batch(OLD_TABLE).unwrap();
    let as_old = "INSERT INTO message_attachments
        SELECT message_id,ordinal,size,content FROM attachment_refs JOIN attachment_blobs USING(sha256)
         WHERE message_id=?1";
    sql.execute(as_old, [during.as_str()]).unwrap();
    sql.execute(
        "DELETE FROM attachment_refs WHERE message_id=?1",
        [during.as_str()],
    )
    .unwrap();
    let expected: [(&MessageId, usize, &[u8]); 2] =
        [(&before, 0, b"before"), (&during, 0, b"during")];
    let saved = saved.reopen().await;
    assert_reads(&saved, &expected).await;
    assert_eq!(saved.upgrade().await, (1, 0));
    assert_reads(&saved, &expected).await;
    saved.delete(&thread).await;
    assert_eq!((saved.count("blobs"), saved.count("refs")), (1, 1));
}

#[tokio::test]
async fn the_app_works_as_usual_while_files_wait_to_be_moved() {
    let saved = Saved::new().await;
    let (thread, _) = saved.send(&[b"old"]).await;
    let (_, kept) = saved.send(&[b"kept"]).await;
    saved.as_an_older_build_left_it();
    let saved = saved.reopen().await;
    let (_, new) = saved.send(&[b"new", b"kept"]).await;
    saved.delete(&thread).await;
    assert_eq!(
        saved.count("old"),
        1,
        "an old file still goes with its message"
    );

    pretend_size(&saved, b"new", LIMIT - 8);
    saved.send(&[b""]).await;
    let refused = saved.try_send(&[b"x"]).await.unwrap_err();
    assert!(
        matches!(refused, StoreError::AttachmentQuota),
        "files that wait count too"
    );
    assert_eq!(saved.upgrade().await, (1, 0));
    saved.send(&[b"x"]).await;
    assert_reads(&saved, &[(&kept, 0, b"kept"), (&new, 1, b"kept")]).await;
}

#[tokio::test]
async fn nothing_counts_as_unused_until_every_file_is_moved() {
    let saved = Saved::new().await;
    let (_, unreadable) = saved.send(&[b"unreadable", b"mislabelled"]).await;
    saved.as_an_older_build_left_it();
    let saved = saved.reopen().await;
    let sql = saved.sql();
    let damage = "UPDATE projection_messages SET payload_json='{broken'";
    sql.execute(damage, []).unwrap();
    sql.execute_batch(
        "PRAGMA foreign_keys=OFF;
         INSERT INTO message_attachments VALUES ('msg_gone',0,4,CAST('lost' AS BLOB));",
    )
    .unwrap();
    let hash = |bytes: &[u8]| described("", bytes).sha256;
    let asked = || [b"unreadable".as_slice(), b"mislabelled", b"gone"].map(hash);
    let mislabeled = Some(unreadable);
    for _ in 0..2 {
        let unused = saved.store.unused_attachments(asked().into()).await;
        assert_eq!(unused.unwrap(), [].into());
        let step = saved.store.upgrade_next_attachment().await.unwrap();
        let mislabeled = mislabeled.clone();
        assert_eq!(step, AttachmentUpgrade::Moved { mislabeled });
    }
    let unused = saved.store.unused_attachments(asked().into()).await;
    assert_eq!(unused.unwrap(), [hash(b"gone")].into());
}
