//! Memory and process limits of a project's Docker container.
//!
//! Without them a runaway in one project can take the whole machine's memory
//! or process table with it. The values live in Docker's `HostConfig`, which
//! `docker update` can change on an existing container, so they are **not**
//! part of `container_needs_recreation`: a recreation costs a `docker commit`,
//! a permanent image layer. They are set when a container is created and
//! reconciled by [`apply_before_start`] on every start, which is also how
//! containers that predate the feature get them.
//!
//! AWS workspaces never reach this module: only the Docker host's start path
//! and `create_container` call it, and ECS sizes its own tasks.

use bollard::container::UpdateContainerOptions;
use bollard::models::HostConfig;
use serde::Serialize;

use super::client::get_docker;
use crate::models::{Project, ResourceLimit};

const MIB: i64 = 1024 * 1024;

/// Smallest memory limit accepted. Docker's own minimum is 6 MB, in which
/// nothing here could even start; Claude Code alone needs a few hundred MiB.
pub const MIN_MEMORY_MIB: u32 = 512;
/// 16 TiB: past any real machine, and far from overflowing the byte count.
pub const MAX_MEMORY_MIB: u32 = 16 * 1024 * 1024;
/// The limit counts threads, and an idle container with one Claude session
/// already has dozens.
pub const MIN_PIDS: u32 = 256;
/// The kernel's own ceiling (`PID_MAX_LIMIT` on 64-bit).
pub const MAX_PIDS: u32 = 4_194_304;
/// Top of the agreed 4096-8192 range, because threads count: a parallel build
/// next to a browser on a many-core machine runs to thousands. Still a small
/// fraction of what one container could otherwise take.
pub const DEFAULT_PIDS: u32 = 8192;

/// "No memory limit" for a container that already has one. Docker cannot
/// remove a memory limit: an update to 0 means "leave it alone" and -1 is
/// refused. 1 PiB is unlimited in effect.
const NO_LIMIT_BYTES: i64 = 1 << 50;

/// What a container's memory should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryTarget {
    Bytes(i64),
    Unlimited,
    /// The default was asked for and Docker did not say how much memory it
    /// has: nothing sensible to set, so nothing is changed.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub memory: MemoryTarget,
    /// `None` is unlimited.
    pub pids: Option<i64>,
}

/// Half of the engine's memory in whole MiB. `None` when the engine did not
/// report a usable figure.
pub fn default_memory_mib(engine_bytes: Option<i64>) -> Option<u32> {
    let total = engine_bytes.filter(|b| *b > 0)?;
    let half = total / 2 / MIB;
    Some(half.clamp(MIN_MEMORY_MIB.into(), MAX_MEMORY_MIB.into()) as u32)
}

fn resolve_pids(limit: ResourceLimit) -> Option<i64> {
    match limit {
        ResourceLimit::Default => Some(DEFAULT_PIDS.into()),
        ResourceLimit::Custom(n) => Some(n.clamp(MIN_PIDS, MAX_PIDS).into()),
        ResourceLimit::Unlimited => None,
    }
}

/// The limits `project` asks for on an engine with `engine_bytes` of memory.
pub fn resolve(project: &Project, engine_bytes: Option<i64>) -> Limits {
    let memory = match project.memory_limit {
        ResourceLimit::Default => default_memory_mib(engine_bytes),
        // Saves are validated; the clamp covers a hand-edited projects.json.
        ResourceLimit::Custom(mib) => Some(mib.clamp(MIN_MEMORY_MIB, MAX_MEMORY_MIB)),
        ResourceLimit::Unlimited => {
            return Limits { memory: MemoryTarget::Unlimited, pids: resolve_pids(project.pids_limit) }
        }
    };
    Limits {
        memory: memory.map_or(MemoryTarget::Unknown, |mib| MemoryTarget::Bytes(i64::from(mib) * MIB)),
        pids: resolve_pids(project.pids_limit),
    }
}

/// `(Memory, MemorySwap, PidsLimit)` for a container being created.
///
/// `MemorySwap` is Docker's memory **plus** swap total, so equal to `Memory`
/// means no swap. Unset, Docker allows as much swap again as memory: a runaway
/// would push the machine into swap, slowing everything on it, before the limit
/// stopped it. Without swap it is stopped at the number the user chose.
pub fn for_create(limits: Limits) -> (Option<i64>, Option<i64>, Option<i64>) {
    let memory = match limits.memory {
        MemoryTarget::Bytes(b) => Some(b),
        MemoryTarget::Unlimited | MemoryTarget::Unknown => None,
    };
    (memory, memory, limits.pids)
}

