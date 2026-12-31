import type {
  WebCopyAside,
  WebCopyFolderKey,
  WebCopyFolderRepository,
  WebCopyFolderWhy,
  WebCopyHistory,
  WebCopyHistoryOpen,
  WebCopyObstacle,
  WebCopyOverLimit,
  WebCopyRunsWord,
} from "../../lib/types";
import { inOne, several, size } from "./webCopyText";

/** The words of "Copy to Triple-C Web" for files of the project, for people who do not know git well. */

export const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

const count = (many: number) => many.toLocaleString("en");

/** Why the history of a repository cannot come: the reason, and what somebody can do. */
const OBSTACLES: Record<WebCopyObstacle, [reason: string, help?: string]> = {
  "under-way": [
    "a merge, a rebase or something like it is not finished",
    "Finish it or end it, then look again.",
  ],
  busy: ["something is working in it right now", "Look again in a moment."],
  "no-room": ["it was changed while it was copied, and there was no room to send it once more"],
  borrowed: ["a part of it is in another repository on this computer"],
  partial: ["only a part of it was cloned, and Git gets the rest when it needs it"],
  form: ["it is kept in a form that cannot be copied yet"],
  elsewhere: ["its Git folder is outside of this project"],
  "of-submodule": ["it is a worktree of a submodule"],
  "main-stays": ["it belongs to a repository whose history does not come"],
  circle: ["it and another repository are inside of each other"],
  link: ["something in its Git folder is a link"],
  index: ["Git's list of files has a path in it that is not allowed"],
  branch: ["the name of its branch cannot be used there"],
  "stash-log": ["there is an address with a password in the list of its stashes"],
  unreadable: ["something in its Git folder cannot be read"],
  git: ["Git could not read it, or needed too long"],
  "split-index": [
    "Git keeps its list of files in two parts",
    "In a terminal, “git update-index --no-split-index” changes that. Then look again.",
  ],
  "ref-not-text": ["the name of a branch or a tag has characters that cannot be read"],
  "too-large": ["one of its files is larger than 8 GB"],
  "long-path": ["the path of one of its files is too long"],
  off: ["it is in a folder that is not ticked"],
};

const obstacle = (word: string): [string, string?] =>
  OBSTACLES[word as WebCopyObstacle] ?? ["the system could not take it"];

export const obstacleText = (word: string) => obstacle(word)[0];
export const obstacleHelp = (word: string) => obstacle(word)[1] ?? "";

/**
 * What is not known of a history, before somebody says yes to it: what is so, what that has to do
 * with the history, and what could not be checked.
 */
const OPEN: Record<WebCopyHistoryOpen, string> = {
  gone: "Some files were deleted here, and that is not committed yet. They are still in the history, and Triple-C could not check them for keys. This is common while you work.",
  files:
    "Some files are too large, or cannot be read. They are in the history too, and Triple-C could not check them for keys.",
  names: "The history is very long, and Triple-C could not check all names in it for keys.",
  index:
    "Git keeps a list of files, which comes with the history. Triple-C could not read all of it, so it could not check all names for keys.",
  hidden:
    "Git does not show all of the history, for example because only the newest part was cloned. If more of it is there, it comes too, and Triple-C could not check that for keys.",
  worktree:
    "It has a worktree elsewhere, which shares this history. Triple-C could not check for keys what was added there.",
  git: "Git did not answer all questions about the history, so Triple-C could not check all of it for keys.",
};

/** Why a history needs a yes, one sentence each, what is found by name first. */
export function questionsOf({ reasons, more_reasons, open }: WebCopyHistory): string[] {
  const of = (why: WebCopyFolderWhy) => reasons.filter((one) => one.why === why).length;
  const [byName, inFile, doubtful] = [of("key"), of("has-key"), of("doubtful")];
  const said: string[] = [];
  if (byName > 0) {
    said.push(
      byName === 1
        ? "In its history is 1 name that looks like a key."
        : `In its history are ${count(byName)} names that look like keys.`,
    );
  }
  if (inFile > 0) {
    said.push(
      inFile === 1
        ? "1 file has a key or a token in it, and the history has that file too."
        : `${count(inFile)} files have a key or a token in them, and the history has these files too.`,
    );
  }
  if (doubtful > 0) {
    said.push(
      doubtful === 1
        ? "1 file in the history has a word such as “secret” in its name."
        : `${count(doubtful)} files in the history have a word such as “secret” in their names.`,
    );
  }
  if (more_reasons > 0) said.push(`${several(more_reasons, "more thing", "more things")} like these.`);
  return [...said, ...open.map((word) => OPEN[word] ?? OPEN.git)];
}

