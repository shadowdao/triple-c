//! How big a project's volumes and container are (triple-c#89, gap 2 and the
//! container-size note).
//!
//! The only way to size a volume without mounting it (which creates it if it
//! is gone — see `orphans.rs`) is the daemon's own `system df`, and bollard
//! 0.18 cannot ask for just the volumes, so one call walks every volume and
//! every container's writable layer on the host. On the machine in #89 that
//! is about a terabyte, so it is treated as the expensive thing it is:
//!
//! * **one at a time** — concurrent callers join the measurement in flight
//!   rather than starting another;
//! * **cached** for [`USAGE_CACHE_TTL`], so opening Overview again is free;
//! * **bounded** — a caller waits at most its timeout and is told the
//!   measurement is still running, while the measurement itself carries on in
//!   the background and fills the cache for the next ask. Abandoning it would
//!   not stop the daemon's walk anyway; it would only throw the answer away.
//!   The `df` request itself gets [`DF_TIMEOUT`] rather than bollard's shared
//!   120 s, which a big host never finishes inside;
//! * **failures are remembered** for [`FAILURE_TTL`], refresh or not, so
//!   "Check again" after a failure does not start another whole-host walk at
//!   once.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::{FutureExt, Shared};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

/// A home volume past this is flagged on Project Home. 20 GB is several times
/// a well-used home (toolchains, Node, a Playwright browser come to 3-6 GB);
/// the volume in #89 that prompted this held 258 GB of Go build cache.
/// Decimal, like every size Docker prints.
pub const HOME_VOLUME_WARN_BYTES: i64 = 20_000_000_000;

/// How long a measurement is reused before a plain (non-refresh) ask measures
/// again.
pub const USAGE_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

/// How long a command waits for a measurement before answering "still
/// measuring". The measurement is not cancelled.
pub const USAGE_WAIT: Duration = Duration::from_secs(90);

/// How long the `system df` request may take. A bound against a wedged
/// daemon, not a slow one: the walk in #89 was a terabyte.
pub const DF_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// How long a failed measurement is reported instead of starting another.
pub const FAILURE_TTL: Duration = Duration::from_secs(2 * 60);

/// One whole-host measurement.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageSnapshot {
    /// Volume name → bytes. Absent or negative means the daemon did not say.
    pub volumes: HashMap<String, i64>,
    /// Container id → writable-layer bytes (`SizeRw`).
    pub containers_by_id: HashMap<String, i64>,
    /// Container name (no leading `/`) → writable-layer bytes.
    pub containers_by_name: HashMap<String, i64>,
    pub measured_at: String,
}

/// A project's share of a [`UsageSnapshot`], for Project Home.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectDiskUsage {
    pub home_volume_bytes: Option<i64>,
    pub config_volume_bytes: Option<i64>,
    /// The container's writable layer — what `docker ps --size` calls size.
    pub container_bytes: Option<i64>,
    pub measured_at: Option<String>,
    /// [`HOME_VOLUME_WARN_BYTES`], sent so the UI has one source for it.
    pub home_warn_bytes: i64,
    /// Set when there is no measurement to show: still running past the
    /// wait, or failed.
    pub error: Option<String>,
    /// True when `error` is "still measuring" rather than a failure, so the
    /// UI can offer to wait again instead of reporting a fault.
    pub pending: bool,
}

/// Map a snapshot onto one project. Pure.
pub fn project_usage(
    snapshot: &UsageSnapshot,
    home_volume: &str,
    config_volume: &str,
    container_id: Option<&str>,
    container_name: &str,
) -> ProjectDiskUsage {
    let known = |v: Option<&i64>| v.copied().filter(|b| *b >= 0);
    let container_bytes = container_id
        .and_then(|id| {
            known(snapshot.containers_by_id.get(id)).or_else(|| {
                // A stored id may be short; match a prefix of at least 12.
                (id.len() >= 12)
                    .then(|| {
                        snapshot
                            .containers_by_id
                            .iter()
                            .find(|(full, _)| full.starts_with(id))
                            .map(|(_, b)| *b)
                    })
                    .flatten()
                    .filter(|b| *b >= 0)
            })
        })
        .or_else(|| known(snapshot.containers_by_name.get(container_name)));
    ProjectDiskUsage {
        home_volume_bytes: known(snapshot.volumes.get(home_volume)),
        config_volume_bytes: known(snapshot.volumes.get(config_volume)),
        container_bytes,
        measured_at: Some(snapshot.measured_at.clone()),
        home_warn_bytes: HOME_VOLUME_WARN_BYTES,
        error: None,
        pending: false,
    }
}

