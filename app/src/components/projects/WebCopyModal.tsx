import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import * as commands from "../../lib/tauri-commands";
import type { WebCopyInventory, WebCopyNotes, WebCopyTo, WebCopyView } from "../../lib/types";
import type { WebCopy } from "../../hooks/useWebCopy";
import Button from "../ui/Button";
import Field, { monoInputClass } from "../ui/Field";
import Modal from "../ui/Modal";
import SegmentedControl from "../ui/SegmentedControl";
import WebCopyChoiceStep from "./WebCopyChoiceStep";
import WebCopyOutcomeStep from "./WebCopyOutcomeStep";
import { Behind, Foreign, Note } from "./WebCopyParts";
import { choiceOf, pickedAtFirst, whatIsMissing, type Picked } from "./webCopyChoice";
import { STOPPED_PROJECT, several, size, stageText, timeLeft } from "./webCopyText";

interface Props {
  project: { id: string; name: string };
  isRunning: boolean;
  copy: WebCopy;
  onClose: () => void;
}

/**
 * "Copy to Triple-C Web": what to copy, where to, a look at where it goes, the
 * way, and what came of it.
 *
 * Which of these is shown follows from where the copy is, which Rust knows; only
 * the first two are ours. **Closing is not cancelling**: the copy goes on, and the
 * bar in the project says so.
 *
 * The line with the code is in the state of this dialog until it was used, and
 * nowhere else.
 */
