import { useEffect, useRef, type ReactNode } from "react";
import type { WebCopyBehind, WebCopyHere, WebCopyNamed } from "../../lib/types";
import { STILL_IN_HISTORY } from "./webCopyFilesText";
import { stayedText } from "./webCopyText";

/** A checkbox with its text; everything of the text can be clicked. */
export function Tick({
  checked,
  isPartly = false,
  onChange,
  children,
  hint,
  disabled = false,
}: {
  checked: boolean;
  /** Some of what it stands for is chosen, and some not. */
  isPartly?: boolean;
  onChange: (checked: boolean) => void;
  children: ReactNode;
  hint?: ReactNode;
  disabled?: boolean;
}) {
  const box = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (box.current) box.current.indeterminate = isPartly;
  }, [isPartly]);
  return (
    <label className="flex items-start gap-2 min-w-0 text-[13px] text-[var(--text-primary)]">
      <input
        ref={box}
        type="checkbox"
        className="mt-0.5 flex-shrink-0"
        checked={checked}
        disabled={disabled}
        onChange={(e) => onChange(e.target.checked)}
      />
      <span className="min-w-0">
        {children}
        {hint && (
          <span className="block text-xs text-[var(--text-secondary)] leading-snug">{hint}</span>
        )}
      </span>
    </label>
  );
}

/**
 * A text of somebody else: a file name, a title, the name of a system. It may be
 * long, without a space, or written from right to left, and must not push or
 * turn anything around it.
 */
export function Foreign({ children, mono = false }: { children: string; mono?: boolean }) {
  return (
    <bdi className={`[overflow-wrap:anywhere] ${mono ? "font-mono text-xs" : ""}`}>{children}</bdi>
  );
}

/** Closed at first; opens with the mouse and the keyboard, as the browser does it. */
export function More({ label, children }: { label: ReactNode; children: ReactNode }) {
  return (
    <details className="min-w-0">
      <summary className="cursor-pointer text-xs text-[var(--accent)]">{label}</summary>
      <div className="mt-1.5 pl-3.5 space-y-1.5">{children}</div>
    </details>
  );
}

/** As a last row, if there is something without a name. */
export const unnamed = (count: number) =>
  count > 0 ? [`and ${count.toLocaleString("en")} more, not named here`] : [];

/** So many are always shown; the others below a fold that says how many they are. */
export function First({
  rows: named,
  more = 0,
  most = 5,
}: {
  rows: ReactNode[];
  /** How many there are besides, without a name. They are one row. */
  more?: number;
  most?: number;
}) {
  const rows = [...named, ...unnamed(more)];
  const list = (some: ReactNode[]) => (
    <ul className="space-y-0.5 text-xs text-[var(--text-secondary)]">
      {some.map((row, at) => (
        <li key={at}>{row}</li>
      ))}
    </ul>
  );
  // A fold for a single one would take as much room.
  const shown = rows.length <= most + 1 ? rows.length : most;
  return (
    <div className="space-y-0.5 min-w-0">
      {list(rows.slice(0, shown))}
      {rows.length > shown && (
        <More label={`${(named.length - shown + more).toLocaleString("en")} more`}>
          <div className="max-h-56 overflow-y-auto">{list(rows.slice(shown))}</div>
        </More>
      )}
    </div>
  );
}

/** What was chosen and was not sent, with the reason. */
export function Behind({ files, more = 0 }: { files: WebCopyBehind[]; more?: number }) {
  return (
    <>
      <First
        rows={files.map((one) => (
          <>
            <Foreign mono>{one.name}</Foreign> {stayedText(one.why)}.
          </>
        ))}
        more={more}
      />
      {files.some((one) => one.why === "unsearched") && (
        <p className="text-xs">
          A file that could not be searched does not come with this copy any more. If you need it
          there and know that no key is in it, upload it on the page <strong>Files</strong> of the
          system.
        </p>
      )}
    </>
  );
}

/** What stays here: what the project may miss there, such as its `.env`, and at the end histories. */
export function Here({ here, isOver = false }: { here?: WebCopyHere; isOver?: boolean }) {
  const some = ({ names, count }: WebCopyNamed) => {
    const shown = names.slice(0, 3);
    return (
      <>
        {shown.map((name, at) => (
          <span key={name}>
            {at > 0 && ", "}
            <Foreign mono>{name}</Foreign>
          </span>
        ))}
        {count > shown.length && ` and ${(count - shown.length).toLocaleString("en")} more`}
      </>
    );
  };
  if (!here) return null;
  return (
    <>
      {here.files.count + here.again.count > 0 && (
        <p>
          {isOver ? "These stayed here" : "These stay here"}, and the project may need them there:{" "}
          {here.files.count > 0 && some(here.files)}
          {here.files.count > 0 && here.again.count > 0 && ", "}
          {here.again.count > 0 && <>{some(here.again)} (install or build that again there)</>}.
        </p>
      )}
      {here.missed.count > 0 && (
        <p>
          Git {isOver ? "calls" : "will call"} these deleted there, since they{" "}
          {isOver ? "stayed" : "stay"} here: {some(here.missed)}. {STILL_IN_HISTORY}
        </p>
      )}
      {/* Before that, the summary says it with the reason. */}
      {isOver && here.history.count > 0 && (
        <p>
          The Git history of {some(here.history)} stayed here, since you did not tick it. If you need
          it there, make a new copy with it: that is put beside this one.
        </p>
      )}
      {isOver && here.no_history.count > 0 && (
        <p>The Git history of {some(here.no_history)} stayed here, since it could not be copied.</p>
      )}
    </>
  );
}

export function Names({ names, mono = true }: { names: string[]; mono?: boolean }) {
  return (
    <ul className="space-y-0.5 text-xs text-[var(--text-secondary)]">
      {names.map((name, at) => (
        <li key={`${at}-${name}`}>
          <Foreign mono={mono}>{name}</Foreign>
        </li>
      ))}
    </ul>
  );
}

export function Note({ children, tone = "warning" }: { children: ReactNode; tone?: "warning" | "error" }) {
  const colors =
    tone === "error"
      ? "border-[var(--error)]/40 bg-[var(--error-muted)]"
      : "border-[var(--warning)]/40 bg-[var(--warning-muted)]";
  return (
    <div
      className={`px-3 py-2 border rounded-[var(--radius-control)] text-[13px] text-[var(--text-primary)] space-y-1.5 ${colors}`}
    >
      {children}
    </div>
  );
}
