use super::transfer::{CONNECTIONS, PART_BYTES};
use super::{DMG_NAME, download};
use crate::manifest::Release;
use crate::service::{Notifier, UpdateConfig, http_client};
use crate::sign;
use crate::state::{Stage, UpdateState};
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use sha2::Digest;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use tokio::sync::Barrier;
use tokio::time::timeout;

const LIMIT: Duration = Duration::from_secs(30);
const MIB: u64 = 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    IgnoresRanges,
    Refuses(StatusCode),
    WrongRange,
    Short,
    Long,
    Flipped,
}

struct Server {
    body: Vec<u8>,
    fault: Fault,
    faulty_part: u64,
    together: Option<Barrier>,
    asked: Mutex<Vec<Option<(u64, u64)>>>,
}

fn range(headers: &HeaderMap) -> Option<(u64, u64)> {
    let value = headers.get(header::RANGE)?.to_str().ok()?;
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?))
}

async fn artifact(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    let asked = range(&headers);
    server.asked.lock().unwrap().push(asked);
    let whole = || Response::new(Body::from(server.body.clone()));
    let Some((start, end)) = asked else {
        return whole();
    };
    if server.fault == Fault::IgnoresRanges {
        return whole();
    }
    if start > 0
        && let Some(together) = &server.together
    {
        together.wait().await;
    }
    let total = server.body.len() as u64;
    let end = end.min(total - 1);
    let mut part = server.body[start as usize..=end as usize].to_vec();
    let mut served = format!("bytes {start}-{end}/{total}");
    if start / PART_BYTES == server.faulty_part {
        match server.fault {
            Fault::Refuses(status) => {
                return Response::builder()
                    .status(status)
                    .body(Body::empty())
                    .unwrap();
            }
            Fault::WrongRange => served = format!("bytes {}-{}/{total}", start + 1, end + 1),
            Fault::Short => {
                part.pop();
            }
            Fault::Long => part.push(0),
            Fault::Flipped => part[0] ^= 0xff,
            Fault::None | Fault::IgnoresRanges => {}
        }
    }
    Response::builder()
        .status(StatusCode::PARTIAL_CONTENT)
        .header(header::CONTENT_RANGE, served)
        .body(Body::from(part))
        .unwrap()
}

fn content(length: u64) -> Vec<u8> {
    (0..length).map(|index| (index % 251) as u8).collect()
}

struct Run {
    outcome: Result<PathBuf, (Stage, String)>,
    asked: Vec<Option<(u64, u64)>>,
    progress: Vec<u64>,
    scratch: tempfile::TempDir,
}

impl Run {
    fn saved(&self) -> Vec<u8> {
        let path = self.outcome.as_ref().unwrap();
        assert_eq!(path, &self.scratch.path().join(DMG_NAME));
        std::fs::read(path).unwrap()
    }

    fn failure(&self) -> (Stage, &str) {
        let (stage, message) = self.outcome.as_ref().unwrap_err();
        let left = std::fs::read_dir(self.scratch.path()).unwrap().count();
        assert_eq!(left, 0, "{message} left a file behind");
        (*stage, message)
    }
}

