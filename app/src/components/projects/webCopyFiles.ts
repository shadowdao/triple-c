import type {
  WebCopyChecked,
  WebCopyFolder,
  WebCopyFolderChoice,
  WebCopyFolderKey,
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

/** The lines of a folder say it, as long as theirs are not ticked. */
export const isInOffLine = (folder: WebCopyFolder, path: string, picked: PickedFiles) =>
  folder.lines.some((line) => !picked.more.has(line.path) && isBelow(path, line.path));

/** What stands in the way of a history, without that it was off: its line is ticked by now. */
export const inTheWay = (one: WebCopyFolderRepository) =>
  one.obstacles.filter((word) => word !== "off");

/** It is asked about only if it could come. */
export const isAsked = (one: WebCopyFolderRepository) =>
  inTheWay(one).length === 0 && one.history.needs_yes;

/** What Rust takes: only ticks of folders that are ticked themselves. */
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
    const keys: WebCopyFolderKey[] = [...folder.keys, ...folder.doubtful];
    choice.keys.push(...ticked(keys, picked.keys));
    choice.history.push(...ticked(folder.repositories.filter(isAsked), picked.history));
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