/** Behind the name of one that may be a key. */
export function keyText(why: WebCopyFolderWhy): string {
  if (why === "has-key") return "has a key or a token in it";
  if (why === "doubtful") return "has a word of keys in its name";
  return "looks like a key by its name";
}

/** Without it git there misses it. */
export const missedText = ({ is_tracked }: WebCopyFolderKey) =>
  is_tracked ? "Git knows this file, so it will call it deleted there." : "";

/** Of a file that stays here and that Git has. */
export const STILL_IN_HISTORY =
  "Do not commit that there, or it is deleted for others too. What was committed of it before is still in the history.";

/** How a repository is: what is not known is said to be not known. */
export function repositoryText(one: WebCopyFolderRepository): string {
  const { ahead, changed, stashes, pushed } = one;
  const known = (many: number | null, single: string, more: string, not: string) =>
    many === null ? not : many > 0 && several(many, single, more);
  const open = [
    known(ahead, "commit not pushed", "commits not pushed", "commits not pushed: not known"),
    known(changed, "file changed or new", "files changed or new", "changed files: not known"),
    known(stashes, "stash", "stashes", "stashes: not known"),
  ].filter((text): text is string => Boolean(text));
  if (open.length > 0) return `${open.join(", ")}.`;
  return pushed === "all"
    ? "all branches and tags are pushed, as far as is known here. Cloning it there is quicker."
    : "it is not known whether all branches and tags are pushed.";
}

/** Of one thing that does not come: "cannot be copied: …". */
const CANNOT_COME: Partial<Record<WebCopyFolderWhy, string>> = {
  name: "the system would not take its name",
  "token-in-name": "there is a token in its name",
  link: "it is a link that leads out of the folder, or into a Git folder",
  special: "it is neither a file nor a folder",
  unreadable: "it could not be read",
  "too-large": "it is larger than 8 GB",
  "not-a-repository": "it is a Git folder that Git cannot use",
  "makes-repository": "it would turn the whole workspace into a Git repository",
};

export const cannotComeText = (why: string) =>
  CANNOT_COME[why as WebCopyFolderWhy] ?? "the system would not take it";

/** The same of several, as a row of a list: "3 links that …". */
const STAYS: Partial<Record<WebCopyFolderWhy, [string, string]>> = {
  name: ["name that the system would not take", "names that the system would not take"],
  "token-in-name": ["name with a token in it", "names with a token in them"],
  link: [
    "link that leads out of the folder, or into a Git folder",
    "links that lead out of the folder, or into a Git folder",
  ],
  special: ["thing that is neither a file nor a folder", "things that are neither files nor folders"],
  unreadable: ["thing that could not be read", "things that could not be read"],
  "too-large": ["file that is larger than 8 GB", "files that are larger than 8 GB"],
  "not-a-repository": ["Git folder that Git cannot use", "Git folders that Git cannot use"],
  "makes-repository": [
    "thing that would turn the whole workspace into a Git repository",
    "things that would turn the whole workspace into a Git repository",
  ],
};

export function staysText(why: string, many: number): string {
  const [one, more] = STAYS[why as WebCopyFolderWhy] ?? [
    "thing that the system would not take",
    "things that the system would not take",
  ];
  return several(many, one, more);
}

const ASIDE: Record<WebCopyAside, (many: number) => string> = {
  submodule: (many) =>
    `${several(many, "submodule", "submodules")} without a folder here. Commits that are only in ${many === 1 ? "it" : "them"} stay here`,
  worktree: (many) =>
    `${several(many, "worktree", "worktrees")} whose folder is elsewhere or gone. What is staged there stays here`,
  "bare-repository": (many) =>
    `${several(many, "Git repository", "Git repositories")} without files, of which something is missing. Git cannot use ${many === 1 ? "it" : "them"} there`,
  "in-git": (many) =>
    `${several(many, "unknown thing", "unknown things")} in a Git folder. ${many === 1 ? "It stays" : "They stay"} here`,
  "empty-folder": (many) =>
    `${several(many, "empty folder. It is", "empty folders. They are")} not made there`,
  "turned-link": (many) =>
    `${several(many, "link that is", "links that are")} written in another way there. Git will call ${many === 1 ? "it" : "them"} changed`,
};

