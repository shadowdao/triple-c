//! The Docker half of `container_watch`: reachability, the daemon's container
//! `die` and `oom` event stream, and the "has it positively exited" check. Everything
//! about *what to do* with a death (confirm, compare-and-set the store, tell
//! the frontend, back off) is host-neutral and stays in `container_watch.rs`,
//! which reaches these through `host::watch`.

use std::collections::HashMap;
use std::pin::Pin;

use bollard::errors::Error as DockerError;
use bollard::models::{EventMessage, EventMessageTypeEnum};
use bollard::system::EventsOptions;
use futures_util::{Stream, StreamExt};

use super::client::get_docker;

/// Whether the daemon answers at all.
pub async fn ping() -> bool {
    match get_docker() {
        Ok(docker) => docker.ping().await.is_ok(),
        Err(_) => false,
    }
}

/// The container id a Docker event reports as having died, if it is one.
pub(crate) fn died_container(msg: &EventMessage) -> Option<&str> {
    if msg.typ != Some(EventMessageTypeEnum::CONTAINER) || msg.action.as_deref() != Some("die") {
        return None;
    }
    msg.actor.as_ref()?.id.as_deref().filter(|id| !id.is_empty())
}

/// What the watcher subscribes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContainerEvent {
    Died(String),
    /// The kernel killed a process in the container for lack of memory. Docker
    /// names neither the process nor whether the container survived. Sent for
    /// `docker exec` processes too, and before the `die` when there is one.
    OutOfMemory { id: String, at_ns: i64 },
}

pub(crate) fn container_event(msg: &EventMessage) -> Option<ContainerEvent> {
    if let Some(id) = died_container(msg) {
        return Some(ContainerEvent::Died(id.to_string()));
    }
    if msg.typ != Some(EventMessageTypeEnum::CONTAINER) || msg.action.as_deref() != Some("oom") {
        return None;
    }
    let id = msg.actor.as_ref()?.id.clone().filter(|id| !id.is_empty())?;
    let at_ns = msg.time_nano.or(msg.time.map(|s| s * 1_000_000_000))?;
    Some(ContainerEvent::OutOfMemory { id, at_ns })
}

fn event_filter() -> HashMap<String, Vec<String>> {
    HashMap::from([
        ("type".to_string(), vec!["container".to_string()]),
        ("event".to_string(), vec!["die".to_string(), "oom".to_string()]),
    ])
}

/// Container deaths and out-of-memory kills as Docker reports them, replayed
/// from `since` (unix seconds). Filtered daemon-side to those events, so an idle daemon
/// costs nothing. Anything else that comes through is dropped here. An `Err`
/// item, or the stream ending, means the connection is gone.
pub fn container_events(since: i64) -> Pin<Box<dyn Stream<Item = Result<ContainerEvent, String>> + Send>> {
    let docker = match get_docker() {
        Ok(d) => d,
        Err(e) => return Box::pin(futures_util::stream::once(async move { Err(e) })),
    };
    let events = docker.events(Some(EventsOptions::<String> {
        since: Some(since.to_string()),
        until: None,
        filters: event_filter(),
    }));
    Box::pin(events.filter_map(|item| async move {
        match item {
            Ok(msg) => container_event(&msg).map(Ok),
            Err(e) => Some(Err(e.to_string())),
        }
    }))
}

/// What Docker recorded about a container that is not running.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExitFacts {
    pub exit_code: Option<i64>,
    /// Docker's `State.OOMKilled`. Measured on Engine 29 with cgroup v2: the
    /// kernel's out-of-memory killer killed **some** process in the container
    /// since it last started. It is set while the container is still running
    /// when only a child was killed, and stays set whatever ends the container
    /// later, so on its own it does not say why the container exited.
    pub oom_killed: bool,
    /// The memory limit in bytes, when there was one.
    pub memory_limit: Option<i64>,
}

