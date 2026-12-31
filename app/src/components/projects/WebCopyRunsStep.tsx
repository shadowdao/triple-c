import type { WebCopyRuns } from "../../lib/types";
import { First, Foreign, Tick } from "./WebCopyParts";
import { runsText, STILL_IN_HISTORY } from "./webCopyFilesText";

/** What a program can start by itself as soon as it opens the folder: one yes, after the names. */
export default function WebCopyRunsStep({
  runs,
  isAgreed,
  onChange,
}: {
  runs: WebCopyRuns[];
  isAgreed: boolean;
  onChange: (isAgreed: boolean) => void;
}) {
  const words = [...new Set(runs.map((one) => one.word))];
  const many = runs.length.toLocaleString("en");
  const missed = runs.filter((one) => one.is_tracked).length;
  return (
    <div className="space-y-3 text-[13px] text-[var(--text-secondary)]">
      <p>
        <strong className="text-[var(--text-primary)]">
          Some of these files can run something by themselves.
        </strong>{" "}
        A program that opens the folder can start what is written in them. You know best whether they
        are yours.
      </p>
      <ul className="space-y-2">
        {words.map((word) => {
          const those = runs.filter((one) => one.word === word);
          return (
            <li key={word} className="space-y-0.5">
              <p className="text-[var(--text-primary)]">{runsText(word)}</p>
              {those.some((one) => one.has_unseen_history) && (
                <p className="text-[var(--warning)]">Nobody has looked for keys in their history.</p>
              )}
              <First rows={those.map((one) => <Foreign mono>{one.name}</Foreign>)} />
            </li>
          );
        })}
      </ul>
      {missed > 0 && (
        <p>
          Git knows {missed < runs.length ? `${missed.toLocaleString("en")} of these` : missed === 1 ? "this" : "these"}.
          What stays here, it will call deleted there. {STILL_IN_HISTORY}
        </p>
      )}
      <Tick
        checked={isAgreed}
        onChange={onChange}
        hint={
          runs.length === 1
            ? "Without it, this stays here, and the rest comes."
            : "Without it, these stay here, and the rest comes."
        }
      >
        {runs.length === 1 ? "Copy this one too" : `Copy these ${many} too`}
      </Tick>
    </div>
  );
}