async fn run(server: Server, published: &[u8]) -> Run {
    let server = Arc::new(server);
    let app = Router::new().fallback(artifact).with_state(server.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let serving = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let release = Release {
        tag: "v0.1.0-preview.2".to_owned(),
        build: 2,
        version: "0.1.0".to_owned(),
        sha256: sha2::Sha256::digest(published).into(),
        bytes: published.len() as u64,
        signature: [0; 64],
    };
    let config = UpdateConfig {
        download_base: base,
        public_key: sign::generate_keypair().1,
        check_interval: LIMIT,
        initial_delay: LIMIT,
        cache_root: PathBuf::new(),
    };
    let (states, seen) = mpsc::channel();
    let notifier = Notifier {
        states,
        waker: Arc::new(|| {}),
    };
    let scratch = tempfile::tempdir().unwrap();
    let client = http_client().unwrap();
    let fetch = download(&config, &client, &release, scratch.path(), &notifier);
    let outcome = timeout(LIMIT, fetch).await.expect("the download hung");
    serving.abort();
    let progress = seen
        .try_iter()
        .map(|state| match state {
            UpdateState::Downloading { received, .. } => received,
            state => panic!("unexpected {state:?}"),
        })
        .collect();
    let asked = server.asked.lock().unwrap().clone();
    Run {
        outcome,
        asked,
        progress,
        scratch,
    }
}

fn serving(body: &[u8]) -> Server {
    Server {
        body: body.to_vec(),
        fault: Fault::None,
        faulty_part: 0,
        together: None,
        asked: Mutex::default(),
    }
}

fn faulty(body: &[u8], fault: Fault, faulty_part: u64) -> Server {
    Server {
        fault,
        faulty_part,
        ..serving(body)
    }
}

#[tokio::test]
async fn a_release_is_fetched_over_several_connections_at_once() {
    let body = content(PART_BYTES * CONNECTIONS as u64);
    let server = Server {
        together: Some(Barrier::new(CONNECTIONS - 1)),
        ..serving(&body)
    };
    let run = run(server, &body).await;
    assert_eq!(run.saved(), body);
    let mut asked: Vec<_> = run.asked.iter().map(|range| range.unwrap()).collect();
    asked.sort();
    let parts: Vec<_> = (0..8)
        .map(|part| (part * 2 * MIB, (part + 1) * 2 * MIB - 1))
        .collect();
    assert_eq!(asked, parts);
}

#[tokio::test]
async fn parts_are_put_together_in_order_and_progress_only_rises() {
    let body = content(PART_BYTES * 11 + 12345);
    let run = run(serving(&body), &body).await;
    assert_eq!(run.saved(), body);
    assert_eq!(run.asked.len(), 12);
    let steps: Vec<_> = run.progress.iter().map(|received| received / MIB).collect();
    assert_eq!(steps, (0..=body.len() as u64 / MIB).collect::<Vec<_>>());
    assert_eq!(run.progress[0], 0);
}

#[tokio::test]
async fn sizes_around_one_part_arrive_whole() {
    for (length, requests) in [
        (1, 1),
        (PART_BYTES - 1, 1),
        (PART_BYTES, 1),
        (PART_BYTES + 1, 2),
    ] {
        let body = content(length);
        let run = run(serving(&body), &body).await;
        assert_eq!(run.saved(), body, "{length}");
        assert_eq!(run.asked.len(), requests, "{length}");
    }
}

#[tokio::test]
async fn a_server_that_ignores_ranges_is_read_in_one_go() {
    let body = content(PART_BYTES * 3);
    let run = run(faulty(&body, Fault::IgnoresRanges, 0), &body).await;
    assert_eq!(run.saved(), body);
    assert_eq!(run.asked.len(), 1);
    assert!(run.progress.windows(2).all(|pair| pair[0] < pair[1]));
}

#[tokio::test]
async fn a_bad_part_fails_the_download_and_leaves_nothing() {
    let body = content(PART_BYTES * 3);
    let gone = StatusCode::SERVICE_UNAVAILABLE;
    for (fault, message) in [
        (Fault::Refuses(gone), "answered 503"),
        (Fault::Refuses(StatusCode::OK), "answered 200"),
        (Fault::WrongRange, "different part"),
        (Fault::Short, "a part of the download ended"),
        (Fault::Long, "larger than the manifest allows"),
    ] {
        for part in [0, 2] {
            if part == 0 && fault == Fault::Refuses(StatusCode::OK) {
                continue;
            }
            let run = run(faulty(&body, fault, part), &body).await;
            let (stage, said) = run.failure();
            assert_eq!(stage, Stage::Download, "{said}");
            assert!(said.contains(message), "{said}");
        }
    }
}

#[tokio::test]
async fn a_changed_byte_in_a_later_part_fails_the_checksum() {
    let body = content(PART_BYTES * 3);
    let run = run(faulty(&body, Fault::Flipped, 2), &body).await;
    assert_eq!(run.failure().0, Stage::Verify);
}

#[tokio::test]
async fn a_file_of_another_size_than_published_is_refused() {
    let body = content(PART_BYTES * 3);
    for served in [&body[..body.len() - 1], &content(PART_BYTES * 3 + 1)] {
        let run = run(serving(served), &body).await;
        let (stage, said) = run.failure();
        assert_eq!(stage, Stage::Download);
        assert!(said.contains("different part"), "{said}");
    }
}
