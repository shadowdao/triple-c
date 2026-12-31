import { beforeEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import WebCopyModal from "./WebCopyModal";
import type { WebCopy } from "../../hooks/useWebCopy";
import type { WebCopyChecked, WebCopyFolderChoice, WebCopyFolders, WebCopyRuns } from "../../lib/types";
import { amount, checked, folder, folders, known, repository } from "./webCopyFiles.examples";

/**
 * The promise of the dialog: what goes is what it shows. Here somebody presses anything in any
 * order while the answers come late, or not at all, and each time something is sent it is compared
 * with what was to be read on the page. The orders are made up, but always the same ones.
 */

const calls = vi.hoisted(() => ({
  webCopyLook: vi.fn(),
  webCopyLookFiles: vi.fn(),
  webCopyCheckFiles: vi.fn(),
  webCopyStopLooking: vi.fn(async () => {}),
}));
vi.mock("../../lib/tauri-commands", () => calls);

const ORDERS = 60;
const PRESSES = 60;
const LINE = "https://web.example.com/move#tcwc_made-up-code-made-up-code-made-up-code-made";

/** mulberry32 */
function numbers(seed: number) {
  let at = seed;
  return () => {
    at = (at + 0x6d2b79f5) | 0;
    let one = Math.imul(at ^ (at >>> 15), 1 | at);
    one = (one + Math.imul(one ^ (one >>> 7), 61 | one)) ^ one;
    return ((one ^ (one >>> 14)) >>> 0) / 2 ** 32;
  };
}

const key = (path: string, why: "key" | "doubtful" = "key") => ({
  path,
  name: path,
  why,
  is_tracked: false,
});
const line = (path: string, why: "remade" | "ignored") => ({
  path,
  name: path,
  why,
  amount: amount(9, 900),
});
const asked = (path: string, more = {}) => {
  const one = repository(path, more);
  return { ...one, history: { ...one.history, needs_yes: true, open: ["gone" as const] } };
};
const project = (): WebCopyFolders =>
  folders({
    folders: [
      folder("shop", {
        lines: [
          line("shop/node_modules", "remade"),
          line("shop/ignored", "ignored"),
          line("shop/ignored/tool", "ignored"),
        ],
        keys: [key("shop/.env"), key("shop/ignored/.env"), key("shop/ignored/tool/.env")],
        doubtful: [key("shop/secrets.rs", "doubtful"), key("shop/ignored/token.rs", "doubtful")],
        repositories: [asked("shop"), asked("shop/ignored/tool", { obstacles: ["off"] })],
      }),
      folder("shed", { is_on: false, keys: [key("shed/.env")] }),
    ],
    loose: [
      { path: "notes.txt", name: "notes.txt", bytes: 9, key: null },
      { path: "id_rsa", name: "id_rsa", bytes: 9, key: "key" },
    ],
  });

type Ticks = Omit<WebCopyFolderChoice, "runs">;
const none = (): Ticks => ({ folders: [], loose: [], more: [], keys: [], history: [] });
const sorted = (one: WebCopyFolderChoice) =>
  Object.fromEntries(Object.entries(one).map(([what, paths]) => [what, [...paths].sort()]));

// By the selector: to look for a role takes a hundred times as long, and this is done often.
const all = <T extends Element>(selector: string) => [
  ...document.querySelectorAll<T>(`[role=dialog] ${selector}`),
];
const boxes = () => all<HTMLInputElement>("input[type=checkbox]");
const buttons = () => all<HTMLButtonElement>("button");
const textOf = (box: HTMLInputElement) => box.closest("label")?.textContent ?? "";
const headOf = (box: HTMLInputElement, what: string) => box.closest(what)?.firstChild?.textContent;

/** The ticks of the step with the files, by what stands beside them, and by nothing of the code. */
function readTicks(): Ticks {
  const found = none();
  const there = project();
  for (const box of boxes().filter((one) => one.checked)) {
    const text = textOf(box);
    const is = (one: { path: string }) => text.startsWith(`${one.path} `) || text.startsWith(`${one.path}1`);
    if (text.startsWith("Copy the history too")) {
      const name = /^History of (\S+) \(/.exec(headOf(box, "[role=group] > div") ?? "");
      found.history.push(name?.[1] ?? "nobody knows");
    } else if (/^Copy (it too|all \d)/.test(text)) {
      const names = [...(box.closest("fieldset")?.querySelectorAll("bdi") ?? [])];
      found.keys.push(...names.map((one) => one.textContent ?? ""));
    } else if (box.closest("fieldset")) {
      const one = there.loose.find(is);
      if (one) {
        found.loose.push(one.path);
        if (one.key !== null) found.keys.push(one.path);
      } else if (headOf(box, "fieldset") === "Not ticked") {
        found.more.push(there.folders.flatMap((each) => each.lines).find(is)?.path ?? text);
      } else {
        found.keys.push(there.folders.flatMap((each) => each.keys).find(is)?.path ?? text);
      }
    } else {
      found.folders.push(there.folders.find(is)?.path ?? text);
    }
  }
  return found;
}

const run = (path: string): WebCopyRuns => ({
  path,
  name: path,
  word: "envrc",
  has_unseen_history: false,
  is_tracked: false,
});

/** Rust, as far as the page can see it. */
class Rust {
  /** The number of files that it says is another one for each choice. */
  answered: WebCopyFolderChoice[] = [];
  /** What was asked about, and for which ticks. */
  named = new Map<string, Set<string>>();
  pending: { settle: (isRefused: boolean) => void }[] = [];
  refused: string[] = [];

  later<T>(answer: () => T): Promise<T> {
    return new Promise((done, failed) => {
      const settle = (isRefused: boolean) =>
        isRefused ? failed("The container did not answer.") : done(answer());
      this.pending.push({ settle });
    });
  }

  namedFor(choice: WebCopyFolderChoice) {
    const base = JSON.stringify(sorted({ ...choice, runs: [] }));
    const named = this.named.get(base) ?? new Set();
    this.named.set(base, named);
    return named;
  }

  /** `folders/offered.rs`: a yes is only good for what was asked about with these ticks. */
  look(choice: WebCopyFolderChoice) {
    const named = this.namedFor(choice);
    this.refused.push(...choice.runs.filter((path) => !named.has(path)));
  }

  check(choice: WebCopyFolderChoice): WebCopyChecked {
    const has = new Set([...choice.folders, ...choice.more, ...choice.runs]);
    // A project that is too much as soon as somebody says yes.
    if (has.has("shop/node_modules") && choice.runs.length > 0)
      return checked({ files: 0, bytes: 0, folders: [], over: { what: "files", has: 9, most: 8, name: "shop" } });
    const runs = [
      has.has("shop") && "shop/.envrc",
      has.has("shop/ignored") && "shop/ignored/.envrc",
      // It only shows after the first yes.
      has.has("shop/.envrc") && has.has("shed") && "shed/late",
      has.has("shed") && "shed/.envrc",
    ].filter((path): path is string => Boolean(path));
    const open = runs.filter((path) => !choice.runs.includes(path));
    for (const path of open) this.namedFor(choice).add(path);
    // In the one folder nothing is but what can run something.
    const isBare = choice.folders.join() === "shed" && choice.loose.length + choice.keys.length === 0;
    const isNothing = isBare && !choice.runs.includes("shed/.envrc");
    return checked({
      files: isNothing ? 0 : this.answered.push(choice),
      folders: isNothing ? [] : choice.folders.map((path) => ({ path, ...amount(1, 1) })),
      runs: open.map(run),
    });
  }
}

let rust: Rust;
beforeEach(() => {
  calls.webCopyLook.mockImplementation(async () => known());
  calls.webCopyLookFiles.mockImplementation(() => rust.later(project));
  calls.webCopyCheckFiles.mockImplementation((_: string, choice: WebCopyFolderChoice) => {
    rust.look(choice);
    return rust.later(() => rust.check(choice));
  });
});

async function order(seed: number) {
  const next = numbers(seed);
  const oneOf = <T,>(all: T[]) => all[Math.floor(next() * all.length)];
  rust = new Rust();
  const sent: unknown[][] = [];
  const nothing = vi.fn(async () => true);
  const copy: WebCopy = {
    view: { state: "none" },
    busy: false,
    error: null,
    clearError: () => {},
    refresh: () => {},
    standsStill: false,
    // The code is wrong each time, so that somebody can go back and on.
    signIn: async (...all) => {
      sent.push(all);
      return false;
    },
    withoutFiles: nothing,
    askRoom: nothing,
    start: nothing,
    resume: nothing,
    cancel: nothing,
    forget: nothing,
    open: nothing,
  };
  render(
    <WebCopyModal project={{ id: "p1", name: "api" }} isRunning copy={copy} onClose={() => {}} withFiles />,
  );
  await act(async () => {});
  // The ticks as they were to be read last, and the names under the last yes.
  let ticks = none();
  let runs: string[] = [];
  let conversations: number | null = null;
  const read = () => {
    const head = all("h3")[0].textContent ?? "";
    if (head.startsWith("Step 1")) {
      conversations = boxes().filter((one) => one.checked && textOf(one).startsWith("1 conversation")).length;
    } else if (head.startsWith("Step 2")) {
      if (all("ul[aria-label=Folders]").length > 0) [ticks, runs] = [readTicks(), []];
    } else if (head.startsWith("Before")) {
      const names = [...(boxes()[0].closest("label")?.parentElement?.querySelectorAll("bdi") ?? [])];
      runs = boxes()[0].checked ? names.map((one) => one.textContent ?? "") : [];
    }
    return head;
  };
  const counts = { sent: 0, files: 0, runs: 0, keys: 0, late: 0, over: 0 };
  fireEvent.click(boxes().find((one) => textOf(one).startsWith("I know"))!);
  for (let press = 0; press < PRESSES; press += 1) {
    const head = read();
    if (/One copy can hold/.test(document.body.textContent ?? "")) counts.over += 1;
    if (rust.pending.length > 0 && next() < 0.35) {
      const [one] = rust.pending.splice(Math.floor(next() * rust.pending.length), 1);
      if (rust.pending.length > 0) counts.late += 1;
      await act(async () => one.settle(next() < 0.1));
      continue;
    }
    if (head.startsWith("Step 3") && next() < 0.5) {
      const said = document.querySelector("[role=dialog]")?.textContent ?? "";
      fireEvent.change(all("input[type=text]")[0], { target: { value: LINE } });
      await act(async () => fireEvent.click(buttons().find((one) => one.textContent === "Sign in")!));
      if (sent.length === counts.sent) continue;
      counts.sent += 1;
      const [, choice, files] = sent[sent.length - 1] as [string, { conversations: string[] }, WebCopyFolderChoice?];
      expect(choice.conversations.length).toBe(conversations);
      if (said.includes("Without the files of the project.")) {
        expect(files).toBeUndefined();
        continue;
      }
      // The numbers that are said are those of just this choice, and the ticks were these.
      const number = /, ([\d,]+) files?, /.exec(said)?.[1] ?? "no number";
      expect(rust.answered[Number(number.replace(",", "")) - 1]).toEqual(files);
      expect(JSON.stringify(sorted(files!))).toBe(JSON.stringify(sorted({ ...ticks, runs })));
      rust.look(files!);
      counts.files += 1;
      counts.runs += Number(files!.runs.length > 0);
      counts.keys += Number(files!.keys.length > 0);
      continue;
    }
    const those = buttons().filter((one) =>
      /^(Next|Back|Go on without files|Look again|Try again)$/.test(one.textContent ?? ""),
    );
    const isTick = boxes().length > 0 && next() < 0.45;
    const forward = those.filter((one) => one.textContent === "Next");
    const target = isTick ? oneOf(boxes()) : oneOf(next() < 0.5 && forward.length > 0 ? forward : those);
    await act(async () => fireEvent.click(target));
  }
  expect(rust.refused).toEqual([]);
  cleanup();
  return counts;
}

it("sends what it shows, in whatever order somebody presses, and however late an answer comes", async () => {
  const sums = { sent: 0, files: 0, runs: 0, keys: 0, late: 0, over: 0 };
  for (let seed = 1; seed <= ORDERS; seed += 1) {
    const counts = await order(seed).catch((error: unknown) => {
      throw new Error(`In order ${seed}: ${error} ${(error as { actual?: string }).actual} ${(error as { expected?: string }).expected}`);
    });
    for (const what of Object.keys(sums) as (keyof typeof sums)[])
      sums[what] += counts[what];
  }
  // It has been where it can go wrong.
  expect(Math.min(...Object.values(sums)), JSON.stringify(sums)).toBeGreaterThan(10);
}, 120_000);
