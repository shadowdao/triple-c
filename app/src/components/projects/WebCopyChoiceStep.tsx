import { useState } from "react";
import type { WebCopyInventory, WebCopyLeft, WebCopyOwn } from "../../lib/types";
import Button from "../ui/Button";
import { First, Foreign, More, Names, Note, Tick, unnamed } from "./WebCopyParts";
import { choiceOf, hasKeyInInstructions, hasWhatClaudeSaw, type Picked } from "./webCopyChoice";
import {
  besideText,
  bringsText,
  inOne,
  isMissed,
  leftText,
  ownName,
  several,
  size,
} from "./webCopyText";

/** So many conversations are shown at first; there can be thousands. */
const ROWS = 100;

interface Props {
  there: WebCopyInventory;
  picked: Picked;
  onChange: (picked: Picked) => void;
  /** The files of the project are the next step. */
  withFiles?: boolean;
}

const day = (seconds: number) =>
  new Date(seconds * 1000).toLocaleDateString(undefined, { dateStyle: "medium" });

/** What to copy, and what is not copied. */
export default function WebCopyChoiceStep({ there, picked, onChange, withFiles = false }: Props) {
  const [rows, setRows] = useState(ROWS);
  const { conversations, unlisted } = there;
  const chosen = conversations.filter((one) => picked.conversations.has(one.name));
  const sum = (sizes: number[]) => sizes.reduce((all, one) => all + one, 0);
  const work = sum(chosen.map((one) => one.work.bytes));
  const plans = new Set(chosen.flatMap((one) => one.plans)).size;
  const withMorePlans = chosen.filter((one) => one.has_more_plans).length;
  const notes = sum(there.memory.map((one) => one.amount.files)) + unlisted.memory.files;
  const choice = choiceOf(there, picked);
  const mayHaveKeys = hasWhatClaudeSaw(choice);
  const hasKey = hasKeyInInstructions(there, choice);
  const own = [
    { title: "Skills", all: there.skills, others: unlisted.skills },
    { title: "Agents", all: there.agents, others: unlisted.agents },
    { title: "Commands", all: there.commands, others: unlisted.commands },
  ].filter(({ all, others }) => all.length + others > 0);

  const pick = (names: string[], isChosen: boolean) => {
    const next = new Set(picked.conversations);
    for (const name of names) {
      if (isChosen) next.add(name);
      else next.delete(name);
    }
    onChange({ ...picked, conversations: next });
  };
  const pickOwn = (one: WebCopyOwn, isChosen: boolean) => {
    const next = new Set(picked.own);
    if (isChosen) next.add(one.name);
    else next.delete(one.name);
    onChange({ ...picked, own: next });
  };

  return (
    <div className="space-y-4">
      <p className="text-[13px] text-[var(--text-secondary)]">
        {withFiles
          ? "This copies the project into a system of Triple-C Web, so that you can go on there. The project here stays as it is. First: what Claude knows. The files come in the next step."
          : "This copies the project’s conversations with Claude into a system of Triple-C Web, so that you can go on there. The project here stays as it is."}
      </p>

      {there.not_copied.is_incomplete && (
        <Note>
          <p>
            Not everything could be looked through: a folder could not be read, or{" "}
            <code className="font-mono text-xs">CLAUDE_CONFIG_DIR</code> is set and Claude keeps its
            files elsewhere. There may be more than is shown here, and that is not copied.
          </p>
        </Note>
      )}

      <section aria-label="What to copy" className="space-y-3">
        {conversations.length === 0 ? (
          <p className="text-[13px] text-[var(--text-secondary)]">
            There are no conversations in this project.
          </p>
        ) : (
          <div className="space-y-1.5">
            <Tick
              checked={chosen.length === conversations.length}
              isPartly={chosen.length > 0 && chosen.length < conversations.length}
              onChange={(all) => pick(conversations.map((one) => one.name), all)}
              hint={
                <>
                  The newest is from {day(conversations[0].time)}.
                  {there.without_titles > 0 &&
                    ` The oldest ${there.without_titles.toLocaleString("en")} are listed without a title.`}
                </>
              }
            >
              {chosen.length === conversations.length
                ? several(conversations.length, "conversation", "conversations")
                : `${chosen.length} of ${several(conversations.length, "conversation", "conversations")}`}{" "}
              ({size(sum(chosen.map((one) => one.bytes)))})
            </Tick>
            <div className="pl-5">
              <More label="Choose conversations">
                <div className="max-h-56 overflow-y-auto space-y-1.5 pr-1">
                  {conversations.slice(0, rows).map((one) => (
                    <Tick
                      key={one.name}
                      checked={picked.conversations.has(one.name)}
                      onChange={(isChosen) => pick([one.name], isChosen)}
                      hint={
                        <>
                          {day(one.time)} · {size(one.bytes)}
                          {one.work.bytes > 0 && ` and ${size(one.work.bytes)} of work`}
                          {one.cwd && one.cwd !== "/workspace" && (
                            <>
                              {" · "}
                              <Foreign mono>{one.cwd}</Foreign>
                            </>
                          )}
                          {one.scripted && " · run by a script or a scheduled task"}
                        </>
                      }
                    >
                      <Foreign>{one.title || one.last || "Without a title"}</Foreign>
                    </Tick>
                  ))}
                </div>
                {conversations.length > rows && (
                  <Button onClick={() => setRows(rows + ROWS)}>
                    Show more ({(conversations.length - rows).toLocaleString("en")})
                  </Button>
                )}
              </More>
              <Unlisted count={unlisted.conversations} what="older ones" />
            </div>
          </div>
        )}
        {conversations.some((one) => one.work.files > 0) && (
          <Tick
            checked={picked.work}
            disabled={chosen.length === 0}
            onChange={(work) => onChange({ ...picked, work })}
            hint="Without it, the conversations can be continued all the same, but Claude cannot look these up."
          >
            Work of subagents and long outputs ({size(work)})
          </Tick>
        )}
        {plans > 0 && (
          <Tick checked={picked.plans} onChange={(plans) => onChange({ ...picked, plans })}>
            {several(plans, "plan", "plans")} of these conversations
          </Tick>
        )}
        {withMorePlans > 0 && (
          <p className="pl-5 text-xs text-[var(--warning)]">
            {several(withMorePlans, "conversation names", "conversations name")} more than 100 plans.
            Some of these plans may stay here.
          </p>
        )}
        {notes > 0 && (
          <Tick checked={picked.memory} onChange={(memory) => onChange({ ...picked, memory })}>
            Claude&rsquo;s memory ({several(notes, "note", "notes")})
          </Tick>
        )}
        {there.instructions !== null && (
          <Tick
            checked={picked.instructions}
            onChange={(instructions) => onChange({ ...picked, instructions })}
            hint={
              there.instructions_have_key && (
                <span className="text-[var(--warning)]">
                  There seems to be a key or a token in them. Look yourself before you copy them.
                </span>
              )
            }
          >
            The project&rsquo;s instructions for Claude
          </Tick>
        )}
        {own.map(({ title, all, others }) => (
          <fieldset key={title} className="space-y-1.5 min-w-0">
            <legend className="text-[13px] font-medium text-[var(--text-primary)]">{title}</legend>
            {title === "Skills" && (
              <p className="text-xs text-[var(--text-secondary)]">
                All files in the folder of a skill are copied, except those named below it. What can
                run or allow something, was not searched for keys or has an unusual name is only
                copied if you tick it.
              </p>
            )}
            {all.map((one) => (
              <Own
                key={one.name}
                one={one}
                isChosen={picked.own.has(one.name)}
                onChange={(isChosen) => pickOwn(one, isChosen)}
              />
            ))}
            <Unlisted count={others} />
          </fieldset>
        ))}
      </section>

      <NotCopied there={there} withFiles={withFiles} />

      {(mayHaveKeys || hasKey) && (
        <Note>
          <Tick checked={picked.knows} onChange={(knows) => onChange({ ...picked, knows })}>
            {mayHaveKeys ? (
              <>
                <strong>I know that conversations and notes can contain passwords and keys</strong>{" "}
                that Claude has seen{hasKey && ", and that the instructions seem to have one"}.
              </>
            ) : (
              <strong>I know that there seems to be a key in the project&rsquo;s instructions.</strong>
            )}{" "}
            They are copied as they are.
          </Tick>
        </Note>
      )}
    </div>
  );
}

