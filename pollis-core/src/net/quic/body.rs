//! An HTTP/3 response body as a `reqwest::Body`, so callers read an h3 response exactly as they
//! read a TCP one (`chunk`, `bytes`, `json`, `content_length`).

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{Buf as _, Bytes};
use http_body::{Frame, SizeHint};
use tokio::sync::mpsc;

/// Chunks in flight between the stream and the reader; QUIC flow control holds the rest.
const CHANNEL_DEPTH: usize = 8;

/// The receiving half: what `reqwest::Body::wrap` reads.
pub(super) struct ChannelBody {
    rx: mpsc::Receiver<Result<Bytes, std::io::Error>>,
    /// From `content-length`, so `Response::content_length` answers as it does over TCP.
    remaining: Option<u64>,
}

impl http_body::Body for ChannelBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                if let Some(n) = self.remaining.as_mut() {
                    *n = n.saturating_sub(chunk.len() as u64);
                }
                Poll::Ready(Some(Ok(Frame::data(chunk))))
            }
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self.remaining {
            Some(n) => SizeHint::with_exact(n),
            None => SizeHint::default(),
        }
    }
}

/// Panics in a pump task (tests assert there are none: shipped builds abort on panic).
#[cfg(test)]
pub(super) static PUMP_PANICS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Pump `stream`'s body into a [`ChannelBody`]. A reader that drops the body drops the stream,
/// and quinn tells the server to stop sending, so an over-cap download is aborted, not drained;
/// a chunk that takes longer than `read_timeout` ends the body with an error, as reqwest's read
/// timeout does.
///
/// No `stop_sending` here either: upstream h3-quinn 0.0.10 unwraps a stream an in-flight read has
/// taken (h3 reads ahead), and a panic aborts a release build. `patches/h3-quinn` removes that
/// unwrap for h3's own calls; this path does not depend on it.
pub(super) fn pump(
    mut stream: h3::client::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>,
    content_length: Option<u64>,
    read_timeout: Duration,
) -> ChannelBody {
    let (tx, rx) = mpsc::channel(CHANNEL_DEPTH);
    let task = async move {
        loop {
            let next = tokio::time::timeout(read_timeout, stream.recv_data()).await;
            let item = match next {
                Ok(Ok(Some(mut buf))) => Ok(buf.copy_to_bytes(buf.remaining())),
                Ok(Ok(None)) => return,
                Ok(Err(e)) => Err(std::io::Error::other(format!("HTTP/3 body: {e}"))),
                Err(_) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "HTTP/3 body read timed out")),
            };
            let failed = item.is_err();
            if tx.send(item).await.is_err() || failed {
                return;
            }
        }
    };
    #[cfg(test)]
    let task = async move {
        use futures_util::FutureExt as _;
        if std::panic::AssertUnwindSafe(task).catch_unwind().await.is_err() {
            PUMP_PANICS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    };
    tokio::spawn(task);
    ChannelBody { rx, remaining: content_length }
}
