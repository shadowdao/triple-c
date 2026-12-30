import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import WebCopyModal from "./WebCopyModal";
import type { WebCopy } from "../../hooks/useWebCopy";
import type { WebCopyOfFiles, WebCopyOutcome, WebCopyRuns, WebCopyView } from "../../lib/types";
import { questionsOf } from "./webCopyFilesText";
import { checked, folder, folders, known, repository, usual } from "./webCopyFiles.examples";

const calls = vi.hoisted(() => ({
  webCopyLook: vi.fn(),
  webCopyLookFiles: vi.fn(),
  webCopyCheckFiles: vi.fn(),
  webCopyStopLooking: vi.fn(async () => {}),
}));
vi.mock("../../lib/tauri-commands", () => calls);

const LINE = "https://web.example.com/move#tcwc_made-up-code-made-up-code-made-up-code-made";
const TO = { host: "web.example.com", system: "garden", account: "ann@example.com" };

const copyWith = (view: WebCopyView, more: Partial<WebCopy> = {}): WebCopy => ({
  view,
  busy: false,
  error: null,
  clearError: vi.fn(),
  refresh: vi.fn(),
  standsStill: false,
  signIn: vi.fn(async () => true),
  withoutFiles: vi.fn(async () => true),
  askRoom: vi.fn(async () => true),
  start: vi.fn(async () => true),
  resume: vi.fn(async () => true),
  cancel: vi.fn(async () => true),
  forget: vi.fn(async () => true),
  open: vi.fn(async () => true),
  ...more,
});

function show(copy = copyWith({ state: "none" }), more: { withFiles?: boolean } = { withFiles: true }) {
  const modal = (now: WebCopy) => (
    <WebCopyModal
      project={{ id: "p1", name: "api" }}
      isRunning
      copy={now}
      onClose={() => {}}
      {...more}
    />
  );
  const { rerender } = render(modal(copy));
  return { copy, to: (now: WebCopy) => rerender(modal(now)) };
}

const button = (name: string) => screen.getByRole("button", { name });
const tick = (name: RegExp) => screen.getByRole<HTMLInputElement>("checkbox", { name });
const KNOWS = /I know that conversations and notes can contain passwords/;
const isUnavailable = (name: string) => button(name).getAttribute("aria-disabled") === "true";

/** To the step with the files. */
async function toFiles() {
  fireEvent.click(await screen.findByRole("checkbox", { name: KNOWS }));
  fireEvent.click(button("Next"));
  await screen.findByRole("list", { name: "Folders" });
}

/** And from there to the code, and signs in. */
async function signsIn(copy: WebCopy) {
  fireEvent.change(await screen.findByLabelText("Address and code"), { target: { value: LINE } });
  await act(async () => fireEvent.click(button("Sign in")));
  return vi.mocked(copy.signIn).mock.calls[0];
}

beforeEach(() => {
  vi.clearAllMocks();
  calls.webCopyLook.mockResolvedValue(known());
  calls.webCopyLookFiles.mockResolvedValue(usual());
  calls.webCopyCheckFiles.mockResolvedValue(checked());
});

describe("as long as files are off", () => {
  it("is as it was, and never looks through the folders", async () => {
    const { copy } = show(undefined, {});
    fireEvent.click(await screen.findByRole("checkbox", { name: KNOWS }));
    expect(screen.getByText("Your files. Push them, and clone them there.")).toBeTruthy();
    expect(screen.queryByText(/Step 1/)).toBeNull();
    fireEvent.click(button("Next"));
    const [line, , files] = await signsIn(copy);
    expect([line, files]).toEqual([LINE, undefined]);
    expect(calls.webCopyLookFiles).not.toHaveBeenCalled();
  });
});