/// A running container that lost a process for lack of memory since it started:
/// `Some` with its memory limit, if any. `None` for one that is not running,
/// was restarted since, or could not be asked about.
pub async fn survived_oom(container_id: &str) -> Option<Option<i64>> {
    let info = get_docker().ok()?.inspect_container(container_id, None).await.ok()?;
    let state = info.state?;
    (state.running == Some(true) && state.oom_killed == Some(true))
        .then(|| info.host_config.and_then(|h| super::limits::memory_limit_of(&h)))
}

/// `Some` only when Docker positively says the container is not running: it
/// inspects as stopped, or it no longer exists (no facts then). Any other
/// failure is `None`, "don't know": `is_container_running` maps every error to
/// `false`, which is right for its callers and wrong for the watcher, where it
/// would mark every project Stopped the moment the daemon hiccups.
pub async fn exit_facts(container_id: &str) -> Option<ExitFacts> {
    let docker = get_docker().ok()?;
    match docker.inspect_container(container_id, None).await {
        Ok(info) => {
            let state = info.state.unwrap_or_default();
            if state.running.unwrap_or(false) {
                return None;
            }
            Some(ExitFacts {
                exit_code: state.exit_code,
                oom_killed: state.oom_killed.unwrap_or(false),
                memory_limit: info.host_config.and_then(|h| super::limits::memory_limit_of(&h)),
            })
        }
        Err(DockerError::DockerResponseServerError { status_code: 404, .. }) => Some(ExitFacts::default()),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bollard::models::EventActor;

    fn event(typ: EventMessageTypeEnum, action: &str, id: Option<&str>) -> EventMessage {
        EventMessage {
            typ: Some(typ),
            action: Some(action.to_string()),
            actor: Some(EventActor { id: id.map(str::to_string), attributes: None }),
            ..Default::default()
        }
    }

    #[test]
    fn only_a_container_die_names_a_container() {
        let die = event(EventMessageTypeEnum::CONTAINER, "die", Some("abc"));
        assert_eq!(died_container(&die), Some("abc"));

        for (typ, action, id) in [
            (EventMessageTypeEnum::CONTAINER, "stop", Some("abc")),
            (EventMessageTypeEnum::CONTAINER, "start", Some("abc")),
            (EventMessageTypeEnum::CONTAINER, "exec_die", Some("abc")),
            (EventMessageTypeEnum::NETWORK, "die", Some("abc")),
            (EventMessageTypeEnum::CONTAINER, "die", None),
            (EventMessageTypeEnum::CONTAINER, "die", Some("")),
        ] {
            assert_eq!(died_container(&event(typ, action, id)), None, "{typ:?} {action} {id:?}");
        }
    }

    #[test]
    fn an_oom_event_carries_dockers_own_timestamp() {
        let stamped = |action, id, time, time_nano| EventMessage {
            time,
            time_nano,
            ..event(EventMessageTypeEnum::CONTAINER, action, id)
        };
        let oom = |at_ns| Some(ContainerEvent::OutOfMemory { id: "abc".into(), at_ns });
        assert_eq!(container_event(&stamped("oom", Some("abc"), Some(7), Some(7_000_000_123))), oom(7_000_000_123));
        assert_eq!(container_event(&stamped("oom", Some("abc"), Some(7), None)), oom(7_000_000_000));
        // Without a time a replay could not be told apart, so it is dropped.
        assert_eq!(container_event(&stamped("oom", Some("abc"), None, None)), None);
        assert_eq!(container_event(&stamped("oom", Some(""), Some(7), None)), None);
        assert_eq!(
            container_event(&stamped("die", Some("abc"), None, None)),
            Some(ContainerEvent::Died("abc".into()))
        );
        assert_eq!(container_event(&stamped("start", Some("abc"), Some(7), None)), None);
    }

    #[test]
    fn the_subscription_is_filtered_daemon_side() {
        let f = event_filter();
        assert_eq!(f.get("type"), Some(&vec!["container".to_string()]));
        assert_eq!(f.get("event"), Some(&vec!["die".to_string(), "oom".to_string()]));
        assert_eq!(f.len(), 2);
    }
}
