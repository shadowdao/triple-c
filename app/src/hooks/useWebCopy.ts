import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import * as commands from "../lib/tauri-commands";
import type { WebCopyChoice, WebCopyFolderChoice, WebCopyNotes, WebCopyView } from "../lib/types";

/** `CHANGED` in `commands/move_commands.rs`. */
export const WEB_COPY_CHANGED = "web-copy-changed";

const NONE: WebCopyView = { state: "none" };

/** Another window of the app copies the project, and sends no events here. */
const isElsewhere = (view: WebCopyView) =>
  view.state === "stopped" && view.problem.code === "elsewhere";
const LOOK_EVERY = 5_000;
/** So long without a new step of the system, and it does not only take long. */
export const STANDS_STILL = 60 * 60 * 1000;

export interface WebCopy {
  view: WebCopyView;
  /** A command is under way. */
  busy: boolean;
  /** Why the last command did not do it, in our own words. */
  error: string | null;
  clearError: () => void;
  /** Asks where it is once more: another window may have gone on with it. */
  refresh: () => void;
  /** The system puts everything into its place, and has said nothing new for about an hour. */
  standsStill: boolean;
  signIn: (
    line: string,
    choice: WebCopyChoice,
    files?: WebCopyFolderChoice | null,
  ) => Promise<boolean>;
  /** The service cannot take files: only the rest goes. */
  withoutFiles: () => Promise<boolean>;
  askRoom: () => Promise<boolean>;
  start: (notes: WebCopyNotes) => Promise<boolean>;
  resume: (without?: number) => Promise<boolean>;
  cancel: () => Promise<boolean>;
  forget: () => Promise<boolean>;
  open: () => Promise<boolean>;
}

/**
 * The copy of one project to Triple-C Web.
 *
 * The copy itself runs in Rust and goes on without any page: this only shows
 * where it is. It lives in `ProjectHome`, above the dialog, so that the bar
 * there still says what goes on once the dialog is closed.
 */
export function useWebCopy(projectId: string): WebCopy {
  const [view, setView] = useState<WebCopyView>(NONE);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // An answer may be older than an event that overtook it.
  const events = useRef(0);
  const project = useRef(projectId);
  project.current = projectId;
  const show = useCallback(async () => {
    const before = events.current;
    const now = await commands.webCopyState(projectId);
    if (project.current === projectId && before === events.current && now) setView(now);
  }, [projectId]);
  // A project that is just being removed has none.
  const refresh = useCallback(() => void show().catch(() => {}), [show]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    setView(NONE);
    setError(null);
    listen<{ project_id: string; view: WebCopyView }>(WEB_COPY_CHANGED, ({ payload }) => {
      if (cancelled || payload.project_id !== projectId) return;
      events.current += 1;
      setView(payload.view);
    })
      .then((stop) => {
        if (cancelled) stop();
        else unlisten = stop;
      })
      .catch(() => {})
      // Only once nothing can be missed any more.
      .then(() => !cancelled && refresh());
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [projectId, refresh]);

  const waits = isElsewhere(view);
  useEffect(() => {
    if (!waits) return;
    const timer = setInterval(refresh, LOOK_EVERY);
    return () => clearInterval(timer);
  }, [waits, refresh]);

  // Here and not in the dialog, which may be closed for hours. It begins anew with the app.
  const steps = view.state === "going" ? view.progress.steps : undefined;
  const [standsStill, setStandsStill] = useState(false);
  useEffect(() => {
    setStandsStill(false);
    if (steps === undefined) return;
    const timer = setTimeout(() => setStandsStill(true), STANDS_STILL);
    return () => clearTimeout(timer);
  }, [steps, projectId]);

  const run = useCallback(async (command: () => Promise<WebCopyView | void>) => {
    setBusy(true);
    setError(null);
    const before = events.current;
    try {
      const now = await command();
      if (now && before === events.current) setView(now);
      return true;
    } catch (e) {
      setError(String(e));
      return false;
    } finally {
      setBusy(false);
    }
  }, []);

  return {
    view,
    busy,
    error,
    refresh,
    standsStill,
    clearError: useCallback(() => setError(null), []),
    signIn: useCallback(
      (line, choice, files = null) =>
        run(() => commands.webCopySignIn(projectId, line, choice, files)),
      [run, projectId],
    ),
    withoutFiles: useCallback(
      () => run(() => commands.webCopyWithoutFiles(projectId)),
      [run, projectId],
    ),
    askRoom: useCallback(() => run(() => commands.webCopyAskRoom(projectId)), [run, projectId]),
    start: useCallback(
      (notes) => run(() => commands.webCopyStart(projectId, notes)),
      [run, projectId],
    ),
    resume: useCallback(
      (without) => run(() => commands.webCopyContinue(projectId, without ?? null)),
      [run, projectId],
    ),
    cancel: useCallback(() => run(() => commands.webCopyCancel(projectId)), [run, projectId]),
    forget: useCallback(() => run(() => commands.webCopyForget(projectId)), [run, projectId]),
    open: useCallback(() => run(() => commands.webCopyOpen(projectId)), [run, projectId]),
  };
}