export default function WebCopyModal({ project, isRunning, copy, onClose }: Props) {
  const { view } = copy;
  const [there, setThere] = useState<WebCopyInventory | null>(null);
  const [picked, setPicked] = useState<Picked | null>(null);
  const [lookError, setLookError] = useState<string | null>(null);
  const [isAtLine, setIsAtLine] = useState(false);
  const [line, setLine] = useState("");
  const [notes, setNotes] = useState<WebCopyNotes>("beside");
  const [asksCancel, setAsksCancel] = useState(false);

  const refresh = useRef(copy.refresh);
  refresh.current = copy.refresh;
  const isNew = view.state === "none";
  const looks = useRef(0);
  const look = useCallback(async () => {
    const mine = ++looks.current;
    setLookError(null);
    setThere(null);
    try {
      const found = await commands.webCopyLook(project.id);
      if (mine !== looks.current) return;
      setThere(found);
      setPicked(pickedAtFirst(found));
    } catch (e) {
      if (mine !== looks.current) return;
      setLookError(String(e));
      // Perhaps because a copy is under way, and then that has to be shown.
      refresh.current();
    }
  }, [project.id]);
  // The dialog was closed while it signed in, and that goes on. To look now would be refused.
  const [isSigningIn, setIsSigningIn] = useState(copy.busy);
  useEffect(() => {
    if (!copy.busy) setIsSigningIn(false);
  }, [copy.busy]);
  useEffect(() => {
    if (!isNew || !isRunning || isSigningIn) return;
    setIsAtLine(false);
    void look();
    return () => {
      looks.current += 1;
      // Reading in the container need not go on for nobody.
      commands.webCopyStopLooking(project.id).catch(() => {});
    };
  }, [isNew, isRunning, isSigningIn, look, project.id]);

  // Another window, or an unlocked keychain, may have changed it since.
  useEffect(() => refresh.current(), []);

  // Another step: what was asked or went wrong in the last one is over.
  const { clearError } = copy;
  useEffect(() => {
    setAsksCancel(false);
    clearError();
  }, [view.state, isAtLine, clearError]);

  // The control that had the focus is gone with its step.
  const top = useRef<HTMLDivElement>(null);
  const step = isNew && isAtLine ? "line" : view.state;
  const lastStep = useRef(step);
  useEffect(() => {
    if (lastStep.current === step) return;
    lastStep.current = step;
    if (step !== "line") top.current?.focus();
  }, [step]);

  // It was cancelled or put away: there is nothing more to see.
  const wasThere = useRef(false);
  const beginsAnew = useRef(false);
  useEffect(() => {
    if (view.state !== "none") {
      wasThere.current = true;
    } else if (wasThere.current) {
      wasThere.current = false;
      if (beginsAnew.current) beginsAnew.current = false;
      else onClose();
    }
  }, [view.state, onClose]);
  const beginAnew = async () => {
    beginsAnew.current = true;
    if (!(await copy.cancel())) beginsAnew.current = false;
  };

  const close = () => {
    // Whoever has seen what came of it is done with it.
    if (view.state === "done") void copy.forget();
    onClose();
  };

  const signIn = async () => {
    if (!there || !picked || copy.busy || !line.trim()) return;
    if (await copy.signIn(line, choiceOf(there, picked))) setLine("");
  };

  const cancel = asksCancel ? (
    <>
      <span className="mr-auto text-xs text-[var(--text-secondary)]">
        Cancel it? What has arrived is removed there.
      </span>
      <Button
        size="md"
        variant="ghost"
        // One of its own, not the button that was in this place: only that takes the focus.
        key="no"
        autoFocus
        disabled={copy.busy}
        onClick={() => {
          setAsksCancel(false);
          top.current?.focus();
        }}
      >
        No
      </Button>
      <Button
        size="md"
        variant="danger"
        disabled={copy.busy}
        onClick={() => {
          // An earlier "Begin anew" may not have reached the service.
          beginsAnew.current = false;
          void copy.cancel();
        }}
      >
        Yes, cancel the copy
      </Button>
    </>
  ) : null;
  const askCancel = (
    <Button size="md" variant="danger" disabled={copy.busy} onClick={() => setAsksCancel(true)}>
      Cancel the copy
    </Button>
  );

  let body: ReactNode;
  let footer: ReactNode;
  switch (view.state) {
    case "none":
      if (!isRunning) {
        body = <p className="text-[13px] text-[var(--text-primary)]">{STOPPED_PROJECT}</p>;
        footer = (
          <Button size="md" variant="ghost" onClick={close}>
            Close
          </Button>
        );
      } else if (!there || !picked) {
        body = lookError ? (
          <Note tone="error">
            <p role="alert">{lookError}</p>
          </Note>
        ) : (
          <p role="status" className="text-[13px] text-[var(--text-secondary)]">
            {isSigningIn ? "Signing in…" : "Looking through the project…"}
          </p>
        );
        footer = (
          <>
            <Button size="md" variant="ghost" onClick={close}>
              Close
            </Button>
            {lookError && (
              <Button size="md" onClick={() => void look()}>
                Try again
              </Button>
            )}
          </>
        );
      } else if (!isAtLine) {
        const missing = whatIsMissing(there, choiceOf(there, picked));
        body = <WebCopyChoiceStep there={there} picked={picked} onChange={setPicked} />;
        footer = (
          <>
            {missing && (
              <span className="mr-auto text-xs text-[var(--text-secondary)]">{missing}</span>
            )}
            <Button size="md" variant="ghost" onClick={close}>
              Close
            </Button>
            <Button
              size="md"
              variant="primary"
              unavailable={missing !== null}
              unavailableReason={missing ?? ""}
              onClick={() => setIsAtLine(true)}
            >
              Next
            </Button>
          </>
        );
      } else {
        body = (
          <form
            className="space-y-3"
            onSubmit={(e) => {
              e.preventDefault();
              void signIn();
            }}
          >
            <p className="text-[13px] text-[var(--text-secondary)]">
              In Triple-C Web, open the page of the system that it should go to, or make a new one.
              Press <strong>Copy a project here…</strong> and <strong>Copy the line</strong> there,
              and paste it here. The code in it is good for 10 minutes, once.
            </p>
            <Field label="Address and code">
              {(id) => (
                <input
                  id={id}
                  autoFocus
                  type="text"
                  value={line}
                  onChange={(e) => setLine(e.target.value)}
                  // Not disabled: that would take the focus out of the dialog.
                  readOnly={copy.busy}
                  autoComplete="off"
                  autoCorrect="off"
                  autoCapitalize="off"
                  spellCheck={false}
                  maxLength={2000}
                  placeholder="https://…/move#…"
                  className={monoInputClass}
                  aria-invalid={copy.error !== null}
                />
              )}
            </Field>
            {copy.busy && (
              <p role="status" className="text-[13px] text-[var(--text-secondary)]">
                Looking through the project once more, and signing in…
              </p>
            )}
          </form>
        );
        footer = (
          <>
            <Button size="md" variant="ghost" disabled={copy.busy} onClick={() => setIsAtLine(false)}>
              Back
            </Button>
            <Button
              size="md"
              variant="primary"
              unavailable={copy.busy || !line.trim()}
              unavailableReason={copy.busy ? "It is signing in." : "Paste the line first."}
              onClick={() => void signIn()}
            >
              Sign in
            </Button>
          </>
        );
      }
      break;
    case "signed-in": {
      const isTooFull = view.free !== null && view.free < view.needed;
      body = <CheckStep view={view} notes={notes} onNotes={setNotes} isTooFull={isTooFull} />;
      footer = cancel ?? (
        <>
          {askCancel}
          {(view.free === null || isTooFull) && (
            <Button size="md" disabled={copy.busy} onClick={() => void copy.askRoom()}>
              Look again
            </Button>
          )}
          <Button
            size="md"
            variant="primary"
            disabled={copy.busy}
            onClick={() => void copy.start(notes)}
          >
            Start
          </Button>
        </>
      );
      break;
    }
    case "going":
      body = <OnItsWay view={view} />;
      footer = cancel ?? (
        <>
          {askCancel}
          <Button size="md" variant="ghost" onClick={close}>
            Hide
          </Button>
        </>
      );
      break;
    case "stopped":
      body = (
        <div className="space-y-3">
          {view.to && <Where to={view.to} />}
          <Note tone="error">
            <p role="alert">{view.problem.text}</p>
            {view.problem.said && (
              <p className="text-xs text-[var(--text-secondary)]">
                The system says: <Foreign mono>{view.problem.said}</Foreign>
              </p>
            )}
            {view.missing && (
              <Behind
                files={view.missing.names}
                more={view.missing.files - view.missing.names.length}
              />
            )}
          </Note>
          {view.missing && (
            <p className="text-[13px] text-[var(--text-secondary)]">
              You can copy the rest, or cancel this copy and begin anew with a new code.
            </p>
          )}
        </div>
      );
      footer = cancel ?? (
        <>
          {view.can_cancel && askCancel}
          {view.missing && (
            <Button size="md" disabled={copy.busy} onClick={() => void beginAnew()}>
              Begin anew
            </Button>
          )}
          {view.can_forget && (
            <Button size="md" disabled={copy.busy} onClick={() => void copy.forget()}>
              Put it away
            </Button>
          )}
          <Button size="md" variant="ghost" onClick={close}>
            Close
          </Button>
          {view.can_continue && (
            <Button
              size="md"
              variant="primary"
              disabled={copy.busy}
              onClick={() => void copy.resume(view.missing?.files)}
            >
              {view.missing ? "Copy the rest" : "Continue"}
            </Button>
          )}
        </>
      );
      break;
    case "done":
      body = <WebCopyOutcomeStep to={view.to} outcome={view.outcome} isUnseen={view.is_unseen} />;
      footer = (
        <>
          <Button size="md" variant="ghost" onClick={close}>
            Close
          </Button>
          <Button size="md" variant="primary" disabled={copy.busy} onClick={() => void copy.open()}>
            Open in Triple-C Web
          </Button>
        </>
      );
  }

  return (
    <Modal
      title={`Copy to Triple-C Web — ${project.name}`}
      onClose={close}
      widthClassName="w-[36rem]"
      footer={footer}
    >
      <div ref={top} tabIndex={-1} className="space-y-3 outline-none">
        {body}
        {copy.error && (
          <Note tone="error">
            <p role="alert">{copy.error}</p>
          </Note>
        )}
      </div>
    </Modal>
  );
}