/// The update that brings a container with `current` to `wanted`, or `None`
/// when it is there already.
pub fn plan_update(current: &HostConfig, wanted: Limits) -> Option<UpdateContainerOptions<String>> {
    let memory_now = current.memory.unwrap_or(0);
    let swap_now = current.memory_swap.unwrap_or(0);
    // Always sent as a pair: Docker refuses a memory limit above the stored
    // memory+swap total.
    let memory = match wanted.memory {
        MemoryTarget::Bytes(b) if (memory_now, swap_now) != (b, b) => Some((b, b)),
        MemoryTarget::Unlimited if memory_now != 0 && memory_now < NO_LIMIT_BYTES => {
            Some((NO_LIMIT_BYTES, -1))
        }
        _ => None,
    };
    // Docker reports "no limit" as absent, 0 or -1, depending on how it was set.
    let pids_now = current.pids_limit.filter(|n| *n > 0);
    let pids = (pids_now != wanted.pids).then(|| wanted.pids.unwrap_or(-1));
    if memory.is_none() && pids.is_none() {
        return None;
    }
    Some(UpdateContainerOptions {
        memory: memory.map(|m| m.0),
        memory_swap: memory.map(|m| m.1),
        pids_limit: pids,
        ..Default::default()
    })
}

/// The memory limit a container really has, for messages.
pub fn memory_limit_of(host: &HostConfig) -> Option<i64> {
    host.memory.filter(|b| *b > 0 && *b < NO_LIMIT_BYTES)
}

/// Refuse a limit that would leave the container unusable. Only a value this
/// save changes is judged, so stored data can never block an unrelated save.
pub fn validate_update(stored: &Project, incoming: &Project) -> Result<(), String> {
    if let ResourceLimit::Custom(mib) = incoming.memory_limit {
        if incoming.memory_limit != stored.memory_limit && !(MIN_MEMORY_MIB..=MAX_MEMORY_MIB).contains(&mib) {
            return Err(format!(
                "The memory limit must be between {MIN_MEMORY_MIB} MiB and {} GiB (got {mib} MiB).",
                MAX_MEMORY_MIB / 1024
            ));
        }
    }
    if let ResourceLimit::Custom(n) = incoming.pids_limit {
        if incoming.pids_limit != stored.pids_limit && !(MIN_PIDS..=MAX_PIDS).contains(&n) {
            return Err(format!(
                "The process limit must be between {MIN_PIDS} and {MAX_PIDS} (got {n})."
            ));
        }
    }
    Ok(())
}

/// What the Config tab shows next to "Default".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LimitDefaults {
    /// The Docker engine's memory; `None` when it could not be read.
    pub engine_memory_mib: Option<u32>,
    pub memory_mib: Option<u32>,
    pub pids: u32,
}

/// `MemTotal` as the engine reports it: on Docker Desktop that is the VM's
/// memory, which is what containers can actually use, not the machine's.
async fn engine_memory() -> Option<i64> {
    match get_docker().ok()?.info().await {
        Ok(info) => info.mem_total.filter(|b| *b > 0),
        Err(e) => {
            log::warn!("Could not read the Docker engine's memory: {e}");
            None
        }
    }
}

pub async fn defaults() -> LimitDefaults {
    let engine = engine_memory().await;
    LimitDefaults {
        engine_memory_mib: engine.map(|b| (b / MIB).min(u32::MAX.into()) as u32),
        memory_mib: default_memory_mib(engine),
        pids: DEFAULT_PIDS,
    }
}

/// [`resolve`] against the engine as it is now.
pub async fn for_project(project: &Project) -> Limits {
    let engine = match project.memory_limit {
        ResourceLimit::Default => engine_memory().await,
        _ => None,
    };
    resolve(project, engine)
}

/// Bring a stopped container to its project's limits. Called just before every
/// start, including the first (where it normally finds nothing to do, but
/// catches a daemon that accepted a limit and dropped it because its kernel
/// lacks the support).
///
/// Never fails the start: what could not be applied comes back as a warning
/// for the user.
pub async fn apply_before_start(container_id: &str, project: &Project) -> Option<String> {
    let wanted = for_project(project).await;
    let warning = apply(container_id, wanted).await.err().or_else(|| {
        (wanted.memory == MemoryTarget::Unknown).then(|| {
            "Docker did not report how much memory it has, so the default memory limit could not \
             be worked out. Set one in Config → Resource limits."
                .to_string()
        })
    });
    if let Some(w) = &warning {
        log::warn!("Project {}: container limits: {w}", project.id);
    }
    warning
}

