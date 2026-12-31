import type {
  WebCopyChecked,
  WebCopyFolder,
  WebCopyFolderChoice,
  WebCopyFolderRepository,
  WebCopyFolders,
} from "../../lib/types";

/** What is ticked of the files of the project. All are paths. */
export interface PickedFiles {
  folders: Set<string>;
  loose: Set<string>;
  /** Lines that are off at first. */
  more: Set<string>;
  keys: Set<string>;
  history: Set<string>;
}

/** Nothing in it could come, whatever is ticked. */
export const isEmptyFolder = ({ amount, lines, keys, doubtful }: WebCopyFolder) =>
  amount.files + amount.links + lines.length + keys.length + doubtful.length === 0;

/** Never anything that looks like a key, nor a history that something is held against. */
export const pickedFilesAtFirst = (there: WebCopyFolders): PickedFiles => ({
  folders: new Set(
    there.folders.filter((one) => one.is_on && !isEmptyFolder(one)).map((one) => one.path),
  ),
  loose: new Set(there.loose.filter((one) => one.key === null).map((one) => one.path)),
  more: new Set(),
  keys: new Set(),
  history: new Set(),
});

export const withTick = (all: Set<string>, paths: string[], isOn: boolean) => {
  const next = new Set(all);
  for (const path of paths) {
    if (isOn) next.add(path);
    else next.delete(path);
  }
  return next;
};

const isBelow = (path: string, folder: string) =>
  path === folder || path.startsWith(`${folder}/`);

/**
 * The lines of a folder say it, as long as theirs are not ticked. A line can be in another one, as
 * a repository in `node_modules` is: then the inner one says it.
 */
const isInOffLine = (folder: WebCopyFolder, path: string, picked: PickedFiles) => {
  const around = folder.lines.map((line) => line.path).filter((line) => isBelow(path, line));
  const inner = around.reduce((one, other) => (other.length > one.length ? other : one), "");
  return inner !== "" && !picked.more.has(inner);
};

/** What stands in the way of a history, without that it was off: its line is ticked by now. */
export const inTheWay = (one: WebCopyFolderRepository) =>
  one.obstacles.filter((word) => word !== "off");

/** It is asked about only if it could come. */
export const isAsked = (one: WebCopyFolderRepository) =>
  inTheWay(one).length === 0 && one.history.needs_yes;

/**
 * What the page has ticks for in a folder that is ticked. **The page draws these, and the choice is
 * made of these**: a tick below a line that was taken away again is remembered, but it is not to be
 * seen, and so it does not count.
 */
export function shownIn(folder: WebCopyFolder, picked: PickedFiles) {
  const isShown = ({ path }: { path: string }) => !isInOffLine(folder, path, picked);
  return {
    keys: folder.keys.filter(isShown),
    doubtful: folder.doubtful.filter(isShown),
    repositories: folder.repositories.filter(isShown),
  };
}

/** One tick stands for all of these, so it is a yes to all that it stands for now, or to none. */
export const areAllTicked = (all: { path: string }[], ticked: Set<string>) =>
  all.length > 0 && all.every((one) => ticked.has(one.path));

/**
 * What Rust takes. The only place where a choice is made, and only of what the page shows as
 * ticked. Rust refuses anything else (`folders/offered.rs`).
 */
export function filesChoiceOf(
  there: WebCopyFolders,
  picked: PickedFiles,
  runs: string[] = [],
): WebCopyFolderChoice {
  const choice: WebCopyFolderChoice = {
    folders: [],
    loose: [],
    more: [],
    keys: [],
    history: [],
    runs,
  };
  const ticked = (all: { path: string }[], set: Set<string>) =>
    all.map((one) => one.path).filter((path) => set.has(path));
  for (const folder of there.folders) {
    if (!picked.folders.has(folder.path)) continue;
    choice.folders.push(folder.path);
    choice.more.push(...ticked(folder.lines, picked.more));
    const { keys, doubtful, repositories } = shownIn(folder, picked);
    choice.keys.push(...ticked(keys, picked.keys));
    if (areAllTicked(doubtful, picked.keys)) choice.keys.push(...doubtful.map((one) => one.path));
    choice.history.push(...ticked(repositories.filter(isAsked), picked.history));
  }
  for (const one of there.loose) {
    if (!picked.loose.has(one.path)) continue;
    choice.loose.push(one.path);
    if (one.key !== null) choice.keys.push(one.path);
  }
  return choice;
}

export const isEmptyChoice = (choice: WebCopyFolderChoice) =>
  choice.folders.length + choice.loose.length === 0;

/** An answer about a choice is good for that one only. */
export const isSameChoice = (one: WebCopyFolderChoice, other: WebCopyFolderChoice) =>
  JSON.stringify(one) === JSON.stringify(other);

/** Before Rust has added it up: without what may be off in it. */
export function bytesOf(there: WebCopyFolders, picked: PickedFiles): number {
  const sum = (all: number[]) => all.reduce((one, other) => one + other, 0);
  const folders = there.folders.filter((one) => picked.folders.has(one.path));
  return (
    sum(folders.map((one) => one.amount.bytes)) +
    sum(
      folders
        .flatMap((one) => one.lines)
        .filter((one) => picked.more.has(one.path))
        .map((one) => one.amount.bytes),
    ) +
    sum(there.loose.filter((one) => picked.loose.has(one.path)).map((one) => one.bytes))
  );
}

/** Repositories without their history: those that somebody was asked about, and the others. */
export function withoutHistory(there: WebCopyFolders, checked: WebCopyChecked) {
  const asked = new Set(
    there.folders.flatMap((one) => one.repositories.filter(isAsked)).map((one) => one.path),
  );
  return {
    chosen: checked.without_yes.filter((one) => asked.has(one.path)),
    others: checked.without_yes.filter((one) => !asked.has(one.path)),
  };
}