function Where({ to }: { to: WebCopyTo }) {
  return (
    <p className="text-[13px] text-[var(--text-primary)]">
      To{" "}
      <strong>
        <Foreign>{to.host}</Foreign>
      </strong>
      {to.account && (
        <>
          , signed in as{" "}
          <strong>
            <Foreign>{to.account}</Foreign>
          </strong>
        </>
      )}
      , into the system{" "}
      <strong>
        <Foreign>{to.system}</Foreign>
      </strong>
      .
    </p>
  );
}

function CheckStep({
  view,
  notes,
  onNotes,
  isTooFull,
}: {
  view: Extract<WebCopyView, { state: "signed-in" }>;
  notes: WebCopyNotes;
  onNotes: (notes: WebCopyNotes) => void;
  isTooFull: boolean;
}) {
  return (
    <div className="space-y-3 text-[13px] text-[var(--text-secondary)]">
      <Where to={view.to} />
      <p>
        Only go on if this is your own account, and an address that you know: whoever runs that
        service can read what you copy. Nothing was sent yet.
      </p>
      {view.conversations !== null && view.conversations > 0 && (
        <p>
          There {view.conversations === 1 ? "is" : "are"}{" "}
          {several(view.conversations, "conversation", "conversations")} in this system already.
          {view.conversations === 1 ? " It stays as it is." : " They stay as they are."}
        </p>
      )}
      {view.has_memory && (
        <div className="space-y-1.5">
          <p>If Claude has notes in this system already, they stay, and those of this project:</p>
          <SegmentedControl<WebCopyNotes>
            label="Notes of this project"
            value={notes}
            onChange={onNotes}
            segments={[
              { value: "beside", label: "Are put beside them" },
              { value: "leave", label: "Are left out" },
            ]}
          />
          {notes === "beside" && (
            <p className="text-xs">
              One line in the list of notes there tells Claude where they are.
            </p>
          )}
        </div>
      )}
      {view.trouble && (
        <Note>
          <p role="status">
            {view.trouble.text} You can start all the same. How much room there is could not be seen
            yet.
          </p>
        </Note>
      )}
      {view.free !== null &&
        (isTooFull ? (
          <Note>
            <p role="status">
              There is not enough room: {size(view.needed)} are needed, and {size(view.free)} are
              free. Make some in the system, then look again.
            </p>
          </Note>
        ) : (
          <p>
            {size(view.free)} are free there, and {size(view.needed)} are needed on the way. What
            stays takes less.
          </p>
        ))}
      <p>
        Your project on this computer stays as it is. End what Claude still does in it first, or the
        copy has it only up to then.
      </p>
    </div>
  );
}