async fn apply(container_id: &str, wanted: Limits) -> Result<(), String> {
    let failed = |e: String| format!("Its memory and process limits could not be applied: {e}");
    let docker = get_docker().map_err(failed)?;
    let inspect = || async {
        docker
            .inspect_container(container_id, None)
            .await
            .map_err(|e| failed(e.to_string()))
    };

    let info = inspect().await?;
    // Starting a running container is a no-op, and lowering its memory under
    // what it is using would kill work in progress. Its next real start does it.
    if info.state.and_then(|s| s.running).unwrap_or(false) {
        return Ok(());
    }
    let Some(update) = plan_update(&info.host_config.unwrap_or_default(), wanted) else {
        return Ok(());
    };
    log::info!(
        "Container {container_id}: setting memory {:?}, memory+swap {:?}, pids {:?}",
        update.memory,
        update.memory_swap,
        update.pids_limit
    );
    docker
        .update_container(container_id, update)
        .await
        .map_err(|e| failed(e.to_string()))?;

    // A daemon that cannot enforce a limit answers 200, with a warning bollard
    // drops, and stores the container without it. Swap is not checked: many
    // kernels lack swap accounting, and the memory limit holds without it.
    let after = inspect().await?.host_config.unwrap_or_default();
    let Some(left) = plan_update(&after, wanted) else { return Ok(()) };
    let missing: Vec<&str> = [
        (left.memory.is_some() && after.memory != left.memory).then_some("memory"),
        left.pids_limit.is_some().then_some("process"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!("Docker did not apply its {} limit; this engine may not support it.", missing.join(" and ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: i64 = 1024 * MIB;

    fn project(memory: ResourceLimit, pids: ResourceLimit) -> Project {
        let mut p = Project::new("demo".into(), Vec::new());
        p.memory_limit = memory;
        p.pids_limit = pids;
        p
    }

    fn host(memory: i64, swap: i64, pids: Option<i64>) -> HostConfig {
        HostConfig { memory: Some(memory), memory_swap: Some(swap), pids_limit: pids, ..Default::default() }
    }

    #[test]
    fn a_project_stored_before_the_limits_existed_gets_the_defaults() {
        let mut v = serde_json::to_value(project(ResourceLimit::Unlimited, ResourceLimit::Custom(9))).unwrap();
        assert_eq!(v["memory_limit"], serde_json::json!({ "mode": "unlimited" }));
        assert_eq!(v["pids_limit"], serde_json::json!({ "mode": "custom", "value": 9 }));
        v.as_object_mut().unwrap().remove("memory_limit");
        v.as_object_mut().unwrap().remove("pids_limit");
        let p: Project = serde_json::from_value(v).unwrap();
        assert_eq!((p.memory_limit, p.pids_limit), (ResourceLimit::Default, ResourceLimit::Default));
    }

    #[test]
    fn the_default_is_half_the_engines_memory_in_whole_mib() {
        assert_eq!(default_memory_mib(Some(64_880_717_824)), Some(30_937));
        assert_eq!(default_memory_mib(Some(8 * GIB)), Some(4096));
        // A tiny VM still gets a container that can run.
        assert_eq!(default_memory_mib(Some(700 * MIB)), Some(MIN_MEMORY_MIB));
        for unusable in [None, Some(0), Some(-1)] {
            assert_eq!(default_memory_mib(unusable), None, "{unusable:?}");
        }
        assert_eq!(default_memory_mib(Some(i64::MAX)), Some(MAX_MEMORY_MIB));
    }

    #[test]
    fn default_custom_and_unlimited_resolve_differently() {
        use ResourceLimit::*;
        let r = |m, p, e| resolve(&project(m, p), e);
        let engine = Some(16 * GIB);
        assert_eq!(
            r(Default, Default, engine),
            Limits { memory: MemoryTarget::Bytes(8 * GIB), pids: Some(DEFAULT_PIDS as i64) }
        );
        assert_eq!(
            r(Custom(2048), Custom(1000), engine),
            Limits { memory: MemoryTarget::Bytes(2 * GIB), pids: Some(1000) }
        );
        assert_eq!(r(Unlimited, Unlimited, engine), Limits { memory: MemoryTarget::Unlimited, pids: None });
        // Only the default needs the engine's figure.
        assert_eq!(r(Default, Default, None).memory, MemoryTarget::Unknown);
        assert_eq!(r(Custom(2048), Default, None).memory, MemoryTarget::Bytes(2 * GIB));
        assert_eq!(r(Unlimited, Default, Some(0)).memory, MemoryTarget::Unlimited);
        // A hand-edited projects.json cannot produce a container that won't start.
        assert_eq!(
            r(Custom(1), Custom(0), engine),
            Limits { memory: MemoryTarget::Bytes(512 * MIB), pids: Some(256) }
        );
    }

    #[test]
    fn a_new_container_gets_its_limit_with_no_swap_on_top() {
        let limits = |memory| Limits { memory, pids: Some(8192) };
        assert_eq!(for_create(limits(MemoryTarget::Bytes(GIB))), (Some(GIB), Some(GIB), Some(8192)));
        assert_eq!(for_create(limits(MemoryTarget::Unlimited)), (None, None, Some(8192)));
        assert_eq!(for_create(limits(MemoryTarget::Unknown)), (None, None, Some(8192)));
        assert_eq!(for_create(Limits { memory: MemoryTarget::Unlimited, pids: None }), (None, None, None));
    }

    #[test]
    fn a_container_already_at_its_limits_is_left_alone() {
        let set = Limits { memory: MemoryTarget::Bytes(GIB), pids: Some(100) };
        assert!(plan_update(&host(GIB, GIB, Some(100)), set).is_none());
        let off = Limits { memory: MemoryTarget::Unlimited, pids: None };
        // Never limited, limited then lifted, and Docker's spellings of "no pids limit".
        for current in [
            HostConfig::default(),
            host(0, 0, None),
            host(0, 0, Some(0)),
            host(0, 0, Some(-1)),
            host(NO_LIMIT_BYTES, -1, Some(0)),
        ] {
            assert!(plan_update(&current, off).is_none(), "{current:?}");
        }
        let unknown = Limits { memory: MemoryTarget::Unknown, pids: Some(100) };
        assert!(plan_update(&host(GIB, GIB, Some(100)), unknown).is_none());
        assert!(plan_update(&host(0, 0, Some(100)), unknown).is_none());
    }

    #[test]
    fn an_update_carries_memory_and_swap_together_and_only_what_changed() {
        let set = Limits { memory: MemoryTarget::Bytes(GIB), pids: Some(100) };
        let parts = |c: HostConfig, l| plan_update(&c, l).map(|u| (u.memory, u.memory_swap, u.pids_limit)).unwrap();
        // A container from before the feature.
        assert_eq!(parts(host(0, 0, None), set), (Some(GIB), Some(GIB), Some(100)));
        // Docker refuses memory above the old swap total unless both are sent.
        assert_eq!(parts(host(GIB / 2, GIB / 2, Some(100)), set), (Some(GIB), Some(GIB), None));
        // Right memory, but swap left at Docker's default of twice the memory.
        assert_eq!(parts(host(GIB, 2 * GIB, Some(100)), set), (Some(GIB), Some(GIB), None));
        assert_eq!(parts(host(GIB, GIB, Some(8192)), set), (None, None, Some(100)));
        // Turning limits off on a container that has them.
        let off = Limits { memory: MemoryTarget::Unlimited, pids: None };
        assert_eq!(parts(host(GIB, GIB, Some(100)), off), (Some(NO_LIMIT_BYTES), Some(-1), Some(-1)));
    }

    #[test]
    fn a_save_is_refused_only_for_an_unusable_value_it_introduces() {
        use ResourceLimit::*;
        let ok = project(Default, Default);
        for good in [
            project(Custom(MIN_MEMORY_MIB), Custom(MIN_PIDS)),
            project(Custom(MAX_MEMORY_MIB), Custom(MAX_PIDS)),
            project(Unlimited, Unlimited),
        ] {
            assert_eq!(validate_update(&ok, &good), Ok(()));
        }
        for (bad, word) in [
            (project(Custom(MIN_MEMORY_MIB - 1), Default), "memory"),
            (project(Custom(MAX_MEMORY_MIB + 1), Default), "memory"),
            (project(Default, Custom(MIN_PIDS - 1)), "process"),
            (project(Default, Custom(0)), "process"),
            (project(Default, Custom(MAX_PIDS + 1)), "process"),
        ] {
            let e = validate_update(&ok, &bad).unwrap_err();
            assert!(e.contains(word), "{e}");
            assert_eq!(validate_update(&bad, &bad), Ok(()), "already stored");
        }
    }

    /// The real daemon, on throwaway containers that never have more than
    /// 128 MiB until the "unlimited" steps, which only run `sleep`:
    /// `cargo test docker::limits -- --ignored`.
    #[tokio::test]
    #[ignore = "needs a Docker daemon and TRIPLEC_LIMITS_TEST_IMAGE (default alpine:3); creates and removes throwaway containers"]
    async fn docker_takes_the_limits_at_create_and_on_a_stopped_container() {
        use bollard::container::{Config, CreateContainerOptions, RemoveContainerOptions};

        async fn create(name: &str, limits: Limits) -> String {
            let (memory, memory_swap, pids_limit) = for_create(limits);
            let image = std::env::var("TRIPLEC_LIMITS_TEST_IMAGE").unwrap_or("alpine:3".into());
            let config = Config {
                image: Some(image),
                entrypoint: Some(vec!["sleep".to_string(), "120".to_string()]),
                host_config: Some(HostConfig { memory, memory_swap, pids_limit, init: Some(true), ..Default::default() }),
                ..Default::default()
            };
            let options = CreateContainerOptions { name: name.to_string(), ..Default::default() };
            get_docker().unwrap().create_container(Some(options), config).await.expect("create").id
        }
        async fn stored(id: &str) -> (Option<i64>, Option<i64>, Option<i64>) {
            let h = get_docker().unwrap().inspect_container(id, None).await.unwrap().host_config.unwrap();
            (h.memory, h.memory_swap, h.pids_limit)
        }
        /// memory.max, memory.swap.max and pids.max as the kernel has them.
        async fn enforced(id: &str) -> String {
            let target = crate::host::ContainerTarget::docker(id.to_string());
            let script = "cd /sys/fs/cgroup && echo $(cat memory.max memory.swap.max pids.max)";
            let cmd = vec!["sh".into(), "-c".into(), script.into()];
            let (out, code) = target.exec_oneshot_as("root", cmd, Vec::new()).await.expect("exec");
            assert_eq!(code, 0, "{out}");
            out.trim().to_string()
        }

        let name = format!("tc-limits-test-{}", uuid::Uuid::new_v4().simple());
        let small = Limits { memory: MemoryTarget::Bytes(64 * MIB), pids: Some(64) };
        let bigger = Limits { memory: MemoryTarget::Bytes(128 * MIB), pids: Some(100) };
        let off = Limits { memory: MemoryTarget::Unlimited, pids: None };
        let docker = get_docker().unwrap();
        let id = create(&name, small).await;
        let work = tokio::spawn({
            let id = id.clone();
            async move {
                assert_eq!(stored(&id).await, (Some(64 * MIB), Some(64 * MIB), Some(64)));
                apply(&id, small).await.expect("nothing to do");
                super::super::start_container(&id).await.unwrap();
                assert_eq!(enforced(&id).await, format!("{} 0 64", 64 * MIB));

                apply(&id, bigger).await.expect("a running container is skipped");
                assert_eq!(stored(&id).await, (Some(64 * MIB), Some(64 * MIB), Some(64)));

                for (limits, kernel) in [
                    (bigger, format!("{} 0 100", 128 * MIB)),
                    (off, format!("{NO_LIMIT_BYTES} max max")),
                    (small, format!("{} 0 64", 64 * MIB)),
                ] {
                    super::super::stop_container(&id).await.unwrap();
                    apply(&id, limits).await.expect("applied while stopped");
                    let settled = stored(&id).await;
                    apply(&id, limits).await.expect("idempotent");
                    assert_eq!(stored(&id).await, settled);
                    super::super::start_container(&id).await.unwrap();
                    assert_eq!(enforced(&id).await, kernel, "same container, new limits");
                }
            }
        });
        let outcome = work.await;
        let force = RemoveContainerOptions { force: true, ..Default::default() };
        docker.remove_container(&id, Some(force)).await.expect("clean up");
        outcome.expect("limits round trip");

        let gone = apply(&id, small).await.unwrap_err();
        assert!(gone.contains("could not be applied"), "{gone}");
    }
}