/// Why [`SingleFlight::get`] has no value.
#[derive(Debug, Clone, PartialEq)]
pub enum UsageError {
    /// Still running after the caller's wait; it keeps going.
    Pending,
    Failed(String),
}

type Measured<T> = Result<Arc<T>, String>;
type SharedMeasure<T> = Shared<Pin<Box<dyn Future<Output = Measured<T>> + Send>>>;

struct FlightState<T> {
    cached: Option<(Instant, Arc<T>)>,
    failed: Option<(Instant, String)>,
    in_flight: Option<SharedMeasure<T>>,
}

/// At most one measurement at a time, cached for a TTL, waited on with a
/// bound. Generic so the coalescing and timeout rules are tested without a
/// daemon.
pub struct SingleFlight<T> {
    state: Arc<Mutex<FlightState<T>>>,
    ttl: Duration,
    failure_ttl: Duration,
}

impl<T: Send + Sync + 'static> SingleFlight<T> {
    pub fn new(ttl: Duration, failure_ttl: Duration) -> Self {
        Self {
            state: Arc::new(Mutex::new(FlightState {
                cached: None,
                failed: None,
                in_flight: None,
            })),
            ttl,
            failure_ttl,
        }
    }

    /// The cached value if fresh (and `refresh` is false); else join the
    /// measurement in flight; else start one with `measure`. Waits at most
    /// `wait`.
    pub async fn get<F, Fut>(&self, refresh: bool, wait: Duration, measure: F) -> Result<Arc<T>, UsageError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, String>> + Send + 'static,
    {
        let flight = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !refresh {
                if let Some((at, value)) = &s.cached {
                    if at.elapsed() < self.ttl {
                        return Ok(value.clone());
                    }
                }
            }
            // A recent failure answers even a refresh: retrying at once would
            // start another whole-host walk that most likely fails the same way.
            if s.in_flight.is_none() {
                if let Some((at, why)) = &s.failed {
                    if at.elapsed() < self.failure_ttl {
                        return Err(UsageError::Failed(why.clone()));
                    }
                }
            }
            match &s.in_flight {
                Some(f) => f.clone(),
                None => {
                    let state = self.state.clone();
                    let fut = measure();
                    // Spawned, so it runs to the end even when every caller
                    // has stopped waiting, and records its own result.
                    let handle = tokio::spawn(async move {
                        let result = fut.await.map(Arc::new);
                        let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                        s.in_flight = None;
                        match &result {
                            Ok(value) => {
                                s.cached = Some((Instant::now(), value.clone()));
                                s.failed = None;
                            }
                            Err(why) => s.failed = Some((Instant::now(), why.clone())),
                        }
                        result
                    });
                    let shared: SharedMeasure<T> = (Box::pin(async move {
                        handle
                            .await
                            .unwrap_or_else(|e| Err(format!("Disk measurement stopped: {}", e)))
                    }) as Pin<Box<dyn Future<Output = Measured<T>> + Send>>)
                        .shared();
                    s.in_flight = Some(shared.clone());
                    shared
                }
            }
        };
        match tokio::time::timeout(wait, flight).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(UsageError::Failed(e)),
            Err(_) => Err(UsageError::Pending),
        }
    }
}

static USAGE: std::sync::OnceLock<SingleFlight<UsageSnapshot>> = std::sync::OnceLock::new();

fn usage_flight() -> &'static SingleFlight<UsageSnapshot> {
    USAGE.get_or_init(|| SingleFlight::new(USAGE_CACHE_TTL, FAILURE_TTL))
}

