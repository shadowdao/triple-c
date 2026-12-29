import type { WebCopyOutcome, WebCopyThing, WebCopyTo } from "../../lib/types";
import { Behind, Foreign, More, Note } from "./WebCopyParts";
import { inOne, kindText, several, thingName, thingsWith, whyText } from "./webCopyText";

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
      </p>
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