/** There are too many for the dialog. Whoever wants them has to know. */
function Unlisted({ count, what = "more" }: { count: number; what?: string }) {
  if (count === 0) return null;
  return (
    <p className="text-xs text-[var(--warning)]">
      {count.toLocaleString("en")} {what} {count === 1 ? "is" : "are"} not listed here, and not
      copied.
    </p>
  );
}

/** A skill, an agent or a command, with everything that somebody has to know before the yes. */
function Own({
  one,
  isChosen,
  onChange,
}: {
  one: WebCopyOwn;
  isChosen: boolean;
  onChange: (isChosen: boolean) => void;
}) {
  const stays = one.stays.length + one.more_stay;
  const warnings = [
    one.unusual.length > 0 &&
      `Its name has unusual characters (${one.unusual.join(", ")}) and can look like another one.`,
    one.brings.length > 0 && `Brings ${bringsText(one.brings)}. Only copy it if you know it.`,
    one.not_looked > 0 &&
      `${several(one.not_looked, "file was", "files were")} not searched for keys. Look yourself before you copy it.`,
    stays > 0 &&
      `${several(stays, "part", "parts")} of it ${stays === 1 ? "stays" : "stay"} here, so it may not work there:`,
  ].filter((text): text is string => Boolean(text));
  return (
    <div className="space-y-1">
      <Tick
        checked={isChosen}
        onChange={onChange}
        hint={
          warnings.length > 0 && (
            <span className="text-[var(--warning)]">
              {warnings.map((text) => (
                <span key={text} className="block">
                  {text}
                </span>
              ))}
            </span>
          )
        }
      >
        <Foreign>{ownName(one.name)}</Foreign>
      </Tick>
      {(stays > 0 || one.files.length > 0) && (
        <div className="pl-5 space-y-1">
          {stays > 0 && (
            <First
              rows={one.stays.map(({ name, why }) => (
                <>
                  <Foreign mono>{name}</Foreign> ({besideText(why)})
                </>
              ))}
              more={one.more_stay}
            />
          )}
          {one.files.length > 0 && (
            <More label={`${several(one.amount.files, "file", "files")} to copy, ${size(one.amount.bytes)}`}>
              <div className="max-h-56 overflow-y-auto">
                <Names names={one.files} />
              </div>
              {one.amount.files > one.files.length && (
                <p className="text-xs">
                  and {(one.amount.files - one.files.length).toLocaleString("en")} more
                </p>
              )}
            </More>
          )}
        </div>
      )}
    </div>
  );
}

