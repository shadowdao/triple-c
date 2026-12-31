import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import * as commands from "../../lib/tauri-commands";
import type {
  WebCopyChecked,
  WebCopyFolderChoice,
  WebCopyFolders,
  WebCopyInventory,
  WebCopyNotes,
  WebCopyOfFiles,
  WebCopyRuns,
  WebCopyTo,
  WebCopyView,
} from "../../lib/types";
import type { WebCopy } from "../../hooks/useWebCopy";
import Button from "../ui/Button";
import Field, { monoInputClass } from "../ui/Field";
import Modal from "../ui/Modal";
import SegmentedControl from "../ui/SegmentedControl";
import WebCopyChoiceStep from "./WebCopyChoiceStep";
import WebCopyFilesStep from "./WebCopyFilesStep";
import WebCopyOutcomeStep from "./WebCopyOutcomeStep";
import { Behind, Foreign, Here, Note, Tick } from "./WebCopyParts";
import WebCopyRunsStep from "./WebCopyRunsStep";
import { choiceOf, hasSomething, pickedAtFirst, whatIsMissing, type Picked } from "./webCopyChoice";
import {
  bytesOf,
  filesChoiceOf,
  isEmptyChoice,
  isSameChoice,
  pickedFilesAtFirst,
  withoutHistory,
  type PickedFiles,
} from "./webCopyFiles";
import { overText } from "./webCopyFilesText";
import { STOPPED_PROJECT, several, size, stageText, timeLeft } from "./webCopyText";

/**
 * Whether the dialog offers the files of the project. Without them Rust makes a copy as
 * before. A service that cannot take them says so after the sign-in, and the rest can go.
 */
export const COPIES_FILES: boolean = true;

interface Props {
  project: { id: string; name: string };
  isRunning: boolean;
  copy: WebCopy;
  onClose: () => void;
  withFiles?: boolean;
}

/** A folder can have nothing but links. */
const hasAny = (checked: WebCopyChecked) =>
  checked.files > 0 || checked.folders.some((one) => one.links > 0);

/** The steps before anybody signs in. */
type Step = "know" | "files" | "runs" | "line";

/**
 * "Copy to Triple-C Web": what to copy, where to, a look at where it goes, the
 * way, and what came of it.
 *
 * Which of these is shown follows from where the copy is, which Rust knows; only
 * those before the sign-in are ours. **Closing is not cancelling**: the copy goes on, and the
 * bar in the project says so.
 *
 * The line with the code is in the state of this dialog until it was used, and
 * nowhere else.
 */
