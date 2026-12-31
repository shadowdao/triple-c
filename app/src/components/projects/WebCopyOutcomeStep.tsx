import type { WebCopyCame, WebCopyOutcome, WebCopyThing, WebCopyTo } from "../../lib/types";
import { Behind, Foreign, Here, More, Note } from "./WebCopyParts";
import { differsText, noHistoryText, notPlacedText } from "./webCopyFilesText";
import { inOne, kindText, several, size, thingName, thingsWith, whyText } from "./webCopyText";

/** What came, what was left as it was, and what is different there. */
export default function WebCopyOutcomeStep({
  to,
  outcome,
  isUnseen,
}: {
  to: WebCopyTo;
  outcome: WebCopyOutcome;
  isUnseen: boolean;
}) {
  const { counts } = outcome.placed;
  const placed = thingsWith(counts, "placed");
  const same = thingsWith(counts, "same");
  const kept = thingsWith(counts, "kept");
  const failed = thingsWith(counts, "failed");
  return (
    <div className="space-y-3 text-[13px] text-[var(--text-secondary)]">
      <p role="status" className="text-[var(--text-primary)]">
        {placed ? (
          <>
            Copied into{" "}
            <strong>
              <Foreign>{to.system}</Foreign>
            </strong>
            : {placed}. What came was checked there.
          </>
        ) : (
          <>
            Nothing new came into{" "}
            <strong>
              <Foreign>{to.system}</Foreign>
            </strong>
            .
          </>
        )}
      </p>
      {isUnseen && (
        <Note>
          <p>
            Everything was put into its place, but the last answer of the service did not get here.
            The page of the system shows whether it is still there: it can have been taken back at
            that moment.
          </p>
        </Note>
      )}
      {outcome.folders && outcome.folders.length > 0 && (
        <ul aria-label="Folders and files" className="space-y-1.5">
          {outcome.folders.map((one, at) => (
            <li key={at}>
              <Came one={one} />
            </li>
          ))}
        </ul>
      )}
      <Here here={outcome.here} isOver />
      {same && <p>There already, and the same: {same}.</p>}
      {kept && (
        <Group title={`Left as it was there: ${kept}.`} things={outcome.kept} />
      )}
      {failed && <Group title={`Could not be put into its place: ${failed}.`} things={outcome.failed} />}
      {outcome.beside.length > 0 && (
        <div className="space-y-1">
          <p>Put beside what was there:</p>
          <ul className="space-y-1 text-xs">
            {outcome.beside.map((one, at) => (
              <li key={at} className="first-letter:uppercase">
                {kindText(one.kind)}: <Foreign mono>{`~/.claude/${one.to ?? one.name}`}</Foreign>
                {one.pointer === false && ". Claude does not know of it: tell it to look there."}
              </li>
            ))}
          </ul>
        </div>
      )}
      {outcome.stayed.length > 0 && (
        <Note>
          <p>
            Not everything that you chose came:{" "}
            {several(outcome.stayed.length, "file was", "files were")} not sent.
          </p>
          <Behind files={outcome.stayed} />
        </Note>
      )}
      {outcome.more > 0 && <p>{several(outcome.more, "more is", "more are")} not listed here.</p>}
      {outcome.is_without_names && (kept || failed) && (
        <p>The names could not be asked for. They are on the page of the system.</p>
      )}
      <p>
        From now on there are two copies. What you do here does not show up there, nor the other way
        round.
        {outcome.folders && " To bring work from one to the other, push and pull with Git."}
      </p>
    </div>
  );
}

/** What became of a folder of the project, or of a file beside them. */
function Came({ one }: { one: WebCopyCame }) {
  const name = (
    <strong className="text-[var(--text-primary)]">
      <Foreign>{one.name}</Foreign>
    </strong>
  );
  const isFile = one.kind === "file";
  switch (one.status) {
    case "failed":
      return (
        <Note tone="error">
          <p>
            {name} could not be put into its place: {notPlacedText(one.why)}.
          </p>
        </Note>
      );
    case "same":
      return <p>{name}: there already, and the same.</p>;
    case "kept":
      return (
        <p>
          {isFile ? "Another " : ""}
          {name} is there already, and stays as it is. Yours was not copied.
        </p>
      );
    case "placed":
      break;
    default:
      return <p>{name}: the system did not say what became of it. Look on its page.</p>;
  }
  const amount = [
    one.files !== null && !isFile && several(one.files, "file", "files"),
    one.bytes !== null && size(one.bytes),
  ].filter((text): text is string => Boolean(text));
  const hasHistory = one.history === null && (one.repositories ?? 0) > 0;
  return (
    <div className="space-y-1">
      <p>
        {name}
        {amount.length > 0 && `: ${amount.join(", ")}`}.
        {hasHistory && " Its Git history came too."}
      </p>
      {one.to !== null && (
        <p>
          It is there as{" "}
          <strong>
            <Foreign>{one.to}</Foreign>
          </strong>
          {one.why === "differs"
            ? ", since Git finds something else there than here"
            : ", since there was one of its name already"}
          .
        </p>
      )}
      {one.history !== null && (
        <Note>
          <p>
            Its files came, but not the history of <Foreign mono>{one.history.repository}</Foreign>:{" "}
            {noHistoryText(one.history.why)}.
          </p>
        </Note>
      )}
      {one.differs.length > 0 && (
        <Note>
          <p>Git does not find the same there as here:</p>
          <ul className="text-xs space-y-0.5">
            {one.differs.map(([repository, what]) => (
              <li key={repository}>
                <Foreign mono>{repository}</Foreign>: {differsText(what)}
              </li>
            ))}
            {one.differs_more > 0 && (
              <li>{several(one.differs_more, "more repository", "more repositories")}</li>
            )}
          </ul>
        </Note>
      )}
      {one.filtered > 0 && (
        <p>
          {several(one.filtered, "file is", "files are")} kept by Git LFS or changed by another
          filter. If {one.filtered === 1 ? "it looks" : "they look"} like a short text there,
          install <code className="font-mono text-xs">git lfs</code> in the system.
        </p>
      )}
    </div>
  );
}

function Group({ title, things }: { title: string; things: WebCopyThing[] }) {
  const reasons = [...new Set(things.map((one) => whyText(one.why)))];
  return (
    <div className="space-y-1">
      <p>{title}</p>
      {things.length > 0 && (
        <More label="Show">
          <ul className="space-y-1 text-xs">
            {things.map((one, at) => (
              <li key={at}>
                {kindText(one.kind)} <Foreign>{thingName(one)}</Foreign>
                {reasons.length > 1 && <>: {whyText(one.why)}</>}
              </li>
            ))}
          </ul>
          {reasons.length === 1 && <p className="text-xs">{inOne(reasons)}</p>}
        </More>
      )}
    </div>
  );
}