function amountText({ files, folders, bytes }: WebCopyLeft): string {
  const parts = [
    files > 0 && `${several(files, "file", "files")}, ${size(bytes)}`,
    folders > 0 && several(folders, "whole folder", "whole folders"),
  ].filter((part): part is string => Boolean(part));
  return inOne(parts);
}

function NotCopied({ there, withFiles }: { there: WebCopyInventory; withFiles: boolean }) {
  const { not_copied: not, unlisted } = there;
  const fromTripleC = not.from_triple_c.length + unlisted.from_triple_c;
  const fromMarketplace = not.from_marketplace.length + unlisted.from_marketplace;
  const list = (names: string[] | null, others: number, one: string, more: string) =>
    names === null
      ? `The ${more} could not be read.`
      : names.length + others > 0 &&
        `${several(names.length + others, one, more)}, to be added again there.`;
  const servers = list(not.mcp_servers, not.more_mcp_servers, "MCP server", "MCP servers");
  const plugins = list(not.plugins, not.more_plugins, "plugin", "plugins");
  // Not all of them are asked which plans are theirs.
  const knowsAllPlans =
    there.without_titles + unlisted.conversations === 0 &&
    !there.conversations.some((one) => one.has_more_plans);
  // What stays of a skill in the list above is told there.
  const skills = there.skills.map((one) => `${one.name}/`);
  const isTold = (name: string) => skills.some((skill) => name.startsWith(skill));
  const all = Object.entries(not.left);
  const missed = all.filter(
    ([why, { names, unnamed }]) =>
      isMissed(why) && (unnamed > 0 || names.length === 0 || !names.every(isTold)),
  );
  const left = all.filter(([why]) => !isMissed(why));
  return (
    <section
      aria-label="Not copied"
      className="border border-[var(--border-color)] rounded-[var(--radius-panel)] bg-[var(--bg-secondary)] px-3.5 py-3 space-y-2 text-[13px] text-[var(--text-secondary)]"
    >
      <h3 className="font-medium text-[var(--text-primary)]">Not copied</h3>
      <div className="space-y-1">
        <p>
          Sign-ins, keys, tokens and environment variables, so that they stay on this computer, and
          settings, hooks and scheduled tasks. Set up there what you need.
        </p>
        {not.environment.length > 0 && (
          <More label={several(not.environment.length, "variable", "variables")}>
            <Names names={not.environment} />
          </More>
        )}
      </div>
      {withFiles ? (
        <p>Your files are the next step.</p>
      ) : (
        <div className="space-y-1">
          <p>Your files. Push them, and clone them there.</p>
          {not.repositories === null && <p>What is not pushed could not be found out.</p>}
          {not.repositories && not.repositories.length > 0 && (
            <More
              label={several(
                not.repositories.length + not.more_repositories,
                "repository",
                "repositories",
              )}
            >
              <ul className="space-y-1.5 text-xs">
                {not.repositories.map((one) => (
                  <li key={one.folder}>
                    <Foreign mono>{one.folder}</Foreign>: {repositoryText(one)}
                    {one.remotes.map((remote) => (
                      <div key={remote.name}>
                        <Foreign mono>{remote.address ?? `${remote.name}: an unusual address`}</Foreign>
                      </div>
                    ))}
                  </li>
                ))}
                {unnamed(not.more_repositories).map((text) => (
                  <li key={text}>{text}</li>
                ))}
              </ul>
            </More>
          )}
        </div>
      )}
      {missed.map(([why, one]) => (
        <div key={why} className="space-y-1">
          <p>
            {leftText(why)}: {amountText(one)}
          </p>
          <First
            rows={one.names
              .filter((name) => !isTold(name))
              .map((name) => <Foreign mono>{name}</Foreign>)}
            more={one.unnamed}
          />
        </div>
      ))}
      {servers && (
        <div className="space-y-1">
          <p>{servers}</p>
          {not.mcp_servers && (
            <More label="Show">
              <Names names={[...not.mcp_servers, ...unnamed(not.more_mcp_servers)]} />
            </More>
          )}
        </div>
      )}
      {plugins && (
        <div className="space-y-1">
          <p>{plugins}</p>
          {not.plugins && (
            <More label="Show">
              <Names names={[...not.plugins, ...unnamed(not.more_plugins)]} />
            </More>
          )}
        </div>
      )}
      {fromTripleC > 0 && (
        <p>
          {several(fromTripleC, "thing", "things")} that Triple-C installs by itself. It
          does so there, too.
        </p>
      )}
      {fromMarketplace > 0 && (
        <p>
          {several(fromMarketplace, "thing", "things")} from the marketplace. Install them
          again there.
        </p>
      )}
      {(left.length > 0 || not.other_plans.length > 0) && (
        <More label="Other files of Claude Code">
          <ul className="space-y-1.5 text-xs">
            {left.map(([why, one]) => (
              <li key={why}>
                {leftText(why)}: {amountText(one)}
                <Names names={[...one.names, ...unnamed(one.unnamed)]} />
              </li>
            ))}
            {not.other_plans.length > 0 && (
              <li>
                {knowsAllPlans
                  ? "Plans that belong to no conversation"
                  : "Plans that belong to none of the conversations that were looked into"}
                <Names names={[...not.other_plans.map(ownName), ...unnamed(unlisted.other_plans)]} />
              </li>
            )}
          </ul>
        </More>
      )}
    </section>
  );
}

function repositoryText({
  not_pushed,
  changed,
  stashes,
}: {
  not_pushed: number | null;
  changed: number | null;
  stashes: number | null;
}): string {
  if (not_pushed === null || changed === null) return "what is not pushed could not be found out.";
  const uncounted = stashes === null ? " Stashes could not be counted." : "";
  const open = [
    not_pushed > 0 && `${several(not_pushed, "commit is", "commits are")} not pushed`,
    changed > 0 && `${several(changed, "file is", "files are")} changed`,
    stashes && `${several(stashes, "stash is", "stashes are")} only here`,
  ].filter((one): one is string => Boolean(one));
  if (open.length > 0) return `${inOne(open)}.${uncounted}`;
  return uncounted ? `all commits are pushed.${uncounted}` : "all is pushed.";
}
