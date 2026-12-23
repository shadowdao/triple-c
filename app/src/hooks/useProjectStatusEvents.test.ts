import { describe, it, expect, vi, beforeEach } from "vitest";
import { renderHook } from "@testing-library/react";
import { useAppState } from "../store/appState";
import type { Project } from "../lib/types";

let handler: ((e: { payload: unknown }) => void) | null = null;
let oomHandler: ((e: { payload: unknown }) => void) | null = null;
const unlisten = vi.fn();
const listen = vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
  if (name === "project-container-exited") handler = cb;
  if (name === "project-oom-notice") oomHandler = cb;
  return unlisten;
});
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, cb: (e: { payload: unknown }) => void) => listen(name, cb),
}));

import { useProjectStatusEvents } from "./useProjectStatusEvents";

const project = (over: Partial<Project>): Project =>
  ({ id: "p1", name: "demo", status: "running", container_id: "c1", ...over }) as Project;

describe("useProjectStatusEvents", () => {
  beforeEach(() => {
    handler = null;
    oomHandler = null;
    unlisten.mockClear();
    listen.mockClear();
    useAppState.setState({ projects: [project({}), project({ id: "p2", name: "other" })], toasts: [] });
  });

  it("applies a live exit and says why the sessions just died", async () => {
    renderHook(() => useProjectStatusEvents());
    await vi.waitFor(() => expect(handler).not.toBeNull());

    handler!({ payload: { project: project({ status: "stopped" }), reason: "exited" } });

    const { projects, toasts } = useAppState.getState();
    expect(projects.find((p) => p.id === "p1")?.status).toBe("stopped");
    expect(projects.find((p) => p.id === "p2")?.status).toBe("running");
    expect(toasts).toHaveLength(1);
    expect(toasts[0].kind).toBe("error");
    expect(toasts[0].message).toContain("demo");
    expect(toasts[0].dedupeKey).toBe("container-exited-p1");
  });

  it("applies a container found already stopped at startup silently", async () => {
    // After a host reboot every project's container is down before the app
    // opens; nothing was interrupted this run, so nothing to alarm anyone about.
    renderHook(() => useProjectStatusEvents());
    await vi.waitFor(() => expect(handler).not.toBeNull());

    handler!({ payload: { project: project({ status: "stopped" }), reason: "found_stopped" } });

    const { projects, toasts } = useAppState.getState();
    expect(projects.find((p) => p.id === "p1")?.status).toBe("stopped");
    expect(toasts).toHaveLength(0);
  });

  it("says why an AWS task stopped, and keeps a user's stop quiet", async () => {
    renderHook(() => useProjectStatusEvents());
    await vi.waitFor(() => expect(handler).not.toBeNull());
    const fire = (stop: unknown, reason = "exited") => {
      useAppState.setState({ toasts: [] });
      handler!({ payload: { project: project({ status: "stopped" }), reason, stop } });
      return useAppState.getState().toasts;
    };

    let t = fire({ kind: "spot", message: "Spot interruption" });
    expect(t[0].kind).toBe("info");
    expect(t[0].message).toContain("Spot interruption");

    t = fire({ kind: "idle", message: null });
    expect(t[0].kind).toBe("info");
    expect(t[0].message).toContain("idle");

    t = fire({ kind: "lifetime", message: null });
    expect(t[0].kind).toBe("info");
    expect(t[0].message).toContain("maximum workspace lifetime was reached");

    expect(fire({ kind: "user", message: null })).toHaveLength(0);

    // A task that never started is news even when found at startup.
    t = fire({ kind: "failed", message: "CannotPullContainerError: denied" }, "found_stopped");
    expect(t[0].kind).toBe("error");
    expect(t[0].detail).toContain("CannotPullContainerError");

    t = fire({ kind: "exited", message: "OutOfMemoryError" });
    expect(t[0].kind).toBe("error");
    expect(t[0].detail).toContain("OutOfMemoryError");
  });

  it("says a container ran out of memory only as firmly as Docker's record allows", async () => {
    renderHook(() => useProjectStatusEvents());
    await vi.waitFor(() => expect(handler).not.toBeNull());
    const fire = (stop: unknown, reason = "exited") => {
      useAppState.setState({ toasts: [] });
      handler!({ payload: { project: project({ status: "stopped" }), reason, stop } });
      return useAppState.getState().toasts;
    };

    let t = fire({ kind: "oom", message: "8 GiB" });
    expect(t[0].kind).toBe("error");
    expect(t[0].message).toContain("stopped after running out of memory");
    expect(t[0].detail).toContain("limit is 8 GiB");
    expect(t[0].detail).toContain("Resource limits");

    t = fire({ kind: "oom", message: null });
    expect(t[0].detail).toContain("no memory limit");

    // Killed while the app was closed: nobody has been told yet.
    expect(fire({ kind: "oom", message: "8 GiB" }, "found_stopped")).toHaveLength(1);

    // A child was killed some time before the container ended another way.
    t = fire({ kind: "oom_earlier", message: "8 GiB" });
    expect(t[0].message).not.toContain("memory");
    expect(t[0].detail).toContain("may or may not be why");
    expect(fire({ kind: "oom_earlier", message: "8 GiB" }, "found_stopped")).toHaveLength(0);
  });

  it("says a process was killed while the project keeps running", async () => {
    renderHook(() => useProjectStatusEvents());
    await vi.waitFor(() => expect(oomHandler).not.toBeNull());

    oomHandler!({ payload: { project_id: "p1", limit: "8 GiB" } });
    let { projects, toasts } = useAppState.getState();
    expect(projects.find((p) => p.id === "p1")?.status).toBe("running");
    expect(toasts).toHaveLength(1);
    expect(toasts[0].kind).toBe("warning");
    expect(toasts[0].message).toBe(
      "“demo”: a process was killed for running out of memory. The project is still running.",
    );
    expect(toasts[0].detail).toContain("limit is 8 GiB");
    expect(toasts[0].detail).toContain("Config → Resource limits");

    oomHandler!({ payload: { project_id: "p1", limit: null } });
    ({ toasts } = useAppState.getState());
    expect(toasts).toHaveLength(1);
    expect(toasts[0].detail).toContain("no memory limit");

    oomHandler!({ payload: { project_id: "gone", limit: null } });
    expect(useAppState.getState().toasts).toHaveLength(1);
  });

  it("leaves only the exit message when the container stops after all", async () => {
    renderHook(() => useProjectStatusEvents());
    await vi.waitFor(() => expect(oomHandler).not.toBeNull());
    oomHandler!({ payload: { project_id: "p1", limit: "8 GiB" } });
    handler!({
      payload: {
        project: project({ status: "stopped" }),
        reason: "exited",
        stop: { kind: "oom", message: "8 GiB" },
      },
    });
    const { toasts } = useAppState.getState();
    expect(toasts).toHaveLength(1);
    expect(toasts[0].message).toContain("stopped after running out of memory");
  });

  it("stops listening on unmount", async () => {
    const { unmount } = renderHook(() => useProjectStatusEvents());
    await vi.waitFor(() => expect(handler).not.toBeNull());
    unmount();
    expect(unlisten).toHaveBeenCalledTimes(2);
  });

  it("survives listen() rejecting (no unhandled rejection)", async () => {
    const err = vi.spyOn(console, "error").mockImplementation(() => {});
    listen.mockImplementationOnce(async () => {
      throw new Error("no IPC");
    });
    const { unmount } = renderHook(() => useProjectStatusEvents());
    await vi.waitFor(() => expect(err).toHaveBeenCalled());
    unmount();
    err.mockRestore();
  });
});
