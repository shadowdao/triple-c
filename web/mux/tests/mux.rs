//! Both ends of a connection, over an in-memory stand-in for a WebSocket; and
//! one end against a peer that breaks the rules.

use std::future::Future;
use std::io;
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::{mpsc, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, Instant};
use triple_c_mux::{
    drive_connector, drive_service, Hello, Kind, MessageIo, MuxStream, Opener, Timing, Welcome,
    MAX_HELLO, MAX_MESSAGE, MAX_STREAMS, VERSION,
};

mod common;

use common::{pipe, read_frame, Pipe, Raw, ACK, DATA, FIN, GO_AWAY, PING, RST, SYN, WINDOW_UPDATE};

const TOKEN: &str = "s3cret-agent-token";

/// Longer than anything here takes, unless it hangs.
async fn soon<T>(what: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(20), what)
        .await
        .expect("it hangs")
}

struct Pair {
    opener: Opener,
    /// The agent streams the connector was given.
    arrived: mpsc::UnboundedReceiver<MuxStream>,
    service: JoinHandle<io::Error>,
    connector: JoinHandle<io::Error>,
}

/// A service and a connector, joined by `ends`.
fn connect((service, connector): (Pipe, Pipe)) -> Pair {
    let (opener, service) = drive_service(MessageIo::new(service), Timing::default());
    let (sender, arrived) = mpsc::unbounded_channel();
    let connector = drive_connector(
        MessageIo::new(connector),
        Timing::default(),
        move |stream| {
            let _ = sender.send(stream);
        },
    );
    Pair {
        opener,
        arrived,
        service: tokio::spawn(service),
        connector: tokio::spawn(connector),
    }
}

impl Pair {
    /// Both ends of a new stream.
    async fn stream(&mut self) -> (MuxStream, MuxStream) {
        let here = soon(self.opener.open(Kind::Agent)).await.unwrap();
        (here, soon(self.arrived.recv()).await.unwrap())
    }
}

/// Bytes that show it if any are lost, repeated or swapped.
fn pattern(length: usize, seed: usize) -> Vec<u8> {
    (0..length)
        .map(|i| ((i + seed) * 31 + (i >> 8) * 7) as u8)
        .collect()
}

/// Writes `data` and ends that direction; returns all that came the other way.
async fn exchange(stream: MuxStream, data: Vec<u8>) -> Vec<u8> {
    let (mut read, mut write) = tokio::io::split(stream);
    let mut received = Vec::new();
    let (sent, got) = tokio::join!(
        async {
            write.write_all(&data).await?;
            write.shutdown().await
        },
        read.read_to_end(&mut received),
    );
    sent.unwrap();
    got.unwrap();
    received
}