function OnItsWay({ view }: { view: Extract<WebCopyView, { state: "going" }> }) {
  const { to, progress } = view;
  const share = progress.all > 0 ? Math.min(progress.done / progress.all, 1) : 0;
  const isWaiting = progress.waiting !== null;
  return (
    <div className="space-y-3 text-[13px] text-[var(--text-secondary)]">
      <Where to={to} />
      <div
        role="progressbar"
        aria-label="Copied"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.floor(share * 100)}
        className="h-2 rounded-full overflow-hidden bg-[var(--bg-tertiary)]"
      >
        <div
          className={`h-full ${isWaiting ? "bg-[var(--warning)]" : "bg-[var(--accent)]"}`}
          style={{ width: `${share * 100}%` }}
        />
      </div>
      <p>
        {size(progress.done)} of {size(progress.all)}
        {!isWaiting && progress.seconds_left !== null && `, ${timeLeft(progress.seconds_left)} left`}
      </p>
      {/* Only this is read out: the numbers change all the time. */}
      <div role="status">
        {progress.waiting ? (
          <Note>
            <p>{progress.waiting.text}</p>
          </Note>
        ) : (
          <p>{stageText(progress)}</p>
        )}
      </div>
      <p>
        You can hide this and go on working, but keep Triple-C open and the project running. After a
        break it can be continued.
      </p>
    </div>
  );
}