export const asideText = (why: string, many: number) =>
  (ASIDE[why as WebCopyAside] ?? ((some: number) => several(some, "other thing", "other things")))(
    many,
  );

/** `move_to_web::folders::config::Lost`. */
const LOST: Record<string, string> = {
  author: "the author's name and address",
  usual: "usual settings of Git",
  sparse: "which files were left out on purpose (sparse checkout)",
  "of-worktree": "settings of one worktree",
  locked: "the lock of a worktree",
  filter: "filters",
  alias: "short names for commands",
  include: "settings from other files",
  credential: "sign-ins",
  "instead-of": "other names for addresses",
  attributes: "attributes",
  remote: "a remote whose address has a sign-in in it, or is a path",
  password: "the password in the address of a remote (the remote itself comes)",
  follows: "what a branch follows",
  submodule: "a submodule",
  other: "other settings",
};

export const lostText = ({ lost, hooks }: WebCopyFolderRepository) =>
  inOne(
    lost.map((word) => (word === "hooks" ? `hooks (${count(hooks)})` : (LOST[word] ?? LOST.other))),
  );

/** What can run something, as a head above the names. */
const RUNS: Record<WebCopyRunsWord, string> = {
  "claude-settings": "Settings of Claude Code: can bring hooks and permissions",
  mcp: "MCP servers: programs that Claude starts",
  "vscode-tasks": "Tasks of VS Code",
  envrc: "Commands that run when you enter the folder (.envrc)",
  mise: "Commands that run when you enter the folder (mise.toml)",
  "code-workspace": "Workspaces of VS Code: can bring tasks and settings",
  "bare-repository": "Git repositories without files: their settings can run something",
  "claude-skill": "Skills for Claude that can run or allow something",
  "claude-agent": "Agents for Claude that can run or allow something",
  "claude-command": "Commands for Claude that can run or allow something",
};

export const runsText = (word: string) => RUNS[word as WebCopyRunsWord] ?? "Something unknown";

export function overText({ what, has, most }: WebCopyOverLimit): string {
  const amount = (many: number) => {
    if (what === "bytes") return size(many);
    if (what === "folders") return `${count(many)} folders and repositories`;
    if (what === "names") return `${size(many)} of names`;
    return `${count(many)} files`;
  };
  return `One copy can hold ${amount(most)}, and this is ${amount(has)}.`;
}

/** What git finds there that is another thing than here. */
const DIFFERS: Record<string, string> = {
  head: "the current commit",
  branch: "the branch",
  branches: "the branches",
  stashes: "the stashes",
  changed: "the changed files",
  new: "the new files",
  fsck: "something is damaged",
  tie: "the tie to its repository",
  git: "Git could not look",
  memory: "Git needed too much memory",
  time: "Git needed too long",
};

export const differsText = (what: string[]) =>
  inOne(what.map((word) => DIFFERS[word] ?? "something else"));

/** Why only the files of a folder are in the system. */
const NO_HISTORY: Record<string, string> = {
  index: "a path in Git's list of files is not allowed",
  replace: "it has commits that take the place of others",
  git: "Git could not read it there",
  memory: "Git needed too much memory",
  time: "Git needed too long",
  "no-repository": "the history of the repository that it belongs to did not come",
};

export const noHistoryText = (why: string) => NO_HISTORY[why] ?? "the system could not take it";

/** Why a folder or a loose file is not in its place. */
const NOT_PLACED: Record<string, string> = {
  damaged: "it did not arrive whole",
  "in-the-way": "no name was free for it",
  "no-repository": "the repository that it belongs to did not get its place",
  lost: "it was removed there meanwhile",
  unknown: "the system does not know what became of it. Look on its page",
  repository: "it would turn the workspace into a Git repository",
};

export const notPlacedText = (why: string | null) =>
  (why && NOT_PLACED[why]) || "the system could not do it";