describe("files of the project", () => {
  it("ticks no key, no history that needs a yes, and nothing that is off", async () => {
    const { copy } = show();
    await toFiles();
    expect(tick(/^shop1/).checked).toBe(true);
    expect(tick(/shop\/\.env/).checked).toBe(false);
    expect(tick(/Copy the history too/).checked).toBe(false);
    expect(tick(/shop\/node_modules/).checked).toBe(false);
    fireEvent.click(button("Next"));
    const [, , files] = await signsIn(copy);
    expect(files).toEqual({
      folders: ["shop"],
      loose: [],
      more: [],
      keys: [],
      history: [],
      runs: [],
    });
  });

  it("sends exactly what was ticked, and nothing of a folder that is not", async () => {
    const both = usual();
    both.folders.push(
      folder("shed", { keys: [{ path: "shed/.env", name: "shed/.env", why: "key", is_tracked: true }] }),
    );
    both.loose = [
      { path: "notes.txt", name: "notes.txt", bytes: 4096, key: null },
      { path: ".env", name: ".env", bytes: 20, key: "key" },
    ];
    calls.webCopyLookFiles.mockResolvedValue(both);
    const { copy } = show();
    await toFiles();
    fireEvent.click(tick(/shed\/\.env/));
    fireEvent.click(tick(/^shed1/));
    fireEvent.click(tick(/shop\/\.env/));
    fireEvent.click(tick(/Copy the history too/));
    fireEvent.click(tick(/shop\/node_modules/));
    expect(tick(/^notes\.txt/).checked).toBe(true);
    expect(tick(/^\.env/).checked).toBe(false);
    fireEvent.click(tick(/^\.env/));
    fireEvent.click(button("Next"));
    const [, , files] = await signsIn(copy);
    expect(files).toEqual({
      folders: ["shop"],
      loose: ["notes.txt", ".env"],
      more: ["shop/node_modules"],
      keys: ["shop/.env", ".env"],
      history: ["shop"],
      runs: [],
    });
  });

  it("says the reason of a question first, with its names behind one press", async () => {
    const one = repository("shop");
    one.history = {
      ...one.history,
      needs_yes: true,
      reasons: [
        { name: "deploy/id_example", why: "key" },
        { name: "src/config.py", why: "has-key" },
      ],
      more_reasons: 1,
    };
    calls.webCopyLookFiles.mockResolvedValue(
      folders({ folders: [folder("shop", { repositories: [one] })] }),
    );
    show();
    await toFiles();
    const question = within(screen.getByRole("group", { name: /History of shop/ }));
    expect(question.getByText("In its history is 1 name that looks like a key.")).toBeTruthy();
    expect(question.getByText("deploy/id_example").closest("details")?.open).toBe(false);
    expect(screen.getByText(/Only the names of files are looked at in it/)).toBeTruthy();
  });

  it("says of all that could not be checked that it was not", async () => {
    const all = ["gone", "files", "names", "index", "hidden", "worktree", "git"] as const;
    for (const word of all) {
      const [said, ...more] = questionsOf({ ...repository("shop").history, open: [word] });
      expect(more).toEqual([]);
      expect(said).toMatch(/history.*Triple-C.* could not check .*keys/);
    }
  });

  it("never asks about a history that cannot be copied", async () => {
    const one = repository("shop", { obstacles: ["git"] });
    one.history = { ...one.history, needs_yes: true, open: ["git"] };
    calls.webCopyLookFiles.mockResolvedValue(
      folders({ folders: [folder("shop", { repositories: [one] })] }),
    );
    show();
    await toFiles();
    expect(screen.getByText(/The history of/).textContent).toContain("cannot be copied");
    expect(screen.queryByText("Copy the history too")).toBeNull();
    expect(screen.queryByText(/Git did not answer all questions/)).toBeNull();
  });

  it("shows a repository in a line that is off only when the line is ticked", async () => {
    const there = usual();
    there.folders[0].repositories.push(
      repository("shop/node_modules/tool", { obstacles: ["off"] }),
    );
    calls.webCopyLookFiles.mockResolvedValue(there);
    show();
    await toFiles();
    expect(screen.queryByText("shop/node_modules/tool")).toBeNull();
    fireEvent.click(tick(/shop\/node_modules/));
    expect(screen.getByText("shop/node_modules/tool")).toBeTruthy();
    expect(screen.queryByText(/cannot be copied/)).toBeNull();
  });

  it("takes one yes for all doubtful programs, after their names", async () => {
    const key = (name: string) => ({
      path: `shop/${name}`,
      name: `shop/${name}`,
      why: "doubtful" as const,
      is_tracked: true,
    });
    calls.webCopyLookFiles.mockResolvedValue(
      folders({ folders: [folder("shop", { doubtful: [key("secrets.rs"), key("token.rs")] })] }),
    );
    const { copy } = show();
    await toFiles();
    expect(screen.getByText("shop/secrets.rs")).toBeTruthy();
    fireEvent.click(tick(/Copy all 2/));
    fireEvent.click(button("Next"));
    const [, , files] = await signsIn(copy);
    expect(files?.keys).toEqual(["shop/secrets.rs", "shop/token.rs"]);
  });

  it("does not tick a folder of which nothing can come", async () => {
    const there = usual();
    there.folders.push(folder("bare", { amount: { files: 0, bytes: 0, links: 0 } }));
    calls.webCopyLookFiles.mockResolvedValue(there);
    const { copy } = show();
    await toFiles();
    expect(tick(/^bare/).checked).toBe(false);
    fireEvent.click(button("Next"));
    const [, , files] = await signsIn(copy);
    expect(files?.folders).toEqual(["shop"]);
  });

  it("goes on without files, and then looks for none any more", async () => {
    calls.webCopyLookFiles.mockReturnValue(new Promise(() => {}));
    const { copy } = show();
    fireEvent.click(await screen.findByRole("checkbox", { name: KNOWS }));
    fireEvent.click(button("Next"));
    expect(screen.getByText(/This can take some minutes/)).toBeTruthy();
    fireEvent.click(button("Go on without files"));
    expect(calls.webCopyStopLooking).toHaveBeenCalled();
    expect(screen.getByText("Without the files of the project.")).toBeTruthy();
    const [, , files] = await signsIn(copy);
    expect(files).toBeUndefined();
  });

  it("can copy files alone", async () => {
    const { copy } = show();
    fireEvent.click(await screen.findByRole("checkbox", { name: /1 conversation/ }));
    fireEvent.click(button("Next"));
    await screen.findByRole("list", { name: "Folders" });
    expect(isUnavailable("Go on without files")).toBe(true);
    fireEvent.click(button("Next"));
    const [, choice, files] = await signsIn(copy);
    expect(choice.conversations).toEqual([]);
    expect(files?.folders).toEqual(["shop"]);
  });

  it("stays in the step if it is too much for one copy, and says where", async () => {
    calls.webCopyCheckFiles.mockResolvedValue(
      checked({ files: 0, folders: [], over: { what: "files", has: 310_000, most: 200_000, name: "shop" } }),
    );
    show();
    await toFiles();
    fireEvent.click(button("Next"));
    expect((await screen.findByRole("alert")).textContent).toContain(
      "One copy can hold 200,000 files, and this is 310,000 files. Most of it is in shop.",
    );
    expect(screen.queryByLabelText("Address and code")).toBeNull();
  });

  it("can look again when something has changed since", async () => {
    calls.webCopyCheckFiles.mockRejectedValue("shop has changed since it was shown.");
    show();
    await toFiles();
    fireEvent.click(button("Next"));
    expect((await screen.findByRole("alert")).textContent).toContain("has changed");
    await act(async () => fireEvent.click(button("Look again")));
    expect(calls.webCopyLookFiles).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("says before the code what comes without its history, and what stays here", async () => {
    calls.webCopyCheckFiles.mockResolvedValue(
      checked({
        without_yes: [
          { path: "shop", name: "shop" },
          { path: "shop/node_modules/tool", name: "shop/node_modules/tool" },
        ],
        here: {
          files: { count: 5, names: ["shop/.env", "shop/a.key", "shop/b.key", "shop/c.key"] },
          again: { count: 1, names: ["shop/node_modules"] },
        },
      }),
    );
    show();
    await toFiles();
    fireEvent.click(button("Next"));
    expect((await screen.findByText(/since you did not tick it/)).textContent).toContain("shop.");
    expect(screen.getByText(/something in it may be a key/).textContent).toContain("/tool.");
    expect(screen.getByText(/These stay here/).textContent).toBe(
      "These stay here, and the project may need them there: shop/.env, shop/a.key, shop/b.key and 2 more, shop/node_modules (install or build that again there).",
    );
  });
});

describe("what can run something", () => {
  const run = (path: string, word: WebCopyRuns["word"]): WebCopyRuns => ({
    path,
    name: path,
    word,
    has_unseen_history: word === "bare-repository",
  });
  const RUNS = [run("shop/.envrc", "envrc"), run("shop/old.git", "bare-repository")];

  it("is shown before the code, and stays here without a yes", async () => {
    calls.webCopyCheckFiles.mockResolvedValue(checked({ runs: RUNS }));
    const { copy } = show();
    await toFiles();
    fireEvent.click(button("Next"));
    expect(await screen.findByText("shop/.envrc")).toBeTruthy();
    expect(screen.getByText("Nobody has looked for keys in their history.")).toBeTruthy();
    expect(tick(/Copy these 2 too/).checked).toBe(false);
    fireEvent.click(button("Next"));
    const [, , files] = await signsIn(copy);
    expect(files?.runs).toEqual([]);
  });

  it("comes with a yes, and what only shows then needs another", async () => {
    calls.webCopyCheckFiles.mockImplementation(async (_: string, { runs }: { runs: string[] }) => {
      const more = [...RUNS, ...(runs.length > 0 ? [run("shop/.mcp.json", "mcp")] : [])];
      return checked({ runs: more.filter((one) => !runs.includes(one.path)) });
    });
    const { copy } = show();
    await toFiles();
    fireEvent.click(button("Next"));
    fireEvent.click(await screen.findByRole("checkbox", { name: /Copy these 2 too/ }));
    const all = await screen.findByRole<HTMLInputElement>("checkbox", { name: /Copy these 3 too/ });
    expect(all.checked).toBe(false);
    fireEvent.click(all);
    await waitFor(() => expect(tick(/Copy these 3 too/).checked).toBe(true));
    fireEvent.click(button("Next"));
    const [, , files] = await signsIn(copy);
    expect(files?.runs).toEqual(["shop/.envrc", "shop/old.git", "shop/.mcp.json"]);
  });

  it("asks once more after the ticks were changed", async () => {
    calls.webCopyCheckFiles.mockResolvedValue(checked({ runs: RUNS }));
    show();
    await toFiles();
    fireEvent.click(button("Next"));
    calls.webCopyCheckFiles.mockResolvedValue(checked());
    fireEvent.click(await screen.findByRole("checkbox", { name: /Copy these 2 too/ }));
    await waitFor(() => expect(tick(/Copy these 2 too/).checked).toBe(true));
    calls.webCopyCheckFiles.mockResolvedValue(checked({ runs: RUNS }));
    fireEvent.click(button("Back"));
    fireEvent.click(button("Next"));
    expect((await screen.findByRole<HTMLInputElement>("checkbox")).checked).toBe(false);
  });
});

describe("the check before the start", () => {
  const view = (files: Partial<WebCopyOfFiles>): WebCopyView => ({
    state: "signed-in",
    to: TO,
    needed: 2 ** 30,
    free: 40 * 2 ** 30,
    conversations: 3,
    has_memory: false,
    trouble: null,
    files: {
      is_possible: true,
      needed: 2 ** 30,
      free: 40 * 2 ** 30,
      taken: [],
      has_more: true,
      ...files,
    },
  });
  const taken = (to: string) => [{ name: "shop", is_folder: true, to }];

  it("starts only after a yes to the other name, and asks again if that is another one", () => {
    const { copy, to } = show(copyWith(view({ taken: taken("shop-desktop") })));
    expect(isUnavailable("Start")).toBe(true);
    fireEvent.click(tick(/Put mine beside what is there/));
    expect(isUnavailable("Start")).toBe(false);
    to({ ...copy, view: view({ taken: taken("shop-desktop-2") }) });
    expect(isUnavailable("Start")).toBe(true);
    expect(tick(/Put mine beside what is there/).checked).toBe(false);
  });

  it("names a file that stays, without a question", () => {
    show(copyWith(view({ taken: [{ name: "notes.txt", is_folder: false, to: null }] })));
    expect(screen.getByText(/Yours stays here/).textContent).toContain("notes.txt");
    expect(isUnavailable("Start")).toBe(false);
  });

  it("offers the rest if the service cannot take files", () => {
    const { copy } = show(copyWith(view({ is_possible: false })));
    expect(screen.queryByRole("button", { name: "Start" })).toBeNull();
    fireEvent.click(button("Copy the rest without files"));
    expect(copy.withoutFiles).toHaveBeenCalled();
  });

  it("offers only to cancel if there is no rest", () => {
    show(copyWith(view({ is_possible: false, has_more: false })));
    expect(screen.getByText(/so cancel this copy/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Copy the rest without files" })).toBeNull();
  });

  it("does not start before it is known", () => {
    const { copy } = show(copyWith(view({ is_possible: null })));
    expect(isUnavailable("Start")).toBe(true);
    fireEvent.click(button("Look again"));
    expect(copy.askRoom).toHaveBeenCalled();
  });
});

describe("on its way and over", () => {
  it("says what helps if nothing has happened for an hour", () => {
    const progress = {
      stage: "placing" as const,
      done: 5,
      all: 5,
      seconds_left: null,
      steps: 1204,
      waiting: null,
    };
    const going = copyWith({ state: "going", to: TO, progress });
    const { to } = show(going);
    expect(screen.getByText(/1,204 steps so far/)).toBeTruthy();
    to({ ...going, standsStill: true });
    expect(screen.getByText(/Restarting the system on its\s+page helps then/)).toBeTruthy();
  });

  it("goes on without files where the service has stopped to take them", () => {
    const { copy } = show(
      copyWith({
        state: "stopped",
        to: TO,
        problem: { code: "no-files", text: "This service cannot take files of the project." },
        can_continue: true,
        can_cancel: true,
        can_forget: false,
      }),
    );
    expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
    fireEvent.click(button("Copy the rest without files"));
    expect(copy.withoutFiles).toHaveBeenCalled();
  });

  const done = (more: Partial<WebCopyOutcome>): WebCopyView => ({
    state: "done",
    to: TO,
    is_unseen: false,
    outcome: {
      placed: { files: 9, bytes: 9, counts: { folder: { placed: 2 } } },
      is_without_names: false,
      kept: [],
      failed: [],
      beside: [],
      stayed: [],
      more: 0,
      folders: [],
      ...more,
    },
  });
  const came = (name: string, more = {}) => ({
    kind: "folder",
    name,
    status: "placed",
    to: null,
    why: null,
    files: 4021,
    bytes: 1.3 * 2 ** 30,
    links: 0,
    repositories: 1,
    history: null,
    differs: [],
    differs_more: 0,
    filtered: 0,
    ...more,
  });

  it("says of each folder how it came", () => {
    show(
      copyWith(
        done({
          folders: [
            came("shop", { to: "shop-desktop", why: "taken" }),
            came("shed", { history: { repository: "shed", why: "memory" } }),
            came("odd", { differs: [["odd", ["head", "nobody-knows-this-word"]]] }),
            came("lost", { status: "failed", why: "damaged" }),
          ],
        }),
      ),
    );
    const list = screen.getByRole("list", { name: "Folders and files" }).textContent;
    expect(list).toContain("Its Git history came too.");
    expect(list).toContain("It is there as shop-desktop, since there was one of its name already.");
    expect(list).toContain("not the history of shed: Git needed too much memory.");
    expect(list).toContain("odd: the current commit and something else");
    expect(list).not.toContain("nobody-knows-this-word");
    expect(list).toContain("lost could not be put into its place: it did not arrive whole.");
  });

  it("is short if nothing is wrong", () => {
    const here = {
      files: { count: 1, names: ["shop/.env"] },
      again: { count: 1, names: ["shop/node_modules"] },
    };
    const counts = { folder: { placed: 1 }, conversation: { placed: 7 } };
    show(copyWith(done({ placed: { files: 9, bytes: 9, counts }, folders: [came("shop")], here })));
    const said = [...screen.getByRole("dialog").querySelectorAll("p")];
    expect(said.map((one) => one.textContent)).toEqual([
      "Copied into garden: 1 folder of the project and 7 conversations. What came was checked there.",
      "shop: 4,021 files, 1.3 GB. Its Git history came too.",
      "These stayed here, and the project may need them there: shop/.env, shop/node_modules (install or build that again there).",
      expect.stringContaining("From now on there are two copies."),
    ]);
  });

  it("shows no word of the service that it does not know", () => {
    const counts = { folder: { placed: 1, "press-here": 4 }, "free-money": { placed: 3 } };
    show(copyWith(done({ placed: { files: 1, bytes: 1, counts } })));
    expect(screen.getByRole("status").textContent).toContain(": 1 folder of the project.");
    expect(document.body.textContent).not.toMatch(/press-here|free-money/);
  });

  it("says how a file that could not be searched gets there all the same", () => {
    const stayed = [{ name: "shop/film.mp4", why: "unsearched" as const, is_of_project: true }];
    show(copyWith(done({ stayed })));
    expect(screen.getByText(/upload it on the page/).textContent).toContain("Files");
  });
});
