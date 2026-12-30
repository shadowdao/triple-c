import { useId, type ReactNode } from "react";
import type {
  WebCopyFolder,
  WebCopyFolderKey,
  WebCopyFolderRepository,
  WebCopyFolders,
  WebCopyNamed,
} from "../../lib/types";
import { First, Foreign, More, Note, Tick } from "./WebCopyParts";
import {
  inTheWay,
  isAsked,
  isEmptyFolder,
  isInOffLine,
  withTick,
  type PickedFiles,
} from "./webCopyFiles";
import {
  asideText,
  capital,
  keyText,
  lostText,
  missedText,
  obstacleHelp,
  obstacleText,
  overText,
  questionsOf,
  repositoryText,
  staysText,
} from "./webCopyFilesText";
import { several, size } from "./webCopyText";

/** So many ticks of one kind are shown at once; the others are below a fold. */
const ROWS = 4;

interface Props {
  there: WebCopyFolders;
  picked: PickedFiles;
  onChange: (picked: PickedFiles) => void;
}

/** The folders of the project: which come, with what of them, and what stays here. */
export default function WebCopyFilesStep({ there, picked, onChange }: Props) {
  const { folders, loose } = there;
  const shown = folders.filter((one) => picked.folders.has(one.path));
  const repositories = shown.flatMap((one) =>
    one.repositories.filter((git) => !isInOffLine(one, git.path, picked)),
  );
  const withHistory = repositories.some((one) => inTheWay(one).length === 0);
  const tick = (what: keyof PickedFiles) => (paths: string[], isOn: boolean) =>
    onChange({ ...picked, [what]: withTick(picked[what], paths, isOn) });

  return (
    <div className="space-y-4 text-[13px] text-[var(--text-secondary)]">
      <p>
        Choose the folders to copy. They come as they are now, also with work that is not committed.
        The folders here stay as they are.
      </p>
      {there.is_incomplete && (
        <Note>
          <p>
            Not everything could be looked through: a folder could not be read. There may be more
            than is shown here, and that is not copied.
          </p>
        </Note>
      )}
      {folders.length + loose.length === 0 && <p>There are no folders in this project that can be copied.</p>}

      {folders.length > 0 && (
        <ul aria-label="Folders" className="space-y-3">
          {folders.map((one) => (
            <li key={one.path}>
              <Folder one={one} picked={picked} tick={tick} />
            </li>
          ))}
        </ul>
      )}
      {there.more_folders > 0 && (
        <p className="text-xs text-[var(--warning)]">
          {several(there.more_folders, "more folder is", "more folders are")} not listed here, and
          not copied.
        </p>
      )}

      {loose.length > 0 && (
        <Group title="Files beside the folders">
          <Rows
            rows={loose.map((one) => (
              <Tick
                key={one.path}
                checked={picked.loose.has(one.path)}
                onChange={(isOn) => tick("loose")([one.path], isOn)}
              >
                <Foreign mono>{one.name}</Foreign> {size(one.bytes)}
                {one.key !== null && `, ${keyText(one.key)}`}
              </Tick>
            ))}
          />
          <NotListed count={there.more_loose} />
        </Group>
      )}
      <Kept title="Also good to know" stays={there.stays} />

      <div className="space-y-1.5 text-xs">
        {withHistory && (
          <p>
            The history is what Git keeps of earlier work: commits, branches, tags and stashes. Only
            the names of files are looked at in it, not what was in older versions. What nothing
            points to any more, such as a dropped stash, is not looked at either, and may come too.
          </p>
        )}
        <p>
          Triple-C looks for keys and passwords, and does not tick what it finds. This search is a
          help and no promise: look yourself if you are not sure.
        </p>
      </div>
    </div>
  );
}

type OnTick = (what: keyof PickedFiles) => (paths: string[], isOn: boolean) => void;

function Folder({ one, picked, tick }: { one: WebCopyFolder; picked: PickedFiles; tick: OnTick }) {
  const isOn = picked.folders.has(one.path);
  const isEmpty = isEmptyFolder(one);
  const isLarge = !one.is_on && !isEmpty && one.over === null;
  // What is in a line that is off is told by that line.
  const repositories = one.repositories.filter((git) => !isInOffLine(one, git.path, picked));
  return (
    <div className="space-y-2">
      <Tick
        checked={isOn}
        disabled={isEmpty}
        onChange={(now) => tick("folders")([one.path], now)}
        hint={
          <>
            {isEmpty
              ? "Nothing in it can be copied as it is."
              : `${size(one.amount.bytes)}, ${several(one.amount.files, "file", "files")}`}
            {isLarge && !isOn && ". It is large, so it is not ticked."}
          </>
        }
      >
        <strong>
          <Foreign>{one.name}</Foreign>
        </strong>
      </Tick>
      {one.over && (
        <Note>
          <p>
            {overText(one.over)} Leave out something in <Foreign mono>{one.over.name}</Foreign>.
          </p>
        </Note>
      )}
      {isOn && (
        <div className="pl-5 space-y-2.5">
          {repositories.map((git) => (
            <Repository
              key={git.path}
              one={git}
              isFolder={git.path === one.path}
              isChosen={picked.history.has(git.path)}
              onChange={(now) => tick("history")([git.path], now)}
            />
          ))}
          <Keys one={one} picked={picked} tick={tick} />
          <Lines one={one} picked={picked} tick={tick} />
          <Kept
            title={
              <>
                Also good to know about <Foreign>{one.name}</Foreign>
              </>
            }
            stays={one.stays}
            folder={one}
            repositories={repositories}
          />
        </div>
      )}
    </div>
  );
}

