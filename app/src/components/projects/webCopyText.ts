import { formatBytes } from "../../lib/formatBytes";
import type { WebCopyBehindWhy, WebCopyBrings, WebCopyProgress, WebCopyThing } from "../../lib/types";
import { cannotComeText, obstacleText } from "./webCopyFilesText";

/** The words of "Copy to Triple-C Web". Those for problems come from `move_to_web/problem.rs`. */

/** What a skill, an agent or a command can run or allow. */
const BRINGS: Record<WebCopyBrings, string> = {
  hooks: "hooks, which run commands by themselves",
  mcpServers: "MCP servers, which are programs that Claude starts",
  permissionMode: "a permission mode of its own",
  initialPrompt: "a prompt that it begins with by itself",
  "allowed-tools": "tools that Claude may use without asking",
  commands: "commands that run as soon as it is used",
  programs: "programs",
  unclear: "something that could not be read for sure",
};

export const bringsText = (brings: WebCopyBrings[]) =>
  inOne(brings.map((one) => BRINGS[one] ?? BRINGS.unclear));

/** Why files of `~/.claude` stay here: `move_to_web::rules::Why`. */
const LEFT: Record<string, string> = {
  "sign-in": "Sign-ins and keys of Claude Code",
  settings: "Settings, permissions and hooks",
  history: "What was typed and pasted, and earlier versions of files",
  scheduler: "Scheduled tasks",
  plugins: "Files of plugins",
  state: "Files that are only true in this container",
  hidden: "Hidden files",
  key: "Keys or passwords, by their names",
  "has-key": "Files with a key or a token in them",
  "not-yet": "Your own files that this app does not copy yet",
  link: "Links",
  special: "Neither files nor folders",
  name: "Names that the system would not take",
  "too-large": "Files that are too large",
  "no-conversation": "Leftovers of conversations that are gone",
  unknown: "Files of unknown kinds",
};

export const leftText = (why: string) => LEFT[why] ?? LEFT.unknown;

/**
 * Of these somebody would think that they were copied, so they are not put
 * below a fold. The others are Claude Code's own.
 */
const MISSED = ["has-key", "key", "not-yet", "too-large", "name", "link", "special", "unknown"];

export const isMissed = (why: string) => MISSED.includes(why) || !(why in LEFT);

/** The same reasons, behind the name of one file of a skill. */
const BESIDE: Record<string, string> = {
  key: "named like a key or password",
  "has-key": "has a key or token in it",
  "too-large": "too large",
  link: "a link",
  hidden: "hidden",
  name: "a name that the system would not take",
  special: "neither a file nor a folder",
};

export const besideText = (why: string) => BESIDE[why] ?? "of a kind that is not copied";

/** Why the system's own stayed, or something could not be put in its place. */
const WHY: Record<string, string> = {
  other: "Another one of this name is there, and stays as it is.",
  "left-out": "There are notes there already, and you chose to leave these out.",
  "in-the-way": "Something else is in its place, and stays there.",
  "no-conversation": "The conversation that it belongs to was not copied.",
  damaged: "It did not arrive whole.",
};

export const whyText = (why: string | null) =>
  (why && WHY[why]) || "The system could not take it.";

const STAYED: Record<string, string> = {
  gone: "was gone, or could not be read",
  grown: "has grown too much meanwhile",
  empty: "has nothing in it",
  changed: "has changed since you chose it",
  "has-key": "has a key or a token in it now",
};

