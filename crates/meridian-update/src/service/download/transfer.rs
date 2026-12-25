use super::{Notifier, PROGRESS_STEP};
use crate::manifest::Release;
use crate::state::{Stage, UpdateState};
use futures_util::FutureExt;
use futures_util::stream::{self, BoxStream, StreamExt};
use reqwest::{Client, Response, StatusCode, header};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) const PART_BYTES: u64 = 2 * 1024 * 1024;
pub(super) const CONNECTIONS: usize = 8;

type Failure = (Stage, String);

pub(super) struct Progress<'a> {
    release: &'a Release,
    notifier: &'a Notifier,
    received: AtomicU64,
}

impl<'a> Progress<'a> {
    pub(super) fn new(release: &'a Release, notifier: &'a Notifier) -> Self {
        Self {
            release,
            notifier,
            received: AtomicU64::new(0),
        }
    }

    pub(super) fn report(&self, received: u64) {
        self.notifier.send(UpdateState::Downloading {
            release: self.release.clone(),
            received,
        });
    }

    fn add(&self, bytes: usize) {
        let before = self.received.fetch_add(bytes as u64, Ordering::Relaxed);
        let after = before + bytes as u64;
        if before / PROGRESS_STEP != after / PROGRESS_STEP && after <= self.release.bytes {
            self.report(after);
        }
    }
}

#[derive(Clone, Copy)]
struct Part {
    start: u64,
    end: u64,
    total: u64,
}

impl Part {
    fn at(index: u64, total: u64) -> Self {
        let start = index * PART_BYTES;
        Self {
            start,
            end: start.saturating_add(PART_BYTES).min(total) - 1,
            total,
        }
    }

    async fn request(self, client: &Client, url: &str) -> Result<Response, Failure> {
        client
            .get(url)
            .header(header::RANGE, format!("bytes={}-{}", self.start, self.end))
            .send()
            .await
            .map_err(|error| failed(format!("the download could not start: {error}")))
    }

    async fn receive(
        self,
        response: Response,
        progress: &Progress<'_>,
    ) -> Result<Vec<u8>, Failure> {
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(refused(response.status()));
        }
        let expected = format!("bytes {}-{}/{}", self.start, self.end, self.total);
        let served = response.headers().get(header::CONTENT_RANGE);
        if served.and_then(|value| value.to_str().ok()) != Some(expected.as_str()) {
            return Err(failed(
                "the download server sent a different part than the one asked for",
            ));
        }
        let length = (self.end - self.start + 1) as usize;
        let mut bytes = Vec::with_capacity(length);
        let mut chunks = response.bytes_stream();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(broken)?;
            if chunk.len() > length - bytes.len() {
                return Err(failed("the download is larger than the manifest allows"));
            }
            bytes.extend_from_slice(&chunk);
            progress.add(chunk.len());
        }
        if bytes.len() != length {
            return Err(failed(format!(
                "a part of the download ended at {} of {length} bytes",
                bytes.len()
            )));
        }
        Ok(bytes)
    }
}

pub(super) async fn pieces<'a>(
    client: &'a Client,
    url: String,
    progress: &'a Progress<'a>,
) -> Result<BoxStream<'a, Result<Vec<u8>, Failure>>, Failure> {
    let total = progress.release.bytes;
    let first = Part::at(0, total);
    let response = first.request(client, &url).await?;
    match response.status() {
        StatusCode::OK => Ok(response
            .bytes_stream()
            .map(move |chunk| {
                let chunk = chunk.map_err(broken)?;
                progress.add(chunk.len());
                Ok(chunk.to_vec())
            })
            .boxed()),
        StatusCode::PARTIAL_CONTENT => {
            let head = first.receive(response, progress).boxed();
            let rest = (1..total.div_ceil(PART_BYTES)).map(move |index| {
                let part = Part::at(index, total);
                let url = url.clone();
                async move {
                    let response = part.request(client, &url).await?;
                    part.receive(response, progress).await
                }
                .boxed()
            });
            Ok(stream::iter(std::iter::once(head).chain(rest))
                .buffered(CONNECTIONS)
                .boxed())
        }
        status => Err(refused(status)),
    }
}

fn failed(message: impl Into<String>) -> Failure {
    (Stage::Download, message.into())
}

fn refused(status: StatusCode) -> Failure {
    failed(format!("the download server answered {status}"))
}

fn broken(error: reqwest::Error) -> Failure {
    failed(format!("the download broke midway: {error}"))
}