/// Ask the daemon. The expensive call; reached only through [`usage_snapshot`].
async fn measure_with_daemon() -> Result<UsageSnapshot, String> {
    let docker = super::super::client::get_docker_with_timeout(DF_TIMEOUT)?;
    let df = docker.df().await.map_err(|e| match e {
        bollard::errors::Error::RequestTimeoutError => format!(
            "Docker did not finish measuring disk usage within {} minutes.",
            DF_TIMEOUT.as_secs() / 60
        ),
        e => format!("Docker could not report disk usage: {}", e),
    })?;
    let mut snapshot = UsageSnapshot {
        measured_at: chrono::Utc::now().to_rfc3339(),
        ..Default::default()
    };
    for v in df.volumes.unwrap_or_default() {
        if let Some(usage) = v.usage_data {
            snapshot.volumes.insert(v.name, usage.size);
        }
    }
    for c in df.containers.unwrap_or_default() {
        let Some(size) = c.size_rw else { continue };
        if let Some(id) = c.id {
            snapshot.containers_by_id.insert(id, size);
        }
        for name in c.names.unwrap_or_default() {
            snapshot
                .containers_by_name
                .insert(name.trim_start_matches('/').to_string(), size);
        }
    }
    Ok(snapshot)
}

/// The shared, cached host measurement.
pub async fn usage_snapshot(refresh: bool, wait: Duration) -> Result<Arc<UsageSnapshot>, UsageError> {
    usage_flight().get(refresh, wait, measure_with_daemon).await
}

/// Volume sizes for the Settings orphan list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VolumeSizes {
    pub sizes: HashMap<String, i64>,
    pub measured_at: Option<String>,
    pub error: Option<String>,
    pub pending: bool,
}

pub async fn volume_sizes(refresh: bool) -> VolumeSizes {
    match usage_snapshot(refresh, USAGE_WAIT).await {
        Ok(s) => VolumeSizes {
            sizes: s.volumes.iter().filter(|(_, b)| **b >= 0).map(|(k, v)| (k.clone(), *v)).collect(),
            measured_at: Some(s.measured_at.clone()),
            error: None,
            pending: false,
        },
        Err(e) => {
            let (error, pending) = describe(e);
            VolumeSizes {
                error: Some(error),
                pending,
                ..Default::default()
            }
        }
    }
}

