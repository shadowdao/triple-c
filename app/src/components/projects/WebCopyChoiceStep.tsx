import { useState } from "react";
import type { WebCopyInventory, WebCopyOwn } from "../../lib/types";
import Button from "../ui/Button";
import { Foreign, More, Names, Note, Tick } from "./WebCopyParts";
import { needsYes, type Picked } from "./webCopyChoice";
import { bringsText, inOne, leftText, ownName, several, size } from "./webCopyText";

/** So many conversations are shown at first; there can be thousands. */
const ROWS = 100;

interface Props {
  there: WebCopyInventory;
  picked: Picked;
  onChange: (picked: Picked) => void;
}

const day = (seconds: number) =>
  new Date(seconds * 1000).toLocaleDateString(undefined, { dateStyle: "medium" });

/** What to copy, and what is not copied. */
export default function WebCopyChoiceStep({ there, picked, onChange }: Props) {
  const [rows, setRows] = useState(ROWS);
  const { conversations } = there;
  const chosen = conversations.filter((one) => picked.conversations.has(one.name));
  const sum = (sizes: number[]) => sizes.reduce((all, one) => all + one, 0);
  const work = sum(chosen.map((one) => one.work.bytes));
  const plans = new Set(chosen.flatMap((one) => one.plans)).size;
  const notes = sum(there.memory.map((one) => one.amount.files));
  const own = [
    { title: "Skills", all: there.skills },
    { title: "Agents", all: there.agents },
    { title: "Commands", all: there.commands },
  ].filter(({ all }) => all.length > 0);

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
        This copies the project&rsquo;s conversations with Claude into a system of Triple-C Web, so
        that you can go on there. The project here stays as it is.
      </p>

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
              hint={`The newest is from ${day(conversations[0].time)}.`}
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
        {notes > 0 && (
          <Tick checked={picked.memory} onChange={(memory) => onChange({ ...picked, memory })}>
            Claude&rsquo;s memory ({several(notes, "note", "notes")})
          </Tick>
        )}
        {there.instructions !== null && (
          <Tick
            checked={picked.instructions}
            onChange={(instructions) => onChange({ ...picked, instructions })}
          >
            The project&rsquo;s instructions for Claude
          </Tick>
        )}
        {own.map(({ title, all }) => (
          <fieldset key={title} className="space-y-1.5 min-w-0">
            <legend className="text-[13px] font-medium text-[var(--text-primary)]">{title}</legend>
            {all.map((one) => (
              <Tick
                key={one.name}
                checked={picked.own.has(one.name)}
                onChange={(isChosen) => pickOwn(one, isChosen)}
                hint={
                  one.brings.length > 0 && (
                    <span className="text-[var(--warning)]">
                      Brings {bringsText(one.brings)}. Only copy it if you know it.
                    </span>
                  )
                }
              >
                <Foreign>{ownName(one.name)}</Foreign>
              </Tick>
            ))}
          </fieldset>
        ))}
      </section>

      <NotCopied there={there} />

      {needsYes(chosen.length > 0, picked.memory && notes > 0) && (
        <Note>
          <Tick checked={picked.knows} onChange={(knows) => onChange({ ...picked, knows })}>
            <strong>I know that conversations and notes can contain passwords and keys</strong> that
            Claude has seen. They are copied as they are.
          </Tick>
        </Note>
      )}
    </div>
  );
}

function NotCopied({ there }: { there: WebCopyInventory }) {
  const not = there.not_copied;
  const list = (names: string[] | null, one: string, more: string) =>
    names === null
      ? `The ${more} could not be read.`
      : names.length > 0 && `${several(names.length, one, more)}, to be added again there.`;
  const servers = list(not.mcp_servers, "MCP server", "MCP servers");
  const plugins = list(not.plugins, "plugin", "plugins");
  const left = Object.entries(not.left);
  return (
    <section
      aria-label="Not copied"
      className="border border-[var(--border-color)] rounded-[var(--radius-panel)] bg-[var(--bg-secondary)] px-3.5 py-3 space-y-2 text-[13px] text-[var(--text-secondary)]"
    >
      <h3 className="font-medium text-[var(--text-primary)]">Not copied</h3>
      <div className="space-y-1">
        <p>
          Sign-ins, keys, tokens and environment variables, so that they stay on this computer. Set up
          there what you need.
        </p>
        {not.environment.length > 0 && (
          <More label={several(not.environment.length, "variable", "variables")}>
            <Names names={not.environment} />
          </More>
        )}
      </div>
      <div className="space-y-1">
        <p>Your files. Push them, and clone them there.</p>
        {not.repositories === null && <p>What is not pushed could not be found out.</p>}
        {not.repositories && not.repositories.length > 0 && (
          <More label={several(not.repositories.length, "repository", "repositories")}>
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
            </ul>
          </More>
        )}
      </div>
      {servers && (
        <div className="space-y-1">
          <p>{servers}</p>
          {not.mcp_servers && (
            <More label="Show">
              <Names names={not.mcp_servers} />
            </More>
          )}
        </div>
      )}
      {plugins && (
        <div className="space-y-1">
          <p>{plugins}</p>
          {not.plugins && (
            <More label="Show">
              <Names names={not.plugins} />
            </More>
          )}
        </div>
      )}
      {not.from_marketplace.length > 0 && (
        <p>
          {several(not.from_marketplace.length, "thing", "things")} from the marketplace. Install them
          again there.
        </p>
      )}
      {(left.length > 0 || not.other_plans.length > 0) && (
        <More label="Other files of Claude Code">
          <ul className="space-y-1.5 text-xs">
            {left.map(([why, { files, bytes, names }]) => (
              <li key={why}>
                {leftText(why)}: {several(files, "file", "files")}, {size(bytes)}
                <Names names={names} />
              </li>
            ))}
            {not.other_plans.length > 0 && (
              <li>
                Plans that belong to no conversation
                <Names names={not.other_plans.map(ownName)} />
              </li>
            )}
          </ul>
        </More>
      )}
      {not.is_incomplete && <p>Some folders could not be read, so there may be more.</p>}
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
  const open = [
    not_pushed > 0 && `${several(not_pushed, "commit is", "commits are")} not pushed`,
    changed > 0 && `${several(changed, "file is", "files are")} changed`,
    stashes && `${several(stashes, "stash is", "stashes are")} only here`,
  ].filter((one): one is string => Boolean(one));
  return open.length > 0 ? `${inOne(open)}.` : "all is pushed.";
}
