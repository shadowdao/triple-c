import type { WebCopyView } from "../../../lib/types";
import Button from "../../ui/Button";
import { Foreign } from "../WebCopyParts";
import { size } from "../webCopyText";

/** Says on every tab of the project that a copy to Triple-C Web is not over. */
export default function WebCopyBanner({ view, onShow }: { view: WebCopyView; onShow: () => void }) {
  if (view.state === "none") return null;
  const isWaiting = view.state === "stopped" || (view.state === "going" && view.progress.waiting);
  return (
    <div
      role="status"
      aria-label="Copy to Triple-C Web"
      className={`flex-shrink-0 flex items-center justify-between gap-3 px-4 py-2 border-b text-xs text-[var(--text-primary)] ${
        isWaiting
          ? "border-[var(--warning)]/40 bg-[var(--warning-muted)]"
          : "border-[var(--border-color)] bg-[var(--bg-secondary)]"
      }`}
    >
      {/* The bytes change all the time, and need not be read out each time. */}
      <span className="min-w-0">
        <Text view={view} />
        {view.state === "going" && (
          <span aria-hidden="true">
            {" "}
            {size(view.progress.done)} of {size(view.progress.all)}
          </span>
        )}
      </span>
      <Button onClick={onShow}>Show</Button>
    </div>
  );
}

function Text({ view }: { view: Exclude<WebCopyView, { state: "none" }> }) {
  switch (view.state) {
    case "signed-in":
      return (
        <>
          A copy to <Foreign>{view.to.host}</Foreign> has not been started yet.
        </>
      );
    case "going":
      return (
        <>
          {view.progress.waiting ? "Waiting to copy to" : "Copying to"}{" "}
          <Foreign>{view.to.host}</Foreign>.
        </>
      );
    case "stopped":
      return view.problem.code === "elsewhere" ? (
        <>Another window of Triple-C is copying this project.</>
      ) : (
        <>
          A copy to Triple-C Web is not finished
          {view.missing && ": something that you chose is missing"}.
        </>
      );
    case "done":
      return (
        <>
          This project was copied to <Foreign>{view.to.host}</Foreign>
          {view.outcome.stayed.length > 0 && ", but not everything that you chose"}.
        </>
      );
  }
}
