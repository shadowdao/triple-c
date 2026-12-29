import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, renderHook, waitFor } from "@testing-library/react";
import { useWebCopy, WEB_COPY_CHANGED } from "./useWebCopy";
import type { WebCopyView } from "../lib/types";

type Handler = (event: { payload: { project_id: string; view: WebCopyView } }) => void;
const { state, cancel, start, heard } = vi.hoisted(() => ({
  state: vi.fn(),
  cancel: vi.fn(),
  start: vi.fn(),
  heard: { handler: undefined as unknown, stopped: 0 },
}));
vi.mock("../lib/tauri-commands", () => ({
  webCopyState: state,
  webCopyCancel: cancel,
  webCopyStart: start,
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, handler: unknown) => {
    expect(name).toBe(WEB_COPY_CHANGED);
    heard.handler = handler;
    return () => (heard.stopped += 1);
  }),
}));

const to = { host: "web.example.com", system: "garden", account: "ann" };
const going = (done: number): WebCopyView => ({
  state: "going",
  to,
  progress: { stage: "sending", done, all: 9, seconds_left: null, waiting: null },
  can_cancel: true,
});
const say = (view: WebCopyView, project_id = "p1") =>
  act(async () => (heard.handler as Handler)({ payload: { project_id, view } }));

beforeEach(() => {
  vi.clearAllMocks();
  heard.handler = undefined;
  heard.stopped = 0;
  state.mockResolvedValue({ state: "none" });
});

describe("useWebCopy", () => {
  it("finds a copy that is under way, and follows it", async () => {
    state.mockResolvedValue(going(1));
    const { result, unmount } = renderHook(() => useWebCopy("p1"));
    await waitFor(() => expect(result.current.view).toEqual(going(1)));
    await say(going(5));
    expect(result.current.view).toEqual(going(5));
    // One of another project.
    await say({ state: "none" }, "p2");
    expect(result.current.view).toEqual(going(5));
    unmount();
    expect(heard.stopped).toBe(1);
  });

  it("does not go back to an answer that an event has overtaken", async () => {
    let answer: (view: WebCopyView) => void = () => {};
    state.mockReturnValue(new Promise((done) => (answer = done)));
    const { result } = renderHook(() => useWebCopy("p1"));
    await waitFor(() => expect(state).toHaveBeenCalled());
    await say(going(5));
    await act(async () => answer(going(1)));
    expect(result.current.view).toEqual(going(5));

    start.mockImplementation(async () => {
      (heard.handler as Handler)({ payload: { project_id: "p1", view: going(7) } });
      return going(0);
    });
    await act(async () => void (await result.current.start("beside")));
    expect(result.current.view).toEqual(going(7));
  });

  it("looks again while another window copies the project", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const problem = { code: "elsewhere", text: "Another window." };
      const can = { can_continue: false, can_cancel: false, can_forget: false };
      state.mockResolvedValue({ state: "stopped", to: null, problem, ...can });
      const { result } = renderHook(() => useWebCopy("p1"));
      await waitFor(() => expect(result.current.view.state).toBe("stopped"));
      state.mockResolvedValue({ state: "none" });
      await act(async () => void (await vi.advanceTimersByTimeAsync(5_000)));
      expect(result.current.view).toEqual({ state: "none" });
      const asked = state.mock.calls.length;
      await act(async () => void (await vi.advanceTimersByTimeAsync(20_000)));
      expect(state).toHaveBeenCalledTimes(asked);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the reason when a command is refused", async () => {
    cancel.mockRejectedValue("The keychain did not open.");
    const { result } = renderHook(() => useWebCopy("p1"));
    await waitFor(() => expect(state).toHaveBeenCalled());
    await act(async () => expect(await result.current.cancel()).toBe(false));
    expect(result.current.error).toBe("The keychain did not open.");
    expect(result.current.busy).toBe(false);
    act(() => result.current.clearError());
    expect(result.current.error).toBeNull();
  });
});