/** Only of files of the project: `move_to_web::copying::StayedWhy`. */
const STAYED_OF_PROJECT: Record<string, string> = {
  removed: "was removed after you chose it",
  off: "is new, and of a kind that is only copied if you tick it",
  runs: "is new, and can run something by itself. Nobody has agreed to it",
  "of-git": "is a part of Git that has no place in the system",
  "history-has-key": "came without its history: something in it looks like a key",
  "history-unsure": "came without its history: not all of it could be looked through any more",
  "off-now": "is ignored by Git now, or can be made again, so it was not copied",
  "not-chosen": "was left out when you chose, so it stays left out",
  unlisted:
    "could not be looked through, so what is new or changed in it, its links and its Git history are not copied. Files that had come before stay there",
  "no-room":
    "was changed after it had been sent, or is new, and there is no room to send it. If an older copy of it had come, it is taken out of the system again",
  unsearched:
    "is new or has grown since you chose, and could not be searched for keys, mostly because it is too large",
  "key-sent":
    "has a key or a token in it. An earlier version of it had been sent, which was too large to be searched, so the key may have been in it. That is taken out of the system again, but change the key to be safe",
  "history-key-sent":
    "came without its history: something in it looks like a key, which was found only after a part of the history had been sent, so it may have been sent with it. That is taken out of the system again, but if it is a key, change it to be safe",
};

export function stayedText(why: WebCopyBehindWhy): string {
  if (typeof why === "string") return STAYED[why] ?? STAYED_OF_PROJECT[why] ?? "was not copied";
  return "history" in why
    ? `came without its history: ${obstacleText(why.history)}`
    : `cannot be copied: ${cannotComeText(why["cannot-come"])}`;
}

/** One, and several. */
const THINGS: [string, string, string][] = [
  ["folder", "folder of the project", "folders of the project"],
  ["file", "file beside the folders", "files beside the folders"],
  ["conversation", "conversation", "conversations"],
  ["memory", "folder with Claude's notes", "folders with Claude's notes"],
  ["plan", "plan", "plans"],
  ["skill", "skill", "skills"],
  ["agent", "agent", "agents"],
  ["command", "command", "commands"],
  ["instructions", "file with instructions", "files with instructions"],
];

export const several = (count: number, one: string, more: string) =>
  `${count.toLocaleString("en")} ${count === 1 ? one : more}`;

/** "a, b and c". */
export function inOne(texts: string[]): string {
  return texts.length < 2
    ? (texts[0] ?? "")
    : `${texts.slice(0, -1).join(", ")} and ${texts[texts.length - 1]}`;
}

/** How many of each kind have this status, such as "7 conversations and 1 plan". */
export const thingsWith = (counts: Record<string, Record<string, number>>, status: string) =>
  inOne(
    THINGS.map(([kind, one, more]) => {
      const count = counts?.[kind]?.[status] ?? 0;
      return count > 0 ? several(count, one, more) : "";
    }).filter(Boolean),
  );

export const kindText = (kind: string) =>
  THINGS.find(([known]) => known === kind)?.[1] ?? "file";

/** `skills/peel` is "peel": its kind stands beside it. */
export function thingName({ kind, name, title }: WebCopyThing): string {
  if (title) return title;
  if (kind === "memory") return "Claude's notes";
  return ownName(name);
}

/** Without the folder that says its kind. */
export const ownName = (name: string) =>
  name.replace(/^(skills|agents|commands|plans)\//, "").replace(/\.md$/, "");

export const size = (bytes: number) => formatBytes(bytes, { binary: true });

export function stageText(progress: WebCopyProgress): string {
  switch (progress.stage) {
    case "beginning":
      return "The system makes room…";
    case "packing":
      return "Reading in the project's container…";
    case "sending":
      return "Sending…";
    case "unpacking":
      return "The system unpacks and checks what came…";
    case "placing":
      return progress.steps === undefined
        ? "The system puts everything into its place…"
        : "The system puts everything into its place, and Git checks it. This can take long with a large repository.";
    default:
      return "Almost done…";
  }
}

export function timeLeft(seconds: number): string {
  if (seconds < 60) return "less than a minute";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `about ${several(minutes, "minute", "minutes")}`;
  const hours = Math.round(minutes / 60);
  return hours < 48 ? `about ${several(hours, "hour", "hours")}` : "more than two days";
}

export const STOPPED_PROJECT =
  "Start the project first. Its conversations can only be read while it runs.";
