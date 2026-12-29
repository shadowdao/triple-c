import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import * as commands from "../lib/tauri-commands";
import type { WebCopyChoice, WebCopyNotes, WebCopyView } from "../lib/types";

/** `CHANGED` in `commands/move_commands.rs`. */
export const WEB_COPY_CHANGED = "web-copy-changed";

const NONE: WebCopyView = { state: "none" };

export interface WebCopy {
  view: WebCopyView;
  /** A command is under way. */
  busy: boolean;
  /** Why the last command did not do it, in our own words. */
  error: string | null;
  clearError: () => void;
  signIn: (line: string, choice: WebCopyChoice) => Promise<boolean>;
  askRoom: () => Promise<boolean>;
  start: (notes: WebCopyNotes) => Promise<boolean>;
  resume: () => Promise<boolean>;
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

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    setView(NONE);
    setError(null);
    const show = async () => {
      const before = events.current;
      const now = await commands.webCopyState(projectId);
      if (!cancelled && before === events.current && now) setView(now);
    };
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
      .then(show)
      // A project that is just being removed has none.
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [projectId]);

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
    clearError: useCallback(() => setError(null), []),
    signIn: useCallback(
      (line, choice) => run(() => commands.webCopySignIn(projectId, line, choice)),
      [run, projectId],
    ),
    askRoom: useCallback(() => run(() => commands.webCopyAskRoom(projectId)), [run, projectId]),
    start: useCallback(
      (notes) => run(() => commands.webCopyStart(projectId, notes)),
      [run, projectId],
    ),
    resume: useCallback(() => run(() => commands.webCopyContinue(projectId)), [run, projectId]),
    cancel: useCallback(() => run(() => commands.webCopyCancel(projectId)), [run, projectId]),
    forget: useCallback(() => run(() => commands.webCopyForget(projectId)), [run, projectId]),
    open: useCallback(() => run(() => commands.webCopyOpen(projectId)), [run, projectId]),
  };
}