function Repository({
  one,
  isFolder,
  isChosen,
  onChange,
}: {
  one: WebCopyFolderRepository;
  /** The folder is the repository, so its name stands above already. */
  isFolder: boolean;
  isChosen: boolean;
  onChange: (isChosen: boolean) => void;
}) {
  const obstacles = inTheWay(one);
  return (
    <div className="space-y-1.5">
      <p className="text-xs">
        {!isFolder && (
          <>
            <Foreign mono>{one.name}</Foreign>:{" "}
          </>
        )}
        Git,{" "}
        {one.branch === null ? (
          "on no branch"
        ) : (
          <>
            branch <Foreign mono>{one.branch}</Foreign>
          </>
        )}
        : {repositoryText(one)}
        {one.of !== null && (
          <>
            {" "}
            {one.is_worktree ? "It is a worktree of" : "It belongs to"} <Foreign mono>{one.of}</Foreign>.
          </>
        )}
        {one.unwatched > 0 &&
          ` Git was told not to watch ${several(one.unwatched, "file", "files")}. Whether ${one.unwatched === 1 ? "it is" : "they are"} changed is not known.`}
      </p>
      {obstacles.length > 0 && (
        <Note>
          <p>
            <strong>
              The history of <Foreign>{one.name}</Foreign> cannot be copied.
            </strong>{" "}
            {obstacles.map((word) => `${capital(obstacleText(word))}. ${obstacleHelp(word)}`.trim()).join(" ")}{" "}
            Its files come as they are now.
          </p>
        </Note>
      )}
      {isAsked(one) && <Question one={one} isChosen={isChosen} onChange={onChange} />}
    </div>
  );
}

/** The reason first, the names behind one press, and one tick. */
function Question({
  one,
  isChosen,
  onChange,
}: {
  one: WebCopyFolderRepository;
  isChosen: boolean;
  onChange: (isChosen: boolean) => void;
}) {
  const title = useId();
  const { reasons, more_reasons, amount } = one.history;
  return (
    <div role="group" aria-labelledby={title}>
      <Note>
        <p id={title}>
          <strong>
            History of <Foreign>{one.name}</Foreign>
          </strong>{" "}
          ({size(amount.bytes)})
        </p>
        {questionsOf(one.history).map((text) => (
          <p key={text}>{text}</p>
        ))}
        {reasons.length > 0 && (
          <More label={reasons.length + more_reasons === 1 ? "Show the name" : "Show the names"}>
            <First
              rows={reasons.map(({ name, why }) => (
                <>
                  <Foreign mono>{name}</Foreign> {keyText(why)}
                </>
              ))}
              more={more_reasons}
            />
          </More>
        )}
        <Tick
          checked={isChosen}
          onChange={onChange}
          hint="Without it, the files come as they are now, but no commits, branches or stashes."
        >
          Copy the history too
        </Tick>
      </Note>
    </div>
  );
}

function Keys({ one, picked, tick }: { one: WebCopyFolder; picked: PickedFiles; tick: OnTick }) {
  const keys = one.keys.filter((key) => !isInOffLine(one, key.path, picked));
  const { doubtful } = one;
  const paths = doubtful.map((key) => key.path);
  const isAll = paths.length > 0 && paths.every((path) => picked.keys.has(path));
  return (
    <>
      {keys.length > 0 && (
        <Group
          title="These look like keys or passwords"
          hint="They stay here unless you tick them. Only tick what you need there."
        >
          <Rows
            rows={keys.map((key) => (
              <KeyTick
                key={key.path}
                one={key}
                isChosen={picked.keys.has(key.path)}
                onChange={(isOn) => tick("keys")([key.path], isOn)}
              />
            ))}
          />
          <NotListed count={one.more_keys} what="look like keys" single="looks like a key" />
        </Group>
      )}
      {doubtful.length > 0 && (
        <Group
          title={`${several(doubtful.length, "program has", "programs have")} a word such as “secret” or “token” in ${doubtful.length === 1 ? "its name" : "their names"}`}
          hint={`No key was found in ${doubtful.length === 1 ? "it" : "them"}.`}
        >
          <First rows={doubtful.map((key) => <Foreign mono>{key.name}</Foreign>)} most={3} />
          <Tick
            checked={isAll}
            isPartly={!isAll && paths.some((path) => picked.keys.has(path))}
            onChange={(isOn) => tick("keys")(paths, isOn)}
            hint={!isAll && doubtful.some((key) => key.is_tracked) && "Without them, Git will call them deleted there."}
          >
            {doubtful.length === 1 ? "Copy it too" : `Copy all ${doubtful.length.toLocaleString("en")}`}
          </Tick>
          <NotListed count={one.more_doubtful} what="are like these" single="is like these" />
        </Group>
      )}
    </>
  );
}