async fn echoes(near: &mut MuxStream, far: &mut MuxStream) {
    for (from, to) in [(0, 1), (1, 0)] {
        let ends = [&mut *near, &mut *far];
        soon(ends[from].write_all(b"hello")).await.unwrap();
        let mut heard = [0; 5];
        soon(ends[to].read_exact(&mut heard)).await.unwrap();
        assert_eq!(&heard, b"hello");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn bytes_arrive_in_order_across_message_sizes() {
    let mut pair = connect(pipe());
    for size in [1, 2, 4095, 16_384, 65_535, 65_536, 65_537, 1 << 20] {
        let (near, far) = pair.stream().await;
        let (down, up) = (pattern(size, 1), pattern(size, 2));
        let far = tokio::spawn(exchange(far, up.clone()));
        let received = soon(exchange(near, down.clone())).await;
        assert!(received == up, "{size} bytes up");
        assert!(soon(far).await.unwrap() == down, "{size} bytes down");
    }
}

#[tokio::test]
async fn messages_are_at_most_64_kib_and_may_arrive_in_any_size() {
    let (near, mut far) = pipe();
    let mut near = MessageIo::new(near);
    let data = pattern(200_000, 3);
    let sending = data.clone();
    let writer = tokio::spawn(async move {
        near.write_all(&sending).await.unwrap();
        near.shutdown().await.unwrap();
    });
    let mut received = Vec::new();
    while let Some(message) = soon(far.next()).await {
        let message = message.unwrap();
        assert!(message.len() <= MAX_MESSAGE);
        received.extend_from_slice(&message);
    }
    assert!(received == data);
    writer.await.unwrap();

    let (near, mut far) = pipe();
    let mut near = MessageIo::new(near);
    let sending = data.clone();
    tokio::spawn(async move {
        let mut rest = Bytes::from(sending);
        for size in [0, 1, 0, 0, 5, 60_000, 65_536].into_iter().cycle() {
            let message = rest.split_to(size.min(rest.len()));
            far.send(message).await.unwrap();
            if rest.is_empty() {
                break;
            }
        }
    });
    let mut received = Vec::new();
    soon(near.read_to_end(&mut received)).await.unwrap();
    assert!(received == data);

    // More than either end sends.
    let (near, mut far) = pipe();
    far.send(vec![0; MAX_MESSAGE + 1].into()).await.unwrap();
    let error = MessageIo::new(near).read_u8().await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_nobody_reads_does_not_block_the_others() {
    let mut pair = connect(pipe());
    let (mut unread, far) = pair.stream().await;
    let data = pattern(1 << 20, 4);
    let mut writer = tokio::spawn(exchange(far, data.clone()));
    // It is stuck, and stays so.
    assert!(timeout(Duration::from_millis(200), &mut writer)
        .await
        .is_err());

    let (near, far) = pair.stream().await;
    let far = tokio::spawn(exchange(far, data.clone()));
    assert!(soon(exchange(near, data.clone())).await == data);
    assert!(soon(far).await.unwrap() == data);

    // Nothing was lost meanwhile.
    unread.shutdown().await.unwrap();
    let mut received = Vec::new();
    soon(unread.read_to_end(&mut received)).await.unwrap();
    assert!(received == data);
    soon(writer).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn silence_ends_the_connection_on_both_sides() {
    let ends = pipe();
    let silent = ends.0.silent.clone();
    let mut pair = connect(ends);
    let (mut near, mut far) = pair.stream().await;

    // Pings alone keep it alive.
    sleep(Duration::from_secs(600)).await;
    echoes(&mut near, &mut far).await;

    silent.store(true, Relaxed);
    let start = Instant::now();
    let service = pair.service.await.unwrap();
    let service_took = start.elapsed();
    let connector = pair.connector.await.unwrap();
    assert_eq!(service.kind(), io::ErrorKind::TimedOut, "{service}");
    assert_eq!(connector.kind(), io::ErrorKind::TimedOut, "{connector}");
    // From the last ping, which was up to 10 seconds before.
    for took in [service_took, start.elapsed()] {
        assert!((20..=31).contains(&took.as_secs()), "{took:?}");
    }

    // Everything that was using it hears of it.
    let error = near.read_u8().await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
    assert!(near.write_all(b"x").await.is_err());
    let error = pair.opener.open(Kind::Agent).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotConnected);
}

/// Bytes are not enough: a connector whose own loop is stuck may still have a
/// stream that sends.
#[tokio::test(start_paused = true)]
async fn data_without_pings_is_silence_too() {
    let timing = Timing {
        ping_every: Duration::from_secs(1),
        dead_after: Duration::from_secs(3),
    };
    let (near, far) = pipe();
    let (_opener, driver) = drive_service(MessageIo::new(near), timing);
    let driver = tokio::spawn(driver);
    let start = Instant::now();
    let (mut to_service, mut from_service) = Raw(far).split();
    tokio::spawn(async move { while read_frame(&mut from_service).await.is_some() {} });
    while !driver.is_finished() {
        to_service.frame(DATA, 0, 1, b"busy").await;
        sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(driver.await.unwrap().kind(), io::ErrorKind::TimedOut);
    assert!(start.elapsed() < Duration::from_secs(4));

    // A service that opens streams and never pings.
    let (near, far) = pipe();
    let driver = tokio::spawn(drive_connector(MessageIo::new(near), timing, |_| {}));
    let start = Instant::now();
    let (mut to_connector, _keep) = Raw(far).split();
    let mut id = 1;
    while !driver.is_finished() {
        to_connector.frame(DATA, SYN, id, b"a").await;
        id += 2;
        sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(driver.await.unwrap().kind(), io::ErrorKind::TimedOut);
    assert!(start.elapsed() < Duration::from_secs(4));
}

#[tokio::test]
async fn streams_from_the_connector_are_reset() {
    let (near, far) = pipe();
    let (opener, driver) = drive_service(MessageIo::new(near), Timing::default());
    let driver = tokio::spawn(driver);
    let mut connector = Raw(far);

    // More than there may be streams, so they do not stay.
    for id in (2..2000).step_by(2) {
        connector.frame(DATA, SYN, id, &[b'a'; 1000]).await;
        loop {
            let frame = soon(connector.read()).await.unwrap();
            if frame.id == id {
                assert_eq!((frame.tag, frame.flags), (DATA, RST));
                break;
            }
        }
    }

    // The connection lives on, and is of use.
    assert!(!driver.is_finished());
    let mut stream = soon(opener.open(Kind::Agent)).await.unwrap();
    let id = loop {
        let frame = soon(connector.read()).await.unwrap();
        if frame.body == b"a" {
            break frame.id;
        }
    };
    connector.frame(DATA, ACK, id, b"yes").await;
    let mut answer = [0; 3];
    soon(stream.read_exact(&mut answer)).await.unwrap();
    assert_eq!(&answer, b"yes");
}

#[tokio::test(start_paused = true)]
async fn sixty_fifth_stream_is_an_error_not_a_hang() {
    let mut pair = connect(pipe());
    let mut open = Vec::new();
    for _ in 0..MAX_STREAMS {
        open.push(pair.stream().await);
    }
    assert_eq!(open.len(), 64);
    let error = soon(pair.opener.clone().open(Kind::Agent))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::QuotaExceeded);

    // There is still room for the pings.
    sleep(Duration::from_secs(300)).await;
    let (near, far) = open.last_mut().unwrap();
    echoes(near, far).await;

    // One that ends makes room for another, however often.
    for _ in 0..1000 {
        open.pop();
        open.push(pair.stream().await);
    }
    let (near, far) = open.last_mut().unwrap();
    echoes(near, far).await;
}

#[tokio::test]
async fn an_oversized_hello_is_refused() {
    let hello = |token: &str| Hello {
        version: VERSION,
        agent_token: token.into(),
        connector_version: "0.1.0".into(),
    };
    let text = hello(TOKEN).encode().unwrap();
    let decoded = Hello::decode(&text).unwrap();
    assert_eq!(decoded.version, 1);
    assert_eq!(decoded.agent_token, TOKEN);
    assert_eq!(decoded.connector_version, "0.1.0");
    let welcome = Welcome { version: VERSION }.encode().unwrap();
    assert_eq!(Welcome::decode(&welcome).unwrap().version, 1);

    // JSON may be padded, so this is one in all but its size.
    let padded = |length: usize| format!("{text:length$}");
    assert!(Hello::decode(&padded(MAX_HELLO)).is_ok());
    let error = Hello::decode(&padded(MAX_HELLO + 1)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(Welcome::decode(&format!("{welcome:20000}")).is_err());
    // Nor is one sent.
    assert!(hello(&"x".repeat(MAX_HELLO)).encode().is_err());
}

#[test]
fn debug_hides_the_agent_token() {
    let hello = Hello {
        version: VERSION,
        agent_token: TOKEN.into(),
        connector_version: "0.1.0".into(),
    };
    for text in [format!("{hello:?}"), format!("{hello:#?}")] {
        assert!(!text.contains(TOKEN), "{text}");
        assert!(text.contains("0.1.0"), "{text}");
    }
    // Nor does the error for a hello that is wrong.
    for text in [
        format!(r#"{{"version":"{TOKEN}"}}"#),
        format!(r#"{{"version":1,"agent_token":["{TOKEN}"]}}"#),
        format!(r#""{TOKEN}""#),
    ] {
        let error = Hello::decode(&text).unwrap_err();
        assert!(!format!("{error} {error:?}").contains(TOKEN), "{error:?}");
    }
}

/// Counts how often it is woken.
#[derive(Default)]
struct Bell(AtomicUsize);

impl Wake for Bell {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Relaxed);
    }
}

impl Bell {
    fn rings(&self) -> usize {
        self.0.load(Relaxed)
    }
}

/// Writes until the stream takes no more; `cx` is then waiting to write.
fn write_all_it_takes(stream: &mut MuxStream, cx: &mut Context<'_>) {
    while let Poll::Ready(written) = Pin::new(&mut *stream).poll_write(cx, &[0; 1000]) {
        written.unwrap();
    }
}

/// Reads until nothing is left; `cx` is then waiting to read.
fn read_all_there_is(stream: &mut MuxStream, cx: &mut Context<'_>) -> usize {
    let mut buffer = [0; 16_384];
    let mut total = 0;
    loop {
        let mut buffer = ReadBuf::new(&mut buffer);
        match Pin::new(&mut *stream).poll_read(cx, &mut buffer) {
            Poll::Ready(read) => read.unwrap(),
            Poll::Pending => return total,
        }
        total += buffer.filled().len();
    }
}

/// yamux remembers only one of the two tasks that may wait for its queue to
/// have room: here one that writes, and one that reads and has to widen the
/// window so that more can come.
#[tokio::test]
async fn a_reader_and_a_writer_in_two_tasks_are_both_woken() {
    for reader_waits_last in [false, true] {
        let (_opener, _driver, mut stream, mut raw, id) = hostile().await;
        let (reading, writing) = (Arc::<Bell>::default(), Arc::<Bell>::default());
        let wakers = [&reading, &writing].map(|bell| Waker::from(bell.clone()));
        let [mut reader, mut writer] = [0, 1].map(|i| Context::from_waker(&wakers[i]));

        // The whole window is used, so nothing more comes until it is widened.
        for _ in 0..16 {
            raw.frame(DATA, 0, id, &[0; 16_384]).await;
        }
        sleep(Duration::from_millis(50)).await;
        // The queue is full, and the connection too.
        for _ in 0..3 {
            write_all_it_takes(&mut stream, &mut writer);
            sleep(Duration::from_millis(5)).await;
        }
        write_all_it_takes(&mut stream, &mut writer);
        assert_eq!(read_all_there_is(&mut stream, &mut reader), 1 << 18);
        if !reader_waits_last {
            write_all_it_takes(&mut stream, &mut writer);
        }
        let before = [reading.rings(), writing.rings()];

        // Now the other side takes everything.
        let (mut to_service, mut from_service) = raw.split();
        let window = tokio::spawn(async move {
            while let Some(frame) = read_frame(&mut from_service).await {
                if (frame.tag, frame.id) == (WINDOW_UPDATE, id) {
                    break;
                }
            }
            from_service
        });
        sleep(Duration::from_millis(50)).await;
        let rings = [reading.rings(), writing.rings()];
        assert!(rings[0] > before[0], "the reader is not woken");
        assert!(rings[1] > before[1], "the writer is not woken");

        // The reader, now that it can, asks for more.
        assert_eq!(read_all_there_is(&mut stream, &mut reader), 0);
        let from_service = soon(window).await.unwrap();
        let rings = reading.rings();
        to_service.frame(DATA, 0, id, b"more").await;
        sleep(Duration::from_millis(20)).await;
        assert!(reading.rings() > rings);
        assert_eq!(read_all_there_is(&mut stream, &mut reader), 4);

        // Nobody is woken again and again.
        let rings = [reading.rings(), writing.rings()];
        sleep(Duration::from_millis(50)).await;
        assert_eq!([reading.rings(), writing.rings()], rings);
        assert!(rings.iter().sum::<usize>() < 20, "{rings:?}");
        drop(from_service);
    }
}

#[tokio::test]
async fn a_dropped_stream_lets_go_of_its_tasks() {
    let (_opener, _driver, mut stream, raw, _) = hostile().await;
    let (_to_service, mut from_service) = raw.split();
    tokio::spawn(async move { while read_frame(&mut from_service).await.is_some() {} });
    let bell = Arc::<Bell>::default();
    let waker = Waker::from(bell.clone());
    // Until the window is used up, which is what a writer waits for longest.
    let mut rings = usize::MAX;
    while bell.rings() != rings {
        rings = bell.rings();
        write_all_it_takes(&mut stream, &mut Context::from_waker(&waker));
        sleep(Duration::from_millis(20)).await;
    }
    read_all_there_is(&mut stream, &mut Context::from_waker(&waker));
    assert!(Arc::strong_count(&bell) > 2);
    drop(stream);
    // Only the two here are left, though yamux has not run since.
    assert_eq!(Arc::strong_count(&bell), 2);
}

/// One end writes in one task and reads in another, as fast as it can.
#[tokio::test(flavor = "multi_thread")]
async fn a_split_stream_does_not_stall() {
    const TOTAL: usize = 32 << 20;
    let transfers = (0..16).map(|_| async {
        let mut pair = connect(pipe());
        let (near, far) = pair.stream().await;
        let (mut read, mut write) = tokio::io::split(near);
        tokio::spawn(async move {
            let data = vec![1; 1 << 16];
            for _ in 0..TOTAL / data.len() {
                write.write_all(&data).await.unwrap();
            }
            write.shutdown().await.unwrap();
        });
        let reader = tokio::spawn(async move {
            let mut answers = Vec::new();
            read.read_to_end(&mut answers).await.unwrap();
            answers.len()
        });
        // The far end answers now and then.
        let (mut read, mut write) = tokio::io::split(far);
        let (mut received, mut answered) = (0, 0);
        let mut buffer = vec![0; 1 << 16];
        loop {
            let n = read.read(&mut buffer).await.unwrap();
            if n == 0 {
                break;
            }
            received += n;
            while answered < received / 20_000 {
                write.write_all(b"answer").await.unwrap();
                answered += 1;
            }
        }
        write.shutdown().await.unwrap();
        assert_eq!(received, TOTAL);
        assert_eq!(reader.await.unwrap(), 6 * answered);
    });
    soon(futures_util::future::join_all(transfers)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_stream_frees_the_other_end() {
    let mut pair = connect(pipe());
    for shut_down in [false, true] {
        for late in [false, true] {
            let (mut near, mut far) = pair.stream().await;
            let writer = tokio::spawn(async move {
                let error = far.write_all(&vec![0; 1 << 20]).await.unwrap_err();
                (far, error)
            });
            near.write_all(b"last words").await.unwrap();
            if shut_down {
                near.shutdown().await.unwrap();
            }
            if late {
                sleep(Duration::from_millis(50)).await;
            }
            drop(near);
            let (mut far, _) = soon(writer).await.unwrap();
            let mut heard = Vec::new();
            let end = soon(far.read_to_end(&mut heard)).await;
            assert_eq!(heard, b"last words");
            // Only an end that was meant is one.
            assert_eq!(end.is_ok(), shut_down);
        }
    }
}

/// Nothing is lost by it, so the other end must not take it for a failure.
#[tokio::test]
async fn dropping_a_stream_that_the_other_end_finished_is_an_end() {
    let mut pair = connect(pipe());
    let (mut near, mut far) = pair.stream().await;
    far.shutdown().await.unwrap();
    assert_eq!(soon(near.read(&mut [0])).await.unwrap(), 0);
    near.write_all(b"last words").await.unwrap();
    drop(near);
    let mut heard = Vec::new();
    soon(far.read_to_end(&mut heard)).await.unwrap();
    assert_eq!(heard, b"last words");
}

/// The same, if yamux has no room left to be told so.
#[tokio::test]
async fn dropping_a_finished_stream_with_a_full_queue_is_an_end() {
    let (_opener, _driver, mut stream, mut raw, id) = hostile().await;
    raw.frame(DATA, FIN, id, b"").await;
    assert_eq!(soon(stream.read(&mut [0])).await.unwrap(), 0);
    // Nothing is read from the pipe, so that the queue fills up.
    let mut written = 0;
    let piece = [b'x'; 1024];
    while let Ok(n) = timeout(Duration::from_millis(50), stream.write(&piece)).await {
        written += n.unwrap();
    }
    drop(stream);

    let mut received = 0;
    let last = loop {
        let frame = soon(raw.read()).await.unwrap();
        if frame.id != id {
            continue;
        }
        received += frame.body.len();
        if frame.flags & (FIN | RST) != 0 {
            break frame.flags;
        }
    };
    assert_eq!(last & (FIN | RST), FIN);
    assert_eq!(received, written);
}

#[tokio::test]
async fn an_unknown_kind_is_reset() {
    let (near, far) = pipe();
    let driver = drive_connector(MessageIo::new(near), Timing::default(), |_| {
        panic!("it is not an agent stream")
    });
    tokio::spawn(driver);
    let mut service = Raw(far);
    service.frame(DATA, SYN, 1, b"x").await;
    let frame = loop {
        let frame = soon(service.read()).await.unwrap();
        if frame.id == 1 {
            break frame;
        }
    };
    assert_eq!((frame.tag, frame.flags & RST), (DATA, RST));
}

#[tokio::test]
async fn the_connector_limits_the_streams_too() {
    let (near, far) = pipe();
    let (sender, mut arrived) = mpsc::unbounded_channel();
    let driver = drive_connector(MessageIo::new(near), Timing::default(), move |stream| {
        let _ = sender.send(stream);
    });
    let driver = tokio::spawn(driver);
    let (mut to_connector, mut from_connector) = Raw(far).split();
    tokio::spawn(async move { while read_frame(&mut from_connector).await.is_some() {} });
    let mut kept = Vec::new();
    for id in (1..1000).step_by(2) {
        to_connector.frame(DATA, SYN, id, b"a").await;
        if id <= 255 {
            kept.push(soon(arrived.recv()).await.unwrap());
        }
    }
    assert_eq!(kept.len(), 2 * MAX_STREAMS);
    // The rest are gone, and there is room again.
    sleep(Duration::from_millis(50)).await;
    kept.clear();
    sleep(Duration::from_millis(50)).await;
    assert!(arrived.try_recv().is_err());
    to_connector.frame(DATA, SYN, 1001, b"a").await;
    soon(arrived.recv()).await.unwrap();
    assert!(!driver.is_finished());
}

/// A service with one open stream, a peer that writes raw frames, and the
/// stream's ID.
async fn hostile() -> (Opener, JoinHandle<io::Error>, MuxStream, Raw, u32) {
    let (near, far) = pipe();
    let (opener, driver) = drive_service(MessageIo::new(near), Timing::default());
    let driver = tokio::spawn(driver);
    let mut raw = Raw(far);
    let stream = soon(opener.open(Kind::Agent)).await.unwrap();
    let id = opened(&mut raw).await;
    (opener, driver, stream, raw, id)
}

/// The ID of the next stream for the agent.
async fn opened(raw: &mut Raw) -> u32 {
    loop {
        let frame = soon(raw.read()).await.unwrap();
        if frame.body == b"a" {
            return frame.id;
        }
    }
}

#[tokio::test]
async fn breaking_the_protocol_ends_the_connection() {
    /// Tag, flags, stream (0 stands for the open one), length, body.
    type Case = (&'static str, u8, u16, u32, u32, usize);
    let cases: [Case; 8] = [
        ("credit that overflows", WINDOW_UPDATE, SYN, 2, u32::MAX, 0),
        ("more credit than fits", WINDOW_UPDATE, 0, 0, u32::MAX, 0),
        ("a huge frame", DATA, 0, 0, 1 << 20, 0),
        ("more than we send", DATA, 0, 0, 16_385, 0),
        ("a stream of our own", DATA, SYN, 101, 1, 1),
        ("a second start", DATA, SYN, 0, 1, 1),
        ("no such tag", 9, 0, 0, 0, 0),
        ("the end", GO_AWAY, 0, 0, 0, 0),
    ];
    for (what, tag, flags, id, length, body) in cases {
        let (_opener, driver, mut stream, mut raw, open) = hostile().await;
        let id = match (id, tag) {
            (0, GO_AWAY) => 0,
            (0, _) => open,
            _ => id,
        };
        raw.header(tag, flags, id, length).await;
        if body > 0 {
            raw.0.send(vec![0; body].into()).await.unwrap();
        }
        // An end, not a panic.
        let error = soon(driver).await.expect(what);
        assert_ne!(error.kind(), io::ErrorKind::TimedOut, "{what}: {error}");
        let error = soon(stream.read_u8()).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset, "{what}");
    }

    // More than the window allows.
    let (_opener, driver, _stream, mut raw, id) = hostile().await;
    for _ in 0..17 {
        raw.frame(DATA, 0, id, &[0; 16_384]).await;
    }
    soon(driver).await.unwrap();
}

/// If both ends stopped reading until they could send, neither ever could.
#[tokio::test]
async fn a_side_that_cannot_send_still_receives() {
    let (_opener, _driver, mut stream, mut raw, id) = hostile().await;
    let blocked = stream.write_all(&[0; 1 << 20]);
    assert!(timeout(Duration::from_millis(50), blocked).await.is_err());

    for nonce in 0..100 {
        raw.header(PING, SYN, 0, nonce).await;
    }
    soon(raw.frame(DATA, 0, id, b"hello")).await;
    let mut heard = [0; 5];
    soon(stream.read_exact(&mut heard)).await.unwrap();
    assert_eq!(&heard, b"hello");
}

/// Each costs far more memory than the byte it carries.
#[tokio::test]
async fn a_flood_of_tiny_frames_ends_only_its_stream() {
    let (opener, driver, mut stream, mut raw, id) = hostile().await;
    for _ in 0..20_000 {
        raw.frame(DATA, 0, id, b"x").await;
    }
    let mut other = soon(opener.open(Kind::Agent)).await.unwrap();
    let other_id = loop {
        let frame = soon(raw.read()).await.unwrap();
        if frame.body == b"a" {
            break frame.id;
        }
    };
    raw.frame(DATA, FIN, other_id, b"fine").await;
    let mut heard = Vec::new();
    soon(other.read_to_end(&mut heard)).await.unwrap();
    assert_eq!(heard, b"fine");

    // What was thrown away is not passed over in silence.
    let error = soon(stream.read_to_end(&mut heard)).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(!driver.is_finished());
    // Nor after what is left of it.
    for _ in 0..9000 {
        assert!(soon(stream.read_u8()).await.is_err());
    }

    // Any number of them is fine for a stream that is read.
    let mut read = soon(opener.open(Kind::Agent)).await.unwrap();
    let (mut to_service, mut from_service) = raw.split();
    tokio::spawn(async move { while read_frame(&mut from_service).await.is_some() {} });
    tokio::spawn(async move {
        for _ in 0..20_000 {
            to_service.frame(DATA, 0, other_id + 2, b"x").await;
        }
        to_service.frame(DATA, FIN, other_id + 2, b"").await;
        std::future::pending::<()>().await;
    });
    heard.clear();
    soon(read.read_to_end(&mut heard)).await.unwrap();
    assert_eq!(heard.len(), 20_000);
}

#[tokio::test]
async fn a_connector_that_never_reads_cannot_hang_the_opener() {
    let (near, far) = pipe();
    let (opener, driver) = drive_service(MessageIo::new(near), Timing::default());
    let driver = tokio::spawn(driver);
    let mut open = Vec::new();
    for _ in 0..MAX_STREAMS {
        open.push(soon(opener.open(Kind::Agent)).await.unwrap());
    }
    assert!(soon(opener.open(Kind::Agent)).await.is_err());
    // Giving them up and opening others must work for a while, as it may only be
    // the network that is slow. It ends before the connection holds much.
    open.clear();
    let mut opened = 0;
    while soon(opener.open(Kind::Agent)).await.is_ok() {
        opened += 1;
        assert!(opened < 1000);
    }
    assert!(opened > 50, "{opened}");
    soon(driver).await.unwrap();
    drop(far);
}

/// Streams that nobody has let go of yet do not hide that they are dead.
#[tokio::test]
async fn an_ended_connection_is_not_a_full_one() {
    let mut pair = connect(pipe());
    let mut open = Vec::new();
    for _ in 0..MAX_STREAMS {
        open.push(pair.stream().await);
    }
    pair.connector.abort();
    soon(pair.service).await.unwrap();
    let error = pair.opener.open(Kind::Agent).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotConnected);
}

/// The end can come with a window or with data, and only counts once that is
/// there.
#[tokio::test]
async fn a_reader_hears_of_the_end_after_all_that_came_before() {
    let (_opener, _driver, mut stream, mut raw, id) = hostile().await;
    let reader = tokio::spawn(async move { stream.read(&mut [0]).await });
    sleep(Duration::from_millis(20)).await;
    raw.header(WINDOW_UPDATE, FIN, id, 0).await;
    assert_eq!(soon(reader).await.unwrap().unwrap(), 0);

    let (_opener, _driver, mut stream, mut raw, id) = hostile().await;
    let reader = tokio::spawn(async move {
        let mut heard = Vec::new();
        stream.read_to_end(&mut heard).await.map(|_| heard)
    });
    raw.header(DATA, FIN, id, 5).await;
    sleep(Duration::from_millis(20)).await;
    raw.0.send(b"after"[..].into()).await.unwrap();
    // What comes after the end is thrown away.
    raw.frame(DATA, 0, id, b"more").await;
    assert_eq!(soon(reader).await.unwrap().unwrap(), b"after");
}

/// How the two sides had ended a stream when it was dropped. yamux says
/// something about its end in some of these cases only.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Ends {
    None,
    Ours,
    Theirs,
    OursThenTheirs,
    TheirsThenOurs,
    Reset,
    OursThenReset,
}

/// Streams that are dropped while nothing can be sent. What is queued for them
/// takes memory until the other side reads.
#[tokio::test]
async fn a_permit_is_held_until_the_stream_is_forgotten() {
    for ends in [
        Ends::None,
        Ends::Ours,
        Ends::Theirs,
        Ends::OursThenTheirs,
        Ends::TheirsThenOurs,
        Ends::Reset,
        Ends::OursThenReset,
    ] {
        let (opener, driver, mut other, mut raw, _) = hostile().await;
        let permits = Arc::new(Semaphore::new(1));
        let permit = permits.clone().try_acquire_owned().unwrap();
        let mut stream = soon(opener.open_with(Kind::Agent, permit)).await.unwrap();
        let id = opened(&mut raw).await;
        // Nothing more can be sent, and some of this stream's data waits.
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..5 {
            write_all_it_takes(&mut other, &mut cx);
            sleep(Duration::from_millis(2)).await;
        }
        stream.write_all(b"last words").await.unwrap();
        for end in match ends {
            Ends::None => &[][..],
            Ends::Ours => &[Ends::Ours],
            Ends::Theirs => &[Ends::Theirs],
            Ends::OursThenTheirs => &[Ends::Ours, Ends::Theirs],
            Ends::TheirsThenOurs => &[Ends::Theirs, Ends::Ours],
            Ends::Reset => &[Ends::Reset],
            _ => &[Ends::Ours, Ends::Reset],
        } {
            match end {
                Ends::Ours => stream.shutdown().await.unwrap(),
                Ends::Theirs => raw.frame(DATA, FIN, id, b"").await,
                _ => raw.header(DATA, RST, id, 0).await,
            }
            sleep(Duration::from_millis(5)).await;
        }

        drop(stream);
        // Whatever comes for it now changes nothing.
        for (tag, flags) in [(DATA, 0), (WINDOW_UPDATE, 0), (DATA, FIN), (DATA, RST)] {
            raw.header(tag, flags, id, 0).await;
        }
        raw.frame(DATA, 0, id, b"more").await;
        sleep(Duration::from_millis(20)).await;
        assert_eq!(permits.available_permits(), 0, "{ends:?}");
        assert!(!driver.is_finished(), "{ends:?}");

        // It is forgotten as soon as that is possible, and not with the
        // connection.
        let (_to_service, mut from_service) = raw.split();
        let (sender, mut heard) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(frame) = read_frame(&mut from_service).await {
                if frame.id == id && !frame.body.is_empty() {
                    let _ = sender.send(frame.body);
                }
            }
        });
        assert_eq!(soon(heard.recv()).await.unwrap(), b"last words", "{ends:?}");
        let _permit = soon(permits.acquire()).await.unwrap();
        assert!(!driver.is_finished(), "{ends:?}");
    }
}

/// Whatever becomes of a stream, or of who asked for it.
#[tokio::test]
async fn a_permit_is_never_lost() {
    let permits = Arc::new(Semaphore::new(1));
    let take = || permits.clone().try_acquire_owned().unwrap();
    let is_back = async || drop(soon(permits.acquire()).await.unwrap());

    // The stream is dropped in the middle of a frame, the rest of which yamux
    // still puts into it.
    let (opener, driver, _other, mut raw, _) = hostile().await;
    let stream = soon(opener.open_with(Kind::Agent, take())).await.unwrap();
    let id = opened(&mut raw).await;
    raw.header(DATA, 0, id, 2).await;
    raw.0.send(b"1"[..].into()).await.unwrap();
    sleep(Duration::from_millis(20)).await;
    drop(stream);
    sleep(Duration::from_millis(20)).await;
    assert_eq!(permits.available_permits(), 0);
    raw.0.send(b"2"[..].into()).await.unwrap();
    is_back().await;

    // Or the rest never comes, and the connection ends.
    let stream = soon(opener.open_with(Kind::Agent, take())).await.unwrap();
    let id = opened(&mut raw).await;
    raw.header(DATA, 0, id, 2).await;
    sleep(Duration::from_millis(20)).await;
    drop(stream);
    sleep(Duration::from_millis(20)).await;
    assert_eq!(permits.available_permits(), 0);
    driver.abort();
    is_back().await;

    // Nobody waits for the stream any more.
    let (opener, driver, other, raw, _) = hostile().await;
    {
        let mut opening = pin!(opener.open_with(Kind::Agent, take()));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(opening.as_mut().poll(&mut cx).is_pending());
        assert_eq!(permits.available_permits(), 0);
    }
    is_back().await;

    // It outlives its connection, and may still hold something.
    let stream = soon(opener.open_with(Kind::Agent, take())).await.unwrap();
    driver.abort();
    assert!(driver.await.unwrap_err().is_cancelled());
    assert_eq!(permits.available_permits(), 0);
    drop(stream);
    is_back().await;

    // There is no connection, or no room.
    let error = opener.open_with(Kind::Agent, take()).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotConnected);
    assert_eq!(permits.available_permits(), 1);
    drop((other, raw));
    let mut pair = connect(pipe());
    let mut open = Vec::new();
    for _ in 0..MAX_STREAMS {
        open.push(pair.stream().await);
    }
    let error = pair.opener.open_with(Kind::Agent, take()).await;
    assert_eq!(error.unwrap_err().kind(), io::ErrorKind::QuotaExceeded);
    assert_eq!(permits.available_permits(), 1);
}

/// The streams of such pings could not end, and each would hold memory.
#[tokio::test(start_paused = true)]
async fn answers_to_pings_that_were_not_read_do_not_keep_a_connection() {
    let (_opener, driver, mut stream, mut raw, _) = hostile().await;
    let start = Instant::now();
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..5 {
        write_all_it_takes(&mut stream, &mut cx);
        sleep(Duration::from_millis(1)).await;
    }
    while !driver.is_finished() {
        for id in (1..400).step_by(2) {
            raw.frame(DATA, 0, id, b"p").await;
        }
        sleep(Duration::from_secs(1)).await;
        assert!(start.elapsed() < Duration::from_secs(60));
    }
    assert_eq!(driver.await.unwrap().kind(), io::ErrorKind::TimedOut);
    // It was not taken for silent at once.
    assert!(start.elapsed() > Duration::from_secs(35));
}
