//! A stand-in for a WebSocket, and a peer that writes yamux frames by hand.

// Each test binary compiles its own copy and uses only some of it.
#![allow(dead_code)]

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{ready, Context, Poll};

use bytes::Bytes;
use futures_channel::mpsc::{channel, Receiver, Sender};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{Sink, SinkExt, Stream, StreamExt};

pub const DATA: u8 = 0;
pub const WINDOW_UPDATE: u8 = 1;
pub const PING: u8 = 2;
pub const GO_AWAY: u8 = 3;
pub const SYN: u16 = 1;
pub const ACK: u16 = 2;
pub const FIN: u16 = 4;
pub const RST: u16 = 8;

/// One end of a connection that carries messages.
pub struct Pipe {
    sender: Sender<Bytes>,
    receiver: Receiver<Bytes>,
    /// Shared by both ends. Once set, what is sent is lost without an error.
    pub silent: Arc<AtomicBool>,
}

/// Both ends of a connection. It holds a few messages; then a sender waits.
pub fn pipe() -> (Pipe, Pipe) {
    let (a, b) = (channel(4), channel(4));
    let silent = Arc::<AtomicBool>::default();
    let end = |sender, receiver| Pipe {
        sender,
        receiver,
        silent: silent.clone(),
    };
    (end(a.0, b.1), end(b.0, a.1))
}

impl Stream for Pipe {
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // As a socket does, let others run once in a while.
        let budget = ready!(tokio::task::coop::poll_proceed(cx));
        let next = ready!(self.receiver.poll_next_unpin(cx));
        budget.made_progress();
        Poll::Ready(next.map(Ok))
    }
}

impl Sink<Bytes> for Pipe {
    type Error = io::Error;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.sender.poll_ready(cx).map_err(io::Error::other)
    }

    fn start_send(mut self: Pin<&mut Self>, message: Bytes) -> io::Result<()> {
        if self.silent.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.sender.start_send(message).map_err(io::Error::other)
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.sender.disconnect();
        Poll::Ready(Ok(()))
    }
}

pub struct Frame {
    pub tag: u8,
    pub flags: u16,
    pub id: u32,
    pub body: Vec<u8>,
}

/// A peer that follows no rules. `T` is a [`Pipe`] or its sending half.
pub struct Raw<T = Pipe>(pub T);

impl Raw {
    pub fn split(self) -> (Raw<SplitSink<Pipe, Bytes>>, SplitStream<Pipe>) {
        let (sender, receiver) = self.0.split();
        (Raw(sender), receiver)
    }

    pub async fn read(&mut self) -> Option<Frame> {
        read_frame(&mut self.0).await
    }
}

impl<T: Sink<Bytes, Error = io::Error> + Unpin> Raw<T> {
    /// A frame's header. It is lost if the connection has ended.
    pub async fn header(&mut self, tag: u8, flags: u16, id: u32, length: u32) {
        let mut header = vec![0, tag];
        header.extend_from_slice(&flags.to_be_bytes());
        header.extend_from_slice(&id.to_be_bytes());
        header.extend_from_slice(&length.to_be_bytes());
        let _ = self.0.send(header.into()).await;
    }

    pub async fn frame(&mut self, tag: u8, flags: u16, id: u32, body: &[u8]) {
        self.header(tag, flags, id, body.len() as u32).await;
        if !body.is_empty() {
            let _ = self.0.send(Bytes::copy_from_slice(body)).await;
        }
    }
}

/// The next frame. Each header and each body is a message of its own.
pub async fn read_frame(
    messages: &mut (impl Stream<Item = io::Result<Bytes>> + Unpin),
) -> Option<Frame> {
    let header = messages.next().await?.unwrap();
    assert_eq!(header.len(), 12);
    let number = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap());
    let (tag, flags) = (header[1], u16::from_be_bytes([header[2], header[3]]));
    let body = match (tag, number(8)) {
        (DATA, 1..) => messages.next().await?.unwrap().to_vec(),
        _ => Vec::new(),
    };
    Some(Frame {
        tag,
        flags,
        id: number(4),
        body,
    })
}
