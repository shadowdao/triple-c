import { useEffect } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useAppState } from "../store/appState";
import type { Project } from "../lib/types";

/** `container_watch.rs`'s `ContainerExited`. */
export interface ContainerExitedEvent {
  project: Project;
  /**
   * `exited`: it died while the app was running — sessions were just cut off.
   * `found_stopped`: found down on the app's first look this run (it stopped
   * while the app was closed, e.g. a host reboot); nothing was interrupted.
   */
  reason: "exited" | "found_stopped";
  /** Why it stopped. AWS: what ECS says. Docker: only when memory ran out. */
  stop?: StopNote | null;
}

/** `container_watch.rs`'s `OomNotice`: a process in a project's container was
 *  killed for lack of memory, and the container is still running. */
export interface OomNoticeEvent {
  project_id: string;
  /** The container's memory limit ("8 GiB"), or null when it has none. */
  limit: string | null;
}

/** One key for both, so a container that stops after all replaces its notice. */
const toastKey = (projectId: string) => `container-exited-${projectId}`;

/** `container_watch.rs`'s `StopNote`. */
export interface StopNote {
  /** `user`: someone stopped it (console, CLI, another machine) — no toast. */
  kind: "spot" | "idle" | "lifetime" | "failed" | "user" | "exited" | "oom" | "oom_earlier";
  /** For the two `oom` kinds: the container's memory limit ("8 GiB"), or null
   *  when it had none. */
  message: string | null;
}

/** The toast for an exit, or null for none. */
export function exitToast(
  name: string,
  reason: ContainerExitedEvent["reason"],
  stop: StopNote | null | undefined,
): { kind: "error" | "info"; message: string; detail?: string } | null {
  if (stop?.kind === "user") return null;
  if (stop?.kind === "failed") {
    return {
      kind: "error",
      message: `The AWS workspace for “${name}” failed to start`,
      detail: stop.message ?? undefined,
    };
  }
  // News even when found at startup: the container was killed, not shut down.
  // Worded as what Docker recorded, in order: a kill for memory, then the exit.
  // An earlier kill followed by a `docker kill` leaves the same record.
  if (stop?.kind === "oom") {
    return {
      kind: "error",
      message: `“${name}” stopped after running out of memory`,
      detail:
        "Linux killed a process in its container for lack of memory, and the container exited with code 137 (killed). " +
        (stop.message
          ? `Its memory limit is ${stop.message}; to give it more, change Config → Resource limits. `
          : "It had no memory limit, so the whole Docker engine was probably out of memory. ") +
        "Start the project again to reconnect.",
    };
  }
  if (reason !== "exited") return null;
  switch (stop?.kind) {
    case "spot":
      return {
        kind: "info",
        message: `“${name}” stopped: Spot interruption`,
        detail:
          "AWS reclaimed the Spot capacity it ran on. Start the project again to get a new workspace.",
      };
    case "idle":
      return {
        kind: "info",
        message: `“${name}” stopped after being idle`,
        detail: "Its AWS workspace stopped itself to save cost. Start the project again to continue.",
      };
    case "lifetime":
      return {
        kind: "info",
        message: `“${name}” stopped: the environment's maximum workspace lifetime was reached`,
        detail:
          "Its AWS environment caps how long a workspace runs. With the WIP push on, unsaved work " +
          "was pushed (best effort) to a triple-c/wip/ branch. Start the project again to continue.",
      };
    default:
      return {
        kind: "error",
        message: `The container for “${name}” stopped`,
        detail:
          "It exited without Triple-C stopping it — open sessions were disconnected. " +
          "Start the project again to reconnect." +
          (stop?.kind === "oom_earlier"
            ? " Earlier in this run a process in it was killed for lack of memory" +
              (stop.message ? ` (its limit is ${stop.message})` : "") +
              ", which may or may not be why it stopped."
            : stop?.message
              ? ` (${stop.message})`
              : ""),
      };
  }
}

/** The toast for a project that lost a process to memory and kept running.
 *  Docker does not say which process, so neither does this. */
export function oomToast(name: string, limit: string | null) {
  return {
    kind: "warning" as const,
    message: `“${name}”: a process was killed for running out of memory. The project is still running.`,
    detail: limit
      ? `Its memory limit is ${limit}. If the work needs more, stop the project and raise it in Config → Resource limits. ` +
        "More kills in the next few minutes are not announced separately."
      : "It has no memory limit, so the whole Docker engine was probably out of memory. " +
        "You can set one in Config → Resource limits while the project is stopped.",
  };
}

/**
 * App-wide: apply `project-container-exited` — `container_watch.rs` marking a
 * project Stopped because its container exited without the app asking. Before
 * it, the project kept reading Running, with every terminal dead, until the
 * app was restarted.
 */
export function useProjectStatusEvents() {
  useEffect(() => {
    let cancelled = false;
    const unlisten: UnlistenFn[] = [];
    const keep = (fn: UnlistenFn) => (cancelled ? fn() : void unlisten.push(fn));
    listen<ContainerExitedEvent>("project-container-exited", (event) => {
      const { project, reason, stop } = event.payload;
      const state = useAppState.getState();
      state.updateProjectInList(project);
      const toast = exitToast(project.name, reason, stop);
      if (!toast) return;
      state.pushToast({ ...toast, dedupeKey: toastKey(project.id) });
    })
      .then(keep)
      .catch((e) => console.error("Failed to listen for container exits:", e));
    listen<OomNoticeEvent>("project-oom-notice", (event) => {
      const { project_id, limit } = event.payload;
      const state = useAppState.getState();
      const project = state.projects.find((p) => p.id === project_id);
      if (!project) return;
      state.pushToast({ ...oomToast(project.name, limit), dedupeKey: toastKey(project_id) });
    })
      .then(keep)
      .catch((e) => console.error("Failed to listen for out-of-memory notices:", e));
    return () => {
      cancelled = true;
      unlisten.forEach((fn) => fn());
    };
  }, []);
}