function KeyTick({
  one,
  isChosen,
  onChange,
}: {
  one: WebCopyFolderKey;
  isChosen: boolean;
  onChange: (isChosen: boolean) => void;
}) {
  return (
    <Tick checked={isChosen} onChange={onChange} hint={!isChosen && missedText(one)}>
      <Foreign mono>{one.name}</Foreign> {keyText(one.why)}
    </Tick>
  );
}

function Lines({ one, picked, tick }: { one: WebCopyFolder; picked: PickedFiles; tick: OnTick }) {
  if (one.lines.length + one.more_lines === 0) return null;
  return (
    <Group
      title="Not ticked"
      hint="It can be made again there, or Git ignores it."
    >
      <Rows
        rows={one.lines.map((line) => (
          <Tick
            key={line.path}
            checked={picked.more.has(line.path)}
            onChange={(isOn) => tick("more")([line.path], isOn)}
          >
            <Foreign mono>{line.name}</Foreign> {size(line.amount.bytes)},{" "}
            {line.why === "remade" ? "can be made again there" : "ignored by Git"}
          </Tick>
        ))}
      />
      <NotListed count={one.more_lines} />
    </Group>
  );
}

function Group({ title, hint, children }: { title: string; hint?: string; children: ReactNode }) {
  return (
    <fieldset className="min-w-0 space-y-1">
      <legend className="text-[13px] font-medium text-[var(--text-primary)]">{title}</legend>
      {hint && <p className="text-xs">{hint}</p>}
      {children}
    </fieldset>
  );
}

/** Ticks, the first of them open. */
function Rows({ rows }: { rows: ReactNode[] }) {
  const shown = rows.length <= ROWS + 1 ? rows.length : ROWS;
  return (
    <div className="space-y-1">
      {rows.slice(0, shown)}
      {rows.length > shown && (
        <More label={`${(rows.length - shown).toLocaleString("en")} more`}>
          <div className="max-h-56 overflow-y-auto space-y-1">{rows.slice(shown)}</div>
        </More>
      )}
    </div>
  );
}

function NotListed({
  count,
  what = "",
  single = "",
}: {
  count: number;
  what?: string;
  single?: string;
}) {
  if (count === 0) return null;
  const isOne = count === 1;
  const more = what ? ` ${isOne ? single : what}, and` : "";
  return (
    <p className="text-xs text-[var(--warning)]">
      {count.toLocaleString("en")} more{more} {isOne ? "is" : "are"} not listed here.{" "}
      {isOne ? "It stays" : "They stay"} here.
    </p>
  );
}

/** Everything that does not come as it is, closed until somebody wants to know. */
function Kept({
  title,
  stays,
  folder,
  repositories = [],
}: {
  title: ReactNode;
  stays: WebCopyFolders["stays"];
  folder?: WebCopyFolder;
  repositories?: WebCopyFolderRepository[];
}) {
  const rows: ReactNode[] = [];
  const add = (text: string, named?: WebCopyNamed) => {
    if (named && named.count === 0) return;
    rows.push(
      <>
        <p>{text}</p>
        {named && named.names.length > 0 && (
          <First
            rows={named.names.map((name) => <Foreign mono>{name}</Foreign>)}
            more={named.count - named.names.length}
            most={3}
          />
        )}
      </>,
    );
  };
  for (const [why, named] of Object.entries(stays)) add(`${staysText(why, named.count)}. Not copied.`, named);
  if (folder) {
    add(
      `${several(folder.left_links.count, "link", "links")} that would lead out of the folder. Not copied.`,
      folder.left_links,
    );
    add(
      `${several(folder.not_searched.count, "file comes, but was", "files come, but were")} not searched for keys: too large, or no text.`,
      folder.not_searched,
    );
    for (const [why, named] of Object.entries(folder.aside)) add(`${asideText(why, named.count)}.`, named);
  }
  for (const one of repositories) {
    const of = one.path === folder?.path ? "" : `${one.name}: `;
    if (one.lost.length > 0) add(`${of}Set these up again in Git there: ${lostText(one)}.`);
    add(
      `${of}${several(one.left_refs.count, "branch or tag stays", "branches or tags stay")} here, since the system would not take ${one.left_refs.count === 1 ? "its name" : "their names"}.`,
      one.left_refs,
    );
    if (one.left_logs > 0)
      add(
        `${of}${several(one.left_logs, "log of Git stays", "logs of Git stay")} here, since a password is in ${one.left_logs === 1 ? "it" : "them"}, or nobody could look.`,
      );
  }
  if (rows.length === 0) return null;
  return (
    <More
      label={
        <>
          {title} ({rows.length})
        </>
      }
    >
      <ul className="space-y-1.5 text-xs">
        {rows.map((row, at) => (
          <li key={at}>{row}</li>
        ))}
      </ul>
    </More>
  );
}
