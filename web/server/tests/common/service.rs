//! The service as its own program runs it (`src/main.rs`), but inside the test
//! process: a test can stop it as a signal does, and start another one with the
//! same database where the last one was.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use sqlx::postgres::PgPoolOptions;
use tokio::net::TcpSocket;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use triple_c_web::jobs::{self, JobTiming};
use triple_c_web::machines::{leftover, MachineWork};
use triple_c_web::serve::{serve, Limits};
use triple_c_web::{moves, platforms, reconcile, updates, AppState};

/// Those of `src/main.rs`.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const GRACE: Duration = Duration::from_secs(10);
const LAST_SOCKETS: Duration = Duration::from_secs(1);

/// An address that nobody else gets while no service listens there.
pub struct Place {
    pub address: SocketAddr,
    /// Bound, and never listens.
    _held: TcpSocket,
}

impl Place {
    /// Nobody may listen there any more.
    pub fn hold(address: SocketAddr) -> Place {
        Place {
            address,
            _held: bound(address),
        }
    }
}

/// Several can be bound to one address like this, if only one listens.
fn bound(address: SocketAddr) -> TcpSocket {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_reuseaddr(true).unwrap();
    socket.bind(address).expect("the address is taken");
    socket
}

/// Dropped, it ends as well, but nobody waits for that.
pub struct Service {
    pub state: AppState,
    stop: Option<oneshot::Sender<()>>,
    has_ended: bool,
    tasks: Vec<JoinHandle<()>>,
}

impl Service {
    /// As the one with the state `like` was, with the same database and times. It has its
    /// own connections, and knows nothing else of that one.
    pub async fn start(place: &Place, like: &AppState, timing: JobTiming) -> Service {
        let options = (*like.pool.connect_options()).clone();
        let pool = PgPoolOptions::new().max_connections(5);
        let pool = pool.connect_with(options).await.unwrap();
        let installation = platforms::installation(&pool).await.unwrap();
        let mut state = super::state(pool);
        state.installation = installation;
        state.machine_timing = like.machine_timing;
        state.update_timing = like.update_timing;
        state.copies_files = like.copies_files;
        state.activity_limit = like.activity_limit.clone();
        let listener = bound(place.address).listen(1024).unwrap();

        let stopping = state.stopping.clone();
        let looks = tokio::spawn(reconcile::run(state.clone(), stopping.clone()));
        let asks = tokio::spawn(updates::look::run(state.clone(), stopping.clone()));
        let begins = tokio::spawn(updates::due::run(state.clone(), stopping.clone()));
        let doors = tokio::spawn(updates::door::run(state.clone(), stopping.clone()));
        let copies = tokio::spawn(moves::run(state.clone(), stopping.clone()));
        let work = Arc::new(MachineWork(state.clone()));
        let (pool, wake) = (state.pool.clone(), state.wake_jobs.clone());
        let jobs = tokio::spawn(jobs::work(pool, work, wake, timing, stopping));
        let clean_up = tokio::spawn(leftover::run(state.clone()));
        let ends = [&looks, &jobs, &clean_up].map(JoinHandle::abort_handle);
        let both = tokio::spawn(async {
            let _ = tokio::join!(jobs, clean_up);
        });
        let (stop, stopped) = oneshot::channel::<()>();
        let mine = state.clone();
        let runs = tokio::spawn(async move {
            let _abort = AbortAll(ends);
            let stopped = async {
                let _ = stopped.await;
            };
            let app = triple_c_web::app(mine.clone());
            let limits = Limits {
                trusted: mine.config.trusted_proxies.clone(),
                full: mine.hub.full(),
                known: triple_c_web::hosts::known(&mine),
                ..HEADER_TIMEOUT.into()
            };
            let closing = mine.close(both);
            serve(listener, app, stopped, closing, limits, GRACE).await;
            let _ = tokio::time::timeout(LAST_SOCKETS, mine.sockets.wait()).await;
        });
        Service {
            state,
            stop: Some(stop),
            has_ended: false,
            tasks: vec![runs, looks, asks, begins, doors, copies],
        }
    }

    /// As SIGTERM does. Returns once the program would have ended.
    pub async fn stop(&mut self) {
        self.stop = None;
        if !self.has_ended {
            let _ = (&mut self.tasks[0]).await;
            self.has_ended = true;
        }
        self.state.pool.close().await;
    }

    /// As SIGKILL does: whatever it was doing is not done, and nobody is told. Only its
    /// connections are closed with a word, as they do not end with a task.
    pub async fn kill(mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
        for task in &mut self.tasks {
            let _ = task.await;
        }
        self.state.close_sockets().await;
        self.state.pool.close().await;
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.state.stopping.cancel();
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Whatever still runs ends with the program.
struct AbortAll<const N: usize>([tokio::task::AbortHandle; N]);

impl<const N: usize> Drop for AbortAll<N> {
    fn drop(&mut self) {
        self.0.iter().for_each(tokio::task::AbortHandle::abort);
    }
}