export default function WebCopyModal({
  project,
  isRunning,
  copy,
  onClose,
  withFiles = COPIES_FILES,
}: Props) {
  const { view } = copy;
  const [there, setThere] = useState<WebCopyInventory | null>(null);
  const [picked, setPicked] = useState<Picked | null>(null);
  const [lookError, setLookError] = useState<string | null>(null);
  const [at, setAt] = useState<Step>("know");
  const [folders, setFolders] = useState<WebCopyFolders | null>(null);
  const [files, setFiles] = useState<PickedFiles | null>(null);
  const [filesError, setFilesError] = useState<string | null>(null);
  /** What Rust said of a choice, and of which. */
  const [answer, setAnswer] = useState<{
    choice: WebCopyFolderChoice;
    checked: WebCopyChecked;
  } | null>(null);
  const [isChecking, setIsChecking] = useState(false);
  const [checkError, setCheckError] = useState<string | null>(null);
  /** All that can run something in what was chosen, and the one tick for them. */
  const [runs, setRuns] = useState<WebCopyRuns[]>([]);
  const [agrees, setAgrees] = useState(false);
  /** Files go only if somebody has gone through their step. */
  const [wantsFiles, setWantsFiles] = useState(false);
  const [line, setLine] = useState("");
  const [notes, setNotes] = useState<WebCopyNotes>("beside");
  const [asksCancel, setAsksCancel] = useState(false);
  /** The names that somebody has seen and agreed to. Others need another yes. */
  const [agreesBeside, setAgreesBeside] = useState<string | null>(null);

  const refresh = useRef(copy.refresh);
  refresh.current = copy.refresh;
  const isNew = view.state === "none";
  // What the files are at this moment, of nothing but what is drawn. An answer about anything else
  // does not count.
  const goes =
    wantsFiles && folders && files
      ? filesChoiceOf(folders, files, agrees ? runs.map((one) => one.path) : [])
      : null;
  const checked = answer && goes && isSameChoice(answer.choice, goes) ? answer.checked : null;
  const hasFiles = checked !== null && !checked.over && hasAny(checked);

  /** Whoever presses something does not wait for an answer any more: it must not come after that. */
  const questions = useRef(0);
  const dropQuestion = useCallback(() => {
    questions.current += 1;
    setIsChecking(false);
    setCheckError(null);
  }, []);
  const looks = useRef(0);
  const lookFiles = useCallback(async () => {
    const mine = ++looks.current;
    dropQuestion();
    setFilesError(null);
    setFolders(null);
    setAnswer(null);
    setWantsFiles(false);
    try {
      const found = await commands.webCopyLookFiles(project.id);
      if (mine !== looks.current) return;
      setFolders(found);
      setFiles(pickedFilesAtFirst(found));
    } catch (e) {
      if (mine === looks.current) setFilesError(String(e));
    }
  }, [project.id, dropQuestion]);
  const look = useCallback(async () => {
    const mine = ++looks.current;
    setLookError(null);
    setThere(null);
    try {
      const found = await commands.webCopyLook(project.id);
      if (mine !== looks.current) return;
      setThere(found);
      setPicked(pickedAtFirst(found));
      // While somebody goes through the first step.
      if (withFiles) void lookFiles();
    } catch (e) {
      if (mine !== looks.current) return;
      setLookError(String(e));
      // Perhaps because a copy is under way, and then that has to be shown.
      refresh.current();
    }
  }, [project.id, withFiles, lookFiles]);
  // The dialog was closed while it signed in, and that goes on. To look now would be refused.
  const [isSigningIn, setIsSigningIn] = useState(copy.busy);
  useEffect(() => {
    if (!copy.busy) setIsSigningIn(false);
  }, [copy.busy]);
  useEffect(() => {
    if (!isNew || !isRunning || isSigningIn) return;
    setAt("know");
    setWantsFiles(false);
    void look();
    return () => {
      looks.current += 1;
      dropQuestion();
      // Reading in the container need not go on for nobody.
      commands.webCopyStopLooking(project.id).catch(() => {});
    };
  }, [isNew, isRunning, isSigningIn, look, dropQuestion, project.id]);

  // Another window, or an unlocked keychain, may have changed it since.
  useEffect(() => refresh.current(), []);

  // That yes was for one system and one copy.
  useEffect(() => {
    if (view.state !== "signed-in") setAgreesBeside(null);
  }, [view.state]);

  // Another step: what was asked or went wrong in the last one is over.
  const { clearError } = copy;
  useEffect(() => {
    setAsksCancel(false);
    clearError();
  }, [view.state, at, clearError]);

  // The control that had the focus is gone with its step.
  const top = useRef<HTMLDivElement>(null);
  const step = isNew ? at : view.state;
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

  /** Nothing goes that was not added up as it is now. */
  const isUnchecked = wantsFiles && (checked === null || checked.over !== null);
  const signIn = async () => {
    if (!there || !picked || copy.busy || !line.trim() || isUnchecked) return;
    const choice = choiceOf(there, picked);
    const isDone =
      goes && hasFiles ? await copy.signIn(line, choice, goes) : await copy.signIn(line, choice);
    if (isDone) setLine("");
  };

  /** Rust adds up what comes of these. The answer is null if nobody waits for it any more. */
  const check = async (choice: WebCopyFolderChoice): Promise<WebCopyChecked | null> => {
    dropQuestion();
    const mine = questions.current;
    setIsChecking(true);
    try {
      const found = await commands.webCopyCheckFiles(project.id, choice);
      if (mine !== questions.current) return null;
      setAnswer({ choice, checked: found });
      return found;
    } catch (e) {
      if (mine === questions.current) setCheckError(String(e));
      return null;
    } finally {
      if (mine === questions.current) setIsChecking(false);
    }
  };
  const goTo = (step: Step) => {
    dropQuestion();
    setAt(step);
  };
  const leaveFiles = async () => {
    if (!folders || !files || isChecking) return;
    // A yes was for the ticks that there were then.
    setAgrees(false);
    setRuns([]);
    setWantsFiles(true);
    const found = await check(filesChoiceOf(folders, files));
    if (!found || found.over) return;
    if (!hasAny(found) && found.runs.length === 0) {
      setCheckError("Nothing of what you have ticked can be copied as it is.");
      return;
    }
    setRuns(found.runs);
    setAt(found.runs.length > 0 ? "runs" : "line");
  };
  const agree = async (isAgreed: boolean) => {
    if (!folders || !files) return;
    setAgrees(isAgreed);
    const found = await check(
      filesChoiceOf(folders, files, isAgreed ? runs.map((one) => one.path) : []),
    );
    if (!found || found.over) return;
    // What comes now can bring something more that nobody has seen yet. The one tick is for all of
    // them, so it is asked about once more, and without it none of them comes.
    const known = new Set(runs.map((one) => one.path));
    const more = found.runs.filter((one) => !known.has(one.path));
    if (more.length === 0) return;
    setRuns([...runs, ...more]);
    setAgrees(false);
    await check(filesChoiceOf(folders, files));
  };
  const withoutFiles = () => {
    if (!folders) {
      looks.current += 1;
      commands.webCopyStopLooking(project.id).catch(() => {});
    }
    setWantsFiles(false);
    goTo("line");
  };
  const lookAgain = () => {
    // The button goes away.
    top.current?.focus();
    void lookFiles();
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
  const rest = (
    <Button
      size="md"
      variant="primary"
      disabled={copy.busy}
      onClick={() => void copy.withoutFiles()}
    >
      Copy the rest without files
    </Button>
  );
  const askCancel = (
    <Button size="md" variant="danger" disabled={copy.busy} onClick={() => setAsksCancel(true)}>
      Cancel the copy
    </Button>
  );

  const backFromLine = () => {
    if (!withFiles) return goTo("know");
    goTo(wantsFiles && runs.length > 0 ? "runs" : "files");
    // The look was ended by "Go on without files".
    if (!folders) void lookFiles();
  };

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
      } else if (at === "know") {
        const choice = choiceOf(there, picked);
        const missing = whatIsMissing(there, choice, withFiles);
        body = (
          <>
            {withFiles && <Head>Step 1 of 4: What Claude knows</Head>}
            <WebCopyChoiceStep
              there={there}
              picked={picked}
              onChange={setPicked}
              withFiles={withFiles}
            />
          </>
        );
        footer = (
          <>
            <Reason>{missing}</Reason>
            <Button size="md" variant="ghost" onClick={close}>
              Close
            </Button>
            <Button
              size="md"
              variant="primary"
              unavailable={missing !== null}
              unavailableReason={missing ?? ""}
              onClick={() => goTo(withFiles ? "files" : "line")}
            >
              Next
            </Button>
          </>
        );
      } else if (at === "files") {
        const isSome = hasSomething(choiceOf(there, picked));
        const without = (
          <Button
            size="md"
            variant="ghost"
            unavailable={!isSome}
            unavailableReason="There is nothing else to copy: nothing was ticked in the step before."
            onClick={withoutFiles}
          >
            Go on without files
          </Button>
        );
        const back = (
          <Button size="md" variant="ghost" onClick={() => goTo("know")}>
            Back
          </Button>
        );
        const head = <Head>Step 2 of 4: Files of the project</Head>;
        if (!folders || !files) {
          body = (
            <>
              {head}
              {filesError ? (
                <Note tone="error">
                  <p role="alert">{filesError}</p>
                </Note>
              ) : (
                <div className="text-[13px] text-[var(--text-secondary)]">
                  <p role="status">Looking through the project&rsquo;s folders…</p>
                  <p>This can take some minutes if there are many files. Nothing is changed.</p>
                </div>
              )}
            </>
          );
          footer = (
            <>
              {back}
              {without}
              {filesError && (
                <Button size="md" onClick={lookAgain}>
                  Try again
                </Button>
              )}
            </>
          );
        } else {
          const isNothing = isEmptyChoice(filesChoiceOf(folders, files));
          const reason = isNothing
            ? "Choose a folder, or go on without files."
            : isChecking
              ? "Adding up what you have chosen…"
              : null;
          body = (
            <>
              {head}
              <WebCopyFilesStep
                there={folders}
                picked={files}
                onChange={(now) => {
                  dropQuestion();
                  setFiles(now);
                }}
              />
              {checked?.over && (
                <Note tone="error">
                  <p role="alert">
                    {overText(checked.over)} Most of it is in{" "}
                    <Foreign mono>{checked.over.name}</Foreign>. Leave out something there.
                  </p>
                </Note>
              )}
              {checkError && (
                <Note tone="error">
                  <p role="alert">{checkError}</p>
                </Note>
              )}
            </>
          );
          footer = (
            <>
              <Reason>{reason ?? `About ${size(bytesOf(folders, files))}`}</Reason>
              {back}
              <Button size="md" variant="ghost" disabled={isChecking} onClick={lookAgain}>
                Look again
              </Button>
              {without}
              <Button
                size="md"
                variant="primary"
                unavailable={reason !== null}
                unavailableReason={reason ?? ""}
                onClick={() => void leaveFiles()}
              >
                Next
              </Button>
            </>
          );
        }
      } else if (at === "runs") {
        const isNothing = !hasFiles && !hasSomething(choiceOf(there, picked));
        const reason = isChecking
          ? "Adding up what you have chosen…"
          : checked === null
            ? "This could not be added up. Take the tick away or set it again, or go back."
            : checked.over
              ? "This is too much for one copy."
              : isNothing
                ? "Without these there is nothing to copy."
                : null;
        body = (
          <>
            <Head>Before you go on: what can run something</Head>
            <WebCopyRunsStep
              runs={runs}
              isAgreed={agrees}
              onChange={(now) => void agree(now)}
            />
            {checked?.over && (
              <Note tone="error">
                <p role="alert">{overText(checked.over)} {agrees && "Take the tick away, or go"}{!agrees && "Go"} back, and leave
                  out something.</p>
              </Note>
            )}
            {checkError && (
              <Note tone="error">
                <p role="alert">{checkError}</p>
              </Note>
            )}
          </>
        );
        footer = (
          <>
            <Reason>{reason}</Reason>
            <Button size="md" variant="ghost" onClick={() => goTo("files")}>
              Back
            </Button>
            <Button
              size="md"
              variant="primary"
              unavailable={reason !== null}
              unavailableReason={reason ?? ""}
              onClick={() => goTo("line")}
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
            {withFiles && (
              <>
                <Head>Step 3 of 4: Address and code</Head>
                <Summary
                  conversations={picked.conversations.size}
                  folders={folders}
                  checked={hasFiles ? checked : null}
                />
              </>
            )}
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
            <Button size="md" variant="ghost" disabled={copy.busy} onClick={backFromLine}>
              Back
            </Button>
            <Button
              size="md"
              variant="primary"
              unavailable={copy.busy || isUnchecked || !line.trim()}
              unavailableReason={
                copy.busy
                  ? "It is signing in."
                  : isUnchecked
                    ? "What you have chosen has to be added up again. Go back."
                    : "Paste the line first."
              }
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
      const ours = view.files;
      const hasNoRoom = ours != null && ours.free !== null && ours.free < ours.needed;
      const beside = JSON.stringify(
        ours?.taken.filter((one) => one.is_folder && one.to) ?? [],
      );
      const cannotStart =
        ours === undefined
          ? null
          : ours.is_possible === null
            ? "The system has not said yet whether it can take files. Look again first."
            : ours.is_possible === false
              ? "This service cannot take files of the project."
              : beside !== "[]" && agreesBeside !== beside
                ? "Agree first that your folders are put beside those that are there."
                : null;
      body = (
        <>
          {ours && <Head>Step 4 of 4: Check</Head>}
          <CheckStep view={view} notes={notes} onNotes={setNotes} isTooFull={isTooFull} />
          {ours && (
            <CheckFiles
              files={ours}
              hasNoRoom={hasNoRoom}
              isAgreed={agreesBeside === beside}
              onAgree={(isAgreed) => setAgreesBeside(isAgreed ? beside : null)}
            />
          )}
        </>
      );
      footer = cancel ?? (
        <>
          {askCancel}
          {(view.free === null || isTooFull || ours?.is_possible === null || hasNoRoom) && (
            <Button size="md" disabled={copy.busy} onClick={() => void copy.askRoom()}>
              Look again
            </Button>
          )}
          {ours?.is_possible === false ? (
            ours.has_more && rest
          ) : (
            <Button
              size="md"
              variant="primary"
              disabled={copy.busy}
              unavailable={cannotStart !== null}
              unavailableReason={cannotStart ?? ""}
              onClick={() => void copy.start(notes)}
            >
              Start
            </Button>
          )}
        </>
      );
      break;
    }
    case "going":
      body = <OnItsWay view={view} standsStill={copy.standsStill} />;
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
          {view.problem.code === "no-files" && rest}
          {view.can_continue && view.problem.code !== "no-files" && (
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

/** Only asked and said with files of the project: may they go there, under which names, is there room. */
function CheckFiles({
  files,
  hasNoRoom,
  isAgreed,
  onAgree,
}: {
  files: WebCopyOfFiles;
  hasNoRoom: boolean;
  isAgreed: boolean;
  onAgree: (isAgreed: boolean) => void;
}) {
  if (files.is_possible === false) {
    return (
      <Note>
        <p role="status">
          This service cannot take files of the project. An administrator can change that. No file
          was sent.{" "}
          {files.has_more
            ? "What Claude knows can be copied without them."
            : "There is nothing else to copy, so cancel this copy."}
        </p>
      </Note>
    );
  }
  if (files.is_possible === null) {
    return (
      <Note>
        <p role="status">The system has not said yet whether it can take files. Look again.</p>
      </Note>
    );
  }
  const beside = files.taken.filter((one) => one.is_folder && one.to !== null);
  const without = files.taken.filter((one) => one.to === null);
  return (
    <div className="space-y-3 text-[13px] text-[var(--text-secondary)]">
      {beside.length > 0 && (
        <Note>
          <p>
            <strong>
              {beside.length === 1
                ? "There is a folder of this name in the system already."
                : `There are ${beside.length} folders of these names in the system already.`}
            </strong>{" "}
            {beside.length === 1
              ? "It stays as it is, and yours is put beside it:"
              : "They stay as they are, and yours are put beside them:"}
          </p>
          <ul className="space-y-0.5">
            {beside.map((one) => (
              <li key={one.name}>
                <Foreign>{one.name}</Foreign> → <strong><Foreign>{one.to ?? ""}</Foreign></strong>
              </li>
            ))}
          </ul>
          <p>
            Conversations that you continue there go on in the folder that was there. Tell Claude if
            it should use the other one.
          </p>
          <Tick
            checked={isAgreed}
            onChange={onAgree}
            hint="If you do not want that, cancel this copy, and leave the folder out in a new one."
          >
            Put mine beside what is there
          </Tick>
        </Note>
      )}
      {without.map((one) => (
        <p key={one.name}>
          <Foreign mono>{one.name}</Foreign>
          {one.is_folder
            ? ": no name is free beside the one that is there, so it cannot be put there."
            : " is there already. Yours stays here."}
        </p>
      ))}
      {hasNoRoom && files.free !== null ? (
        <Note>
          <p role="status">
            There is not enough room for the files: {size(files.needed)} are needed, and{" "}
            {size(files.free)} are free. Make some in the system, then look again.
          </p>
        </Note>
      ) : (
        <p>
          {files.free === null
            ? "How much room there is for the files is not known."
            : `For the files, ${size(files.free)} are free there, and ${size(files.needed)} are needed on the way.`}
        </p>
      )}
      <p>
        Close terminals that work in these folders first. What is changed while it copies is sent
        once more at the end.
      </p>
    </div>
  );
}

/** What goes, before the code: how much, what comes without its history, and what stays here. */
function Summary({
  conversations,
  folders,
  checked,
}: {
  conversations: number;
  folders: WebCopyFolders | null;
  checked: WebCopyChecked | null;
}) {
  const parts = [
    conversations > 0 && several(conversations, "conversation", "conversations"),
    checked !== null &&
      (checked.folders.length > 0
        ? `${several(checked.folders.length, "folder", "folders")} of the project`
        : "files of the project"),
    checked !== null && `${several(checked.files, "file", "files")}, ${size(checked.bytes)}`,
  ].filter((text): text is string => Boolean(text));
  const { chosen, others } =
    folders && checked ? withoutHistory(folders, checked) : { chosen: [], others: [] };
  const names = (all: { path: string; name: string }[]) =>
    all.slice(0, 3).map((one, at) => (
      <span key={one.path}>
        {at > 0 && ", "}
        <Foreign mono>{one.name}</Foreign>
      </span>
    ));
  const more = (count: number) => count > 3 && ` and ${(count - 3).toLocaleString("en")} more`;
  return (
    <div className="space-y-1 text-[13px] text-[var(--text-secondary)]">
      {parts.length > 0 && (
        <p className="text-[var(--text-primary)]">To copy: {parts.join(", ")}.</p>
      )}
      {checked === null && <p>Without the files of the project.</p>}
      {chosen.length > 0 && (
        <p>
          Without their history, since you did not tick it: {names(chosen)}
          {more(chosen.length)}.
        </p>
      )}
      {others.length > 0 && (
        <p>
          Without their history, since something in it may be a key: {names(others)}
          {more(others.length)}.
        </p>
      )}
      {checked && <Here here={checked.here} />}
    </div>
  );
}

function Head({ children }: { children: ReactNode }) {
  return <h3 className="text-[13px] font-semibold text-[var(--text-primary)]">{children}</h3>;
}

/** Beside the buttons: why it cannot go on, or how much it is. */
function Reason({ children }: { children: ReactNode }) {
  return (
    children && <span className="mr-auto text-xs text-[var(--text-secondary)]">{children}</span>
  );
}

function OnItsWay({
  view,
  standsStill,
}: {
  view: Extract<WebCopyView, { state: "going" }>;
  standsStill: boolean;
}) {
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
      <div role="status" className="space-y-3">
        {progress.waiting ? (
          <Note>
            <p>{progress.waiting.text}</p>
          </Note>
        ) : (
          <p>{stageText(progress)}</p>
        )}
        {standsStill && (
          <Note>
            <p>
              <strong>Nothing has happened for about an hour.</strong> Restarting the system on its
              page helps then. What has arrived is kept, and it goes on by itself.
            </p>
          </Note>
        )}
      </div>
      {/* Not read out: it changes all the time. */}
      {progress.steps !== undefined && !standsStill && (
        <p>
          It goes on: {several(progress.steps, "step", "steps")} so far. Nobody knows how many there
          will be.
        </p>
      )}
      <p>
        You can hide this and go on working, but keep Triple-C open and the project running. After a
        break it can be continued.
      </p>
    </div>
  );
}
