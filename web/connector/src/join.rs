//! Joining a stream of the connection to the agent.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{timeout, timeout_at, Instant};
use triple_c_mux::MuxStream;

/// What a stream sends at once at most.
const PIECE: usize = 16 * 1024;

/// How far apart small pieces are sent. A terminal's output comes in thousands
/// of tiny ones, and a stream fails if 8192 wait for its reader.
const APART: Duration = Duration::from_millis(5);

/// Joins `stream` to a new connection to the agent, until both have ended. If
/// one breaks off, or there is no agent, so does the other: dropping a stream
/// that is not finished resets it.
pub async fn join(stream: MuxStream, agent: SocketAddr, limit: Duration) -> io::Result<()> {
    let mut agent = timeout(limit, TcpStream::connect(agent)).await??;
    // What is typed goes out at once.
    agent.set_nodelay(true)?;
    let (mut from_agent, mut to_agent) = agent.split();
    let (mut from_service, mut to_service) = tokio::io::split(stream);
    let down = async {
        tokio::io::copy(&mut from_service, &mut to_agent).await?;
        to_agent.shutdown().await
    };
    let up = async {
        gather(&mut from_agent, &mut to_service).await?;
        to_service.shutdown().await
    };
    tokio::try_join!(down, up)?;
    Ok(())
}

/// Copies until `from` ends. What comes after a pause goes out at once; what
/// follows within [`APART`] is sent together.
async fn gather(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut (impl AsyncWrite + Unpin),
) -> io::Result<()> {
    let mut piece = Vec::with_capacity(PIECE);
    let mut not_before = Instant::now();
    loop {
        piece.clear();
        let mut has_ended = from.read_buf(&mut piece).await? == 0;
        while !has_ended && piece.len() < PIECE {
            let mut rest = (&mut *from).take((PIECE - piece.len()) as u64);
            match timeout_at(not_before, rest.read_buf(&mut piece)).await {
                Ok(read) => has_ended = read? == 0,
                Err(_) => break,
            }
        }
        to.write_all(&piece).await?;
        to.flush().await?;
        if has_ended {
            return Ok(());
        }
        not_before = Instant::now() + APART;
    }
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;
    use triple_c_mux::{drive_connector, drive_service, Kind, Opener, Timing};

    use super::*;

    /// Longer than anything takes, unless it hangs.
    async fn soon<T>(what: impl std::future::Future<Output = T>) -> T {
        timeout(Duration::from_secs(20), what)
            .await
            .expect("it hangs")
    }

    /// The service's end of a connection whose streams are joined to `agent`.
    fn wire(agent: SocketAddr) -> Opener {
        let (service, connector) = tokio::io::duplex(1 << 20);
        let (opener, driver) = drive_service(service, Timing::default());
        tokio::spawn(driver);
        tokio::spawn(async move {
            let on_stream = move |stream| {
                tokio::spawn(join(stream, agent, Duration::from_secs(5)));
            };
            drive_connector(connector, Timing::default(), on_stream).await
        });
        opener
    }

    /// Both ends of a joined stream.
    async fn joined() -> (Opener, MuxStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let opener = wire(listener.local_addr().unwrap());
        let stream = opener.open(Kind::Agent).await.unwrap();
        let (agent, _) = soon(listener.accept()).await.unwrap();
        (opener, stream, agent)
    }

    #[tokio::test]
    async fn each_end_can_finish_while_the_other_goes_on() {
        let (_opener, mut stream, mut agent) = joined().await;
        stream.write_all(b"question").await.unwrap();
        stream.shutdown().await.unwrap();
        let mut asked = String::new();
        soon(agent.read_to_string(&mut asked)).await.unwrap();
        assert_eq!(asked, "question");

        let answer = vec![7; 3 << 20];
        let answering = async {
            agent.write_all(&answer).await.unwrap();
            agent.shutdown().await.unwrap();
        };
        let mut answered = Vec::new();
        let (read, ()) =
            soon(async { tokio::join!(stream.read_to_end(&mut answered), answering) }).await;
        read.unwrap();
        assert!(answered == answer);
    }

    #[tokio::test]
    async fn a_stream_that_breaks_off_ends_the_agents_connection() {
        let (_opener, stream, mut agent) = joined().await;
        drop(stream);
        // An end or an error, but not silence.
        let _ = soon(agent.read(&mut [0; 8])).await;
    }

    #[tokio::test]
    async fn an_agent_that_breaks_off_resets_the_stream() {
        let (_opener, mut stream, agent) = joined().await;
        agent.set_zero_linger().unwrap();
        drop(agent);
        let read = soon(stream.read(&mut [0; 8])).await;
        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::ConnectionReset);
    }

    #[tokio::test]
    async fn without_an_agent_the_stream_is_reset_and_the_connection_stays() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let opener = wire(address);
        for _ in 0..200 {
            let mut stream = opener.open(Kind::Agent).await.unwrap();
            assert!(soon(stream.read(&mut [0; 8])).await.is_err());
        }
    }

    /// As a terminal's output comes, while nobody reads it.
    #[tokio::test]
    async fn tiny_pieces_do_not_break_a_stream_that_is_not_read() {
        let (_opener, mut stream, mut agent) = joined().await;
        agent.set_nodelay(true).unwrap();
        const PIECES: usize = 40_000;
        for _ in 0..PIECES {
            agent.write_all(b"tiny").await.unwrap();
            tokio::task::yield_now().await;
        }
        agent.shutdown().await.unwrap();
        let mut read = Vec::new();
        soon(stream.read_to_end(&mut read)).await.unwrap();
        assert_eq!(read.len(), PIECES * 4);
    }

    #[tokio::test(start_paused = true)]
    async fn what_comes_after_a_pause_goes_out_at_once() {
        let (mut typed, mut from) = tokio::io::duplex(1024);
        let (mut to, mut shown) = tokio::io::duplex(1024);
        tokio::spawn(async move { gather(&mut from, &mut to).await });
        let mut piece = [0; 64];
        let start = Instant::now();
        for _ in 0..3 {
            typed.write_all(b"a").await.unwrap();
            assert_eq!(shown.read(&mut piece).await.unwrap(), 1);
            assert_eq!(start.elapsed().subsec_millis() % 100, 0);
            // At once after the first: these go together.
            typed.write_all(b"b").await.unwrap();
            tokio::time::sleep(Duration::from_millis(1)).await;
            typed.write_all(b"c").await.unwrap();
            assert_eq!(shown.read(&mut piece).await.unwrap(), 2);
            assert!(start.elapsed().subsec_millis() % 100 <= 7);
            let next =
                Duration::from_millis(100 - u64::from(start.elapsed().subsec_millis() % 100));
            tokio::time::sleep(next).await;
        }
    }
}
