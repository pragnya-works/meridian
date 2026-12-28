use super::files::{byte_size, tile_detail};
use meridian_server::attachments::MAX_FILE_BYTES;
#[test]
fn tile_details_name_the_kind_and_a_readable_size() {
    assert_eq!(tile_detail("Spec – résumé.pdf", Some(39)), "PDF · 39 bytes");
    assert_eq!(tile_detail("notes.txt", Some(1)), "TXT · 1 byte");
    assert_eq!(tile_detail("archive.tar.gz", None), "GZ");
    assert_eq!(tile_detail("Makefile", Some(2)), "File · 2 bytes");
    assert_eq!(tile_detail("odd.ext with space", None), "File");
    assert_eq!(tile_detail("trailing.", None), "File");
}

#[test]
fn byte_sizes_use_binary_units_without_rounding_up_to_the_next_unit() {
    let cases = [
        (0, "0 bytes"),
        (1023, "1023 bytes"),
        (1024, "1.0 KiB"),
        (1536, "1.5 KiB"),
        (10_188, "9.9 KiB"),
        (10_189, "10 KiB"),
        (48 * 1024, "48 KiB"),
        (1023 * 1024, "1023 KiB"),
        (1023 * 1024 + 600, "1.0 MiB"),
        (1024 * 1024 - 1, "1.0 MiB"),
        (MAX_FILE_BYTES, "16 MiB"),
        (20 * 1024 * 1024 * 1024, "20 GiB"),
    ];
    for (bytes, label) in cases {
        assert_eq!(byte_size(bytes), label, "{bytes} bytes");
    }
}

#[test]
fn reopening_a_file_waits_out_a_busy_host_and_gives_up_on_a_broken_one() {
    use super::PreviewJobs;
    use crate::attachments::ImageJobs;
    use chrono::Utc;
    use meridian_core::domain::{Attachment, Message, MessageRole, MessageStatus};
    use meridian_core::ids::{MessageId, ThreadId};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    for (busy, served) in [(2, true), (4, false)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut answers = vec![("503 Service Unavailable", ""); busy];
            if served {
                answers.push(("200 OK", "abc"));
            }
            for (status, body) in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                let length = body.len();
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
                );
                reader.get_mut().write_all(response.as_bytes()).unwrap();
            }
        });
        let message = Message {
            id: MessageId::new(),
            thread_id: ThreadId::new(),
            run_id: None,
            role: MessageRole::User,
            text: String::new(),
            attachments: vec![Attachment {
                name: "a.txt".into(),
                media_type: "text/plain".into(),
                size: 3,
                sha256: String::new(),
            }],
            status: MessageStatus::Completed,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let jobs = PreviewJobs::with_host(&url, "token".into());
        let context = egui::Context::default();
        let reopening = jobs.reopen(&context, &message, &ImageJobs::default());
        let files = reopening
            .files
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        server.join().unwrap();
        assert_eq!(files.is_ok(), served, "{files:?}");
        if let Ok(files) = files {
            assert_eq!(files[0].name(), "a.txt");
            assert_eq!(files[0].known_size(), Some(3));
        }
    }
}