/// User-facing text for a [`UsageError`], and whether it is the pending case.
pub fn describe(e: UsageError) -> (String, bool) {
    match e {
        UsageError::Pending => (
            "Still measuring. Docker walks every volume and container on this machine to size \
             them, which can take minutes on a large disk."
                .to_string(),
            true,
        ),
        UsageError::Failed(e) => (
            format!(
                "Measuring failed: {} Triple-C waits {} minutes before measuring again.",
                e.trim_end_matches('.').to_string() + ".",
                FAILURE_TTL.as_secs() / 60
            ),
            false,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn snap() -> UsageSnapshot {
        UsageSnapshot {
            volumes: HashMap::from([
                ("triple-c-home-p".to_string(), 25_000_000_000),
                ("triple-c-claude-config-p".to_string(), -1),
            ]),
            containers_by_id: HashMap::from([("0123456789abcdef0123".to_string(), 3_000)]),
            containers_by_name: HashMap::from([("triple-c-p".to_string(), 3_000), ("triple-c-q".to_string(), -1)]),
            measured_at: "2026-12-08T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn a_project_reads_its_own_volumes_and_container() {
        let u = project_usage(&snap(), "triple-c-home-p", "triple-c-claude-config-p", Some("0123456789abcdef0123"), "triple-c-p");
        assert_eq!(u.home_volume_bytes, Some(25_000_000_000));
        // -1 is Docker's "not computed" — the -1B of #89 — and is unknown, not zero.
        assert_eq!(u.config_volume_bytes, None);
        assert_eq!(u.container_bytes, Some(3_000));
        assert_eq!(u.home_warn_bytes, HOME_VOLUME_WARN_BYTES);
        assert!(u.home_volume_bytes.unwrap() > u.home_warn_bytes);
    }

    #[test]
    fn a_short_stored_id_or_the_name_finds_the_container() {
        let u = project_usage(&snap(), "a", "b", Some("0123456789ab"), "nope");
        assert_eq!(u.container_bytes, Some(3_000));
        let u = project_usage(&snap(), "a", "b", None, "triple-c-p");
        assert_eq!(u.container_bytes, Some(3_000));
        let u = project_usage(&snap(), "a", "b", Some("0123"), "triple-c-q");
        assert_eq!(u.container_bytes, None);
        assert_eq!(u.home_volume_bytes, None);
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_callers_share_one_measurement_and_the_result_is_cached() {
        let flight: SingleFlight<u32> = SingleFlight::new(Duration::from_secs(600), Duration::from_secs(120));
        let runs = Arc::new(AtomicUsize::new(0));
        let measure = |runs: Arc<AtomicUsize>| {
            move || async move {
                runs.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok::<u32, String>(7)
            }
        };
        let (a, b) = tokio::join!(
            flight.get(false, Duration::from_secs(60), measure(runs.clone())),
            flight.get(false, Duration::from_secs(60), measure(runs.clone())),
        );
        assert_eq!(*a.unwrap(), 7);
        assert_eq!(*b.unwrap(), 7);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // Cached: no second run.
        assert_eq!(*flight.get(false, Duration::from_secs(1), measure(runs.clone())).await.unwrap(), 7);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // Refresh measures again.
        flight.get(true, Duration::from_secs(60), measure(runs.clone())).await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        // Past the TTL, a plain ask measures again too.
        tokio::time::advance(Duration::from_secs(601)).await;
        flight.get(false, Duration::from_secs(60), measure(runs.clone())).await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_measurement_times_the_caller_out_but_finishes_into_the_cache() {
        let flight: SingleFlight<u32> = SingleFlight::new(Duration::from_secs(600), Duration::from_secs(120));
        let runs = Arc::new(AtomicUsize::new(0));
        let r = runs.clone();
        let first = flight
            .get(false, Duration::from_secs(10), move || async move {
                r.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(300)).await;
                Ok::<u32, String>(42)
            })
            .await;
        assert_eq!(first.unwrap_err(), UsageError::Pending);
        // A second caller joins the same run instead of starting another.
        let r = runs.clone();
        let second = flight
            .get(false, Duration::from_secs(10), move || async move {
                r.fetch_add(1, Ordering::SeqCst);
                Ok::<u32, String>(0)
            })
            .await;
        assert_eq!(second.unwrap_err(), UsageError::Pending);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        tokio::time::sleep(Duration::from_secs(300)).await;
        let third = flight
            .get(false, Duration::from_secs(1), || async { Ok::<u32, String>(0) })
            .await;
        assert_eq!(*third.unwrap(), 42);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_is_remembered_briefly_even_against_a_refresh() {
        let flight: SingleFlight<u32> = SingleFlight::new(Duration::from_secs(600), Duration::from_secs(120));
        let runs = Arc::new(AtomicUsize::new(0));
        let failing = |runs: Arc<AtomicUsize>| {
            move || async move {
                runs.fetch_add(1, Ordering::SeqCst);
                Err::<u32, String>("daemon down".into())
            }
        };
        let e = flight.get(false, Duration::from_secs(5), failing(runs.clone())).await.unwrap_err();
        assert_eq!(e, UsageError::Failed("daemon down".into()));
        // "Check again" straight away: answered from the failure, no new walk.
        let e = flight.get(true, Duration::from_secs(5), failing(runs.clone())).await.unwrap_err();
        assert_eq!(e, UsageError::Failed("daemon down".into()));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // After the failure TTL it measures again, and success clears it.
        tokio::time::advance(Duration::from_secs(121)).await;
        let ok = flight
            .get(true, Duration::from_secs(5), || async { Ok::<u32, String>(1) })
            .await
            .unwrap();
        assert_eq!(*ok, 1);
    }

    #[test]
    fn a_failure_is_described_as_one() {
        let (text, pending) = describe(UsageError::Failed("Docker did not finish measuring disk usage within 30 minutes.".into()));
        assert!(!pending);
        assert!(text.starts_with("Measuring failed: Docker did not finish"), "{}", text);
        assert!(text.contains("2 minutes"), "{}", text);
        assert!(!text.contains(".."), "{}", text);
        assert!(describe(UsageError::Pending).1);
    }
}
