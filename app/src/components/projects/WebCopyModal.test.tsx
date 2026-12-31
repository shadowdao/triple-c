import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import WebCopyModal from "./WebCopyModal";
import WebCopyBanner from "./home/WebCopyBanner";
import type { WebCopy } from "../../hooks/useWebCopy";
import type {
  WebCopyInventory,
  WebCopyOutcome,
  WebCopyOwn,
  WebCopyView,
} from "../../lib/types";

const { webCopyLook, webCopyStopLooking } = vi.hoisted(() => ({
  webCopyLook: vi.fn(),
  webCopyStopLooking: vi.fn(async () => {}),
}));
vi.mock("../../lib/tauri-commands", () => ({ webCopyLook, webCopyStopLooking }));

const LINE = "https://web.example.com/move#tcwc_made-up-code-made-up-code-made-up-code-made";
const TO = { host: "web.example.com", system: "garden", account: "ann@example.com" };
const one = (n: number, more = {}) => ({
  name: `projects/-workspace/${n}`,
  title: `Talk ${n}`,
  last: null,
  time: 1_790_000_000 - n,
  cwd: "/workspace",
  scripted: false,
  bytes: 1024 * 1024,
  work: { files: 1, bytes: 1024 },
  plans: [],
  has_more_plans: false,
  ...more,
});

const own = (name: string, more: Partial<WebCopyOwn> = {}): WebCopyOwn => ({
  name,
  amount: { files: 1, bytes: 10 },
  brings: [],
  files: ["SKILL.md"],
  stays: [],
  more_stay: 0,
  not_looked: 0,
  unusual: [],
  ...more,
});

const inventory = (more: Partial<WebCopyInventory> = {}): WebCopyInventory => ({
  conversations: [one(1), one(2, { plans: ["plans/beans.md"] }), one(3, { scripted: true })],
  memory: [{ folder: "-workspace", amount: { files: 2, bytes: 10 } }],
  without_titles: 0,
  skills: [own("skills/peel"), own("skills/boil", { brings: ["hooks", "programs"] })],
  agents: [],
  commands: [],
  instructions: 12,
  instructions_have_key: false,
  unlisted: {
    conversations: 0,
    skills: 0,
    agents: 0,
    commands: 0,
    memory: { files: 0, bytes: 0 },
    from_triple_c: 0,
    from_marketplace: 0,
    other_plans: 0,
  },
  not_copied: {
    environment: ["GARDEN_KEY"],
    mcp_servers: ["water"],
    plugins: null,
    more_mcp_servers: 0,
    more_plugins: 0,
    more_repositories: 0,
    from_triple_c: ["skills/triple-c"],
    from_marketplace: [],
    repositories: [
      {
        folder: "/workspace/app",
        remotes: [{ name: "origin", address: "https://git.example.com/app" }],
        not_pushed: 3,
        changed: 1,
        stashes: 0,
      },
      { folder: "/workspace/b", remotes: [], not_pushed: 0, changed: 0, stashes: null },
    ],
    other_plans: [],
    left: { unknown: { files: 12, bytes: 100, folders: 0, names: ["odd.bin"], unnamed: 0 } },
    is_incomplete: false,
  },
  ...more,
});

const signedIn = (more = {}): WebCopyView => ({
  state: "signed-in",
  to: TO,
  needed: 2 ** 30,
  free: 40 * 2 ** 30,
  conversations: 3,
  has_memory: true,
  trouble: null,
  ...more,
});
const going = (more = {}): WebCopyView => ({
  state: "going",
  to: TO,
  progress: {
    stage: "sending",
    done: 212 * 2 ** 20,
    all: 430 * 2 ** 20,
    seconds_left: 180,
    waiting: null,
    ...more,
  },
});
const stopped = (more = {}): WebCopyView => ({
  state: "stopped",
  to: TO,
  problem: { code: "no_room", text: "There is not enough room in the system." },
  can_continue: true,
  can_cancel: true,
  can_forget: false,
  ...more,
});
const outcome = (more: Partial<WebCopyOutcome> = {}): WebCopyOutcome => ({
  placed: { files: 9, bytes: 9, counts: { conversation: { placed: 7 }, skill: { kept: 1 } } },
  is_without_names: false,
  kept: [
    { kind: "skill", name: "skills/peel", title: null, why: "other", to: null, pointer: null },
  ],
  failed: [],
  beside: [],
  stayed: [],
  more: 0,
  ...more,
});

const copyWith = (view: WebCopyView, more: Partial<WebCopy> = {}): WebCopy => ({
  view,
  busy: false,
  error: null,
  clearError: vi.fn(),
  refresh: vi.fn(),
  standsStill: false,
  withoutFiles: vi.fn(async () => true),
  signIn: vi.fn(async () => true),
  askRoom: vi.fn(async () => true),
  start: vi.fn(async () => true),
  resume: vi.fn(async () => true),
  cancel: vi.fn(async () => true),
  forget: vi.fn(async () => true),
  open: vi.fn(async () => true),
  ...more,
});

function show(copy: WebCopy, isRunning = true, name = "api") {
  const onClose = vi.fn();
  const modal = (now: WebCopy, runs = isRunning) => (
    <WebCopyModal
      project={{ id: "p1", name }}
      isRunning={runs}
      copy={now}
      onClose={onClose}
      // What is the same with and without them. The rest is in WebCopyFiles.test.tsx.
      withFiles={false}
    />
  );
  const { rerender } = render(modal(copy));
  return { onClose, to: (now: WebCopy, runs?: boolean) => rerender(modal(now, runs)) };
}

const button = (name: string) => screen.getByRole("button", { name });
const tick = (name: RegExp) => screen.getByRole<HTMLInputElement>("checkbox", { name });
const KNOWS = /I know that conversations and notes can contain passwords/;

beforeEach(() => {
  vi.clearAllMocks();
  webCopyLook.mockResolvedValue(inventory());
});

describe("what to copy", () => {
  it("says why a project has to run, and does not look into one that does not", () => {
    show(copyWith({ state: "none" }), false);
    expect(screen.getByText(/Start the project first/)).toBeTruthy();
    expect(webCopyLook).not.toHaveBeenCalled();
  });

  it("goes on only after the yes to passwords in conversations", async () => {
    const copy = copyWith({ state: "none" });
    show(copy);
    await screen.findByText(/3 conversations/);
    expect(button("Next").getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(button("Next"));
    expect(screen.queryByLabelText("Address and code")).toBeNull();
    fireEvent.click(tick(KNOWS));
    fireEvent.click(button("Next"));
    expect(screen.getByLabelText("Address and code")).toBeTruthy();
  });

  it("asks for a yes of its own for whatever can run something", async () => {
    const copy = copyWith({ state: "none" });
    show(copy);
    await screen.findByText(/3 conversations/);
    expect(tick(/^peel/).checked).toBe(true);
    expect(tick(/^boil/).checked).toBe(false);
    expect(screen.getByText(/Brings hooks, which run commands by themselves and programs/)).toBeTruthy();
    fireEvent.click(tick(/^boil/));
    fireEvent.click(tick(/Work of subagents/));
    fireEvent.click(tick(/Talk 3/));
    fireEvent.click(tick(KNOWS));
    fireEvent.click(button("Next"));
    const line = screen.getByLabelText("Address and code");
    fireEvent.change(line, { target: { value: LINE } });
    fireEvent.submit(line.closest("form")!);
    expect(copy.signIn).toHaveBeenCalledWith(LINE, {
      conversations: ["projects/-workspace/1", "projects/-workspace/2"],
      work: false,
      memory: true,
      plans: true,
      own: [
        { name: "skills/peel", brings: [] },
        { name: "skills/boil", brings: ["hooks", "programs"] },
      ],
      instructions: true,
      knows: true,
    });
    // It is not kept once it was used.
    await waitFor(() => expect((line as HTMLInputElement).value).toBe(""));
  });

  it("shows that only a part of the conversations is chosen", async () => {
    show(copyWith({ state: "none" }));
    await screen.findByText(/3 conversations/);
    fireEvent.click(tick(/Talk 1/));
    const all = tick(/2 of 3 conversations/);
    expect(all.indeterminate).toBe(true);
    fireEvent.click(all);
    expect(tick(/3 conversations/).indeterminate).toBe(false);
    expect(tick(/Talk 1/).checked).toBe(true);
  });

  it("says what is not copied, and what is not pushed", async () => {
    show(copyWith({ state: "none" }));
    const not = await screen.findByRole("region", { name: "Not copied" });
    for (const text of [
      /GARDEN_KEY/,
      /3 commits are not pushed and 1 file is changed/,
      /1 MCP server, to be added again there/,
      /plugins could not be read/,
      /Files of unknown kinds: 12 files/,
      /1 thing that Triple-C installs by itself/,
      /all commits are pushed. Stashes could not be counted/,
    ]) {
      expect(within(not).getAllByText((_, node) => text.test(node?.textContent ?? "")).length).toBeGreaterThan(0);
    }
  });

  it("says at once what of a skill stays here, and why", async () => {
    const stays = Array.from({ length: 9 }, (_, n) => ({ name: `secrets${n}/`, why: "key" }));
    const peel = own("skills/peel", {
      stays: [{ name: "run.env", why: "has-key" }, ...stays],
      more_stay: 4,
      not_looked: 2,
      unusual: ["U+0435"],
      files: ["SKILL.md", "big.bin"],
      amount: { files: 1200, bytes: 10 },
    });
    webCopyLook.mockResolvedValue(inventory({ skills: [peel] }));
    show(copyWith({ state: "none" }));
    await screen.findByText(/3 conversations/);
    const isFolded = (node: Element) => Boolean(node.closest("details:not([open])"));
    for (const text of [
      /14 parts of it stay here, so it may not work there/,
      /2 files were not searched for keys/,
      /U\+0435/,
    ])
      expect(isFolded(screen.getByText(text))).toBe(false);
    const key = screen.getByText("run.env");
    expect(isFolded(key)).toBe(false);
    expect(key.closest("li")!.textContent).toBe("run.env (has a key or token in it)");
    expect(isFolded(screen.getByText("secrets8/"))).toBe(true);
    // Five with a name, and the four without one.
    expect(screen.getByText("9 more")).toBeTruthy();
    expect(screen.getByText("and 4 more, not named here")).toBeTruthy();
    const files = screen.getByText(/1,200 files to copy/).closest("details")!;
    expect(within(files).getByText("big.bin")).toBeTruthy();
    expect(files.textContent).toContain("and 1,198 more");
  });

  it("ticks nothing at first that has a warning of its own", async () => {
    webCopyLook.mockResolvedValue(
      inventory({
        skills: [
          own("skills/plain"),
          own("skills/part", { stays: [{ name: "run.env", why: "has-key" }] }),
          own("skills/unread", { not_looked: 1 }),
          own("skills/runs", { brings: ["hooks"] }),
        ],
        agents: [own("agents/pееl.md", { unusual: ["U+0435"] })],
        commands: [own("commands/large.md", { not_looked: 1 }), own("commands/small.md")],
      }),
    );
    show(copyWith({ state: "none" }));
    await screen.findByText(/3 conversations/);
    const isTicked = (name: RegExp) => tick(name).checked;
    expect([/^plain/, /^part/, /small/].map(isTicked)).toEqual([true, true, true]);
    expect([/^unread/, /^runs/, /^pееl/, /large/].map(isTicked)).toEqual([
      false,
      false,
      false,
      false,
    ]);
    // Each can be ticked all the same.
    fireEvent.click(tick(/^unread/));
    expect(isTicked(/^unread/)).toBe(true);
  });

  it("asks before instructions with a key in them go", async () => {
    webCopyLook.mockResolvedValue(
      inventory({ conversations: [], memory: [], instructions_have_key: true }),
    );
    show(copyWith({ state: "none" }));
    const instructions = await screen.findByLabelText(/instructions for Claude/);
    expect((instructions as HTMLInputElement).checked).toBe(false);
    expect(screen.queryByLabelText(/I know that/)).toBeNull();
    fireEvent.click(instructions);
    const isShut = () => button("Next").getAttribute("aria-disabled") === "true";
    expect(isShut()).toBe(true);
    fireEvent.click(tick(/there seems to be a key in the project/));
    expect(isShut()).toBe(false);
  });

  it("does not hide below a fold what somebody would think was copied", async () => {
    const left = (names: string[], more = {}) => ({
      files: names.length,
      bytes: 10,
      folders: 0,
      names,
      unnamed: 0,
      ...more,
    });
    const there = inventory();
    there.without_titles = 1500;
    there.conversations[0].has_more_plans = true;
    there.not_copied = {
      ...there.not_copied,
      is_incomplete: true,
      more_mcp_servers: 7,
      left: {
        "has-key": left(["agents/cook.md"]),
        "not-yet": left(["rules/"], { files: 0, folders: 1, unnamed: 3 }),
        // Told with the skill, and not twice.
        key: left(["skills/peel/secrets/"]),
        history: left(["history.jsonl"]),
        "new-reason": left(["later.bin"]),
      },
    };
    webCopyLook.mockResolvedValue(there);
    show(copyWith({ state: "none" }));
    await screen.findByText(/3 conversations/);
    const isFolded = (name: string) =>
      Boolean(screen.getByText(name).closest("details:not([open])"));
    expect(["agents/cook.md", "rules/", "later.bin", "history.jsonl"].map(isFolded)).toEqual([
      false,
      false,
      false,
      true,
    ]);
    expect(screen.queryByText("skills/peel/secrets/")).toBeNull();
    const text = screen.getByRole("dialog").textContent;
    for (const part of [
      "Not everything could be looked through",
      "The oldest 1,500 are listed without a title",
      "1 conversation names more than 100 plans",
      "8 MCP servers, to be added again there",
      "1 whole folder",
      "and 3 more, not named here",
    ])
      expect(text).toContain(part);
  });

  it("says what there is too much of to be listed", async () => {
    const there = inventory();
    there.unlisted = {
      ...there.unlisted,
      conversations: 1200,
      agents: 1,
      memory: { files: 5, bytes: 10 },
      from_triple_c: 2,
      other_plans: 9,
    };
    there.not_copied.other_plans = ["plans/peas.md"];
    webCopyLook.mockResolvedValue(there);
    show(copyWith({ state: "none" }));
    await screen.findByText(/3 conversations/);
    for (const text of [
      /1,200 older ones are not listed here, and not copied/,
      /^1 more is not listed here, and not copied/,
      /memory \(7 notes\)/,
      /3 things that Triple-C installs/,
      /and 9 more, not named here/,
    ])
      expect(screen.getAllByText((_, node) => text.test(node?.textContent ?? "")).length).toBeGreaterThan(0);
  });

  it("says of plans what it knows, if not all conversations were asked for theirs", async () => {
    for (const [without, more, text] of [
      [0, false, "Plans that belong to no conversation"],
      [7, false, "Plans that belong to none of the conversations that were looked into"],
      [0, true, "Plans that belong to none of the conversations that were looked into"],
    ] as const) {
      const there = inventory({ without_titles: without });
      there.not_copied.other_plans = ["plans/peas.md"];
      there.conversations[0].has_more_plans = more;
      webCopyLook.mockResolvedValue(there);
      show(copyWith({ state: "none" }));
      expect((await screen.findByText(/^Plans that belong/)).firstChild?.textContent).toBe(text);
      cleanup();
    }
  });

  it("lists thousands of conversations bit by bit", async () => {
    webCopyLook.mockResolvedValue(
      inventory({ conversations: Array.from({ length: 2500 }, (_, n) => one(n)) }),
    );
    show(copyWith({ state: "none" }));
    await screen.findByText(/2,500 conversations/);
    expect(screen.getAllByText(/^Talk/)).toHaveLength(100);
    fireEvent.click(button("Show more (2,400)"));
    expect(screen.getAllByText(/^Talk/)).toHaveLength(200);
  });

  it("can look again after an error, and stops looking when it is closed", async () => {
    webCopyLook.mockRejectedValueOnce("The connection to the project's container broke.");
    const { onClose } = show(copyWith({ state: "none" }));
    expect((await screen.findByRole("alert")).textContent).toContain("container broke");
    fireEvent.click(button("Try again"));
    await screen.findByText(/3 conversations/);
    fireEvent.click(button("Close"));
    expect(onClose).toHaveBeenCalled();
  });

  it("does not show an old answer after it has looked again", async () => {
    let late: (there: WebCopyInventory) => void = () => {};
    webCopyLook.mockReturnValueOnce(new Promise((done) => (late = done)));
    webCopyLook.mockReturnValueOnce(new Promise(() => {}));
    const copy = copyWith({ state: "none" });
    const { to } = show(copy);
    // The project is stopped, and started again.
    to(copy, false);
    expect(webCopyStopLooking).toHaveBeenCalledWith("p1");
    to(copy, true);
    await act(async () => late(inventory()));
    expect(screen.getByRole("status").textContent).toContain("Looking through the project");
  });
});

describe("where to", () => {
  it("shows host, person, system and room, and sends the choice about notes", () => {
    const copy = copyWith(signedIn());
    show(copy);
    const dialog = screen.getByRole("dialog");
    for (const text of ["web.example.com", "ann@example.com", "garden"])
      expect(within(dialog).getByText(text)).toBeTruthy();
    expect(dialog.textContent).toContain("40.0 GB are free there, and 1.0 GB are needed");
    expect(dialog.textContent).toContain("They stay as they are");
    fireEvent.keyDown(screen.getByRole("radiogroup"), { key: "ArrowRight" });
    fireEvent.click(button("Start"));
    expect(copy.start).toHaveBeenCalledWith("leave");
  });

  it("offers to look again when there is no room", () => {
    const copy = copyWith(signedIn({ free: 1000 }));
    show(copy);
    expect(screen.getByText(/There is not enough room: 1.0 GB are needed/)).toBeTruthy();
    fireEvent.click(button("Look again"));
    expect(copy.askRoom).toHaveBeenCalled();
  });

  it("shows why a line is refused, and lets nobody send it twice", async () => {
    const copy = copyWith({ state: "none" });
    const { to } = show(copy);
    await screen.findByText(/3 conversations/);
    fireEvent.click(tick(KNOWS));
    fireEvent.click(button("Next"));
    fireEvent.change(screen.getByLabelText("Address and code"), { target: { value: LINE } });
    const busy = copyWith({ state: "none" }, { busy: true });
    to(busy);
    const field = screen.getByLabelText<HTMLInputElement>("Address and code");
    // A field that is disabled would lose the focus.
    expect([field.readOnly, field.disabled]).toEqual([true, false]);
    fireEvent.submit(field.closest("form")!);
    expect(busy.signIn).not.toHaveBeenCalled();
    to(copyWith({ state: "none" }, { error: "This code has been used or has ended." }));
    expect(screen.getByRole("alert").textContent).toContain("has been used");
  });
});

describe("on its way", () => {
  it("shows how far it is, and is only hidden when it is closed", () => {
    const copy = copyWith(going());
    const { onClose } = show(copy);
    expect(screen.getByRole("progressbar").getAttribute("aria-valuenow")).toBe("49");
    expect(screen.getByText(/212.0 MB of 430.0 MB, about 3 minutes left/)).toBeTruthy();
    fireEvent.click(button("Hide"));
    expect(onClose).toHaveBeenCalled();
    expect(copy.cancel).not.toHaveBeenCalled();
  });

  it("reads out why it waits, but not each number", () => {
    const waiting = { code: "shut", text: "Updates are being installed in the system." };
    show(copyWith(going({ waiting })));
    const said = screen.getByRole("status");
    expect(said.textContent).toBe(waiting.text);
    expect(screen.queryByText(/left$/)).toBeNull();
  });

  it("asks before it is cancelled, and closes after that", () => {
    const copy = copyWith(going());
    const { onClose, to } = show(copy);
    fireEvent.click(button("Cancel the copy"));
    expect(copy.cancel).not.toHaveBeenCalled();
    fireEvent.click(button("No"));
    fireEvent.click(button("Cancel the copy"));
    fireEvent.click(button("Yes, cancel the copy"));
    expect(copy.cancel).toHaveBeenCalledTimes(1);
    to(copyWith({ state: "none" }));
    expect(onClose).toHaveBeenCalled();
  });

  it("can be cancelled at any time, and the focus is on No then", () => {
    show(copyWith(going({ stage: "placing" })));
    fireEvent.click(button("Cancel the copy"));
    expect(document.activeElement).toBe(button("No"));
    fireEvent.click(button("No"));
    expect(screen.getByRole("dialog").contains(document.activeElement)).toBe(true);
  });
});

describe("when it has stopped", () => {
  it("offers what is possible, and nothing else", () => {
    const copy = copyWith(stopped());
    const { to } = show(copy);
    expect(screen.getByRole("alert").textContent).toContain("not enough room");
    fireEvent.click(button("Continue"));
    expect(copy.resume).toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: "Put it away" })).toBeNull();

    const over = copyWith(
      stopped({ to: null, can_continue: false, can_cancel: false, can_forget: true }),
    );
    to(over);
    expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
    fireEvent.click(button("Put it away"));
    expect(over.forget).toHaveBeenCalled();
  });
});

describe("when something that was chosen is missing", () => {
  const missing = () =>
    stopped({
      problem: { code: "missing", text: "The project has changed: 5 of 7 conversations are gone." },
      missing: {
        files: 11,
        of_files: 14,
        conversations: 5,
        of_conversations: 7,
        names: [{ name: "plans/beans.md", why: "gone" }],
      },
    });

  it("names it, and copies the rest only for somebody who has seen how much it is", () => {
    const copy = copyWith(missing());
    show(copy);
    const name = screen.getByText("plans/beans.md");
    expect(name.closest("details")).toBeNull();
    expect(screen.getByText("and 10 more, not named here")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
    fireEvent.click(button("Copy the rest"));
    expect(copy.resume).toHaveBeenCalledWith(11);
  });

  it("says of a key only what is known, and that an old copy goes when there is no room", () => {
    const why = ["key-sent", "history-key-sent", "no-room", "unsearched"] as const;
    const names = why.map((why) => ({ name: `shed/${why}`, why, is_of_project: true }));
    show(
      copyWith(
        stopped({
          problem: { code: "missing", text: "The project has changed." },
          missing: { files: 4, of_files: 14, conversations: 0, of_conversations: 7, names },
        }),
      ),
    );
    expect(screen.getByText(/so the key may have been in it/)).toBeTruthy();
    expect(screen.getByText(/so it may have been sent with it/)).toBeTruthy();
    expect(screen.getByText(/no room to send it.*it is taken out of the system again/)).toBeTruthy();
    expect(screen.getByText(/could not be searched for keys/)).toBeTruthy();
  });

  it("counts below the fold all that is missing, not the lines", () => {
    const names = Array.from({ length: 8 }, (_, n) => ({ name: `plans/${n}.md`, why: "gone" }));
    show(
      copyWith(
        stopped({
          problem: { code: "missing", text: "The project has changed." },
          missing: { files: 11, of_files: 14, conversations: 0, of_conversations: 7, names },
        }),
      ),
    );
    expect(screen.getByText("6 more")).toBeTruthy();
    expect(screen.getByText("and 3 more, not named here")).toBeTruthy();
  });

  it("closes at a Cancel after a Begin anew that the service did not hear", async () => {
    const copy = copyWith(missing());
    const { onClose, to } = show(copy);
    fireEvent.click(button("Begin anew"));
    const refused = { problem: { code: "not-cancelled", text: "The service could not be told." } };
    to({ ...copy, view: stopped(refused) });
    fireEvent.click(button("Cancel the copy"));
    fireEvent.click(button("Yes, cancel the copy"));
    to(copyWith({ state: "none" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
  });

  it("can be begun anew, in the same dialog", async () => {
    const copy = copyWith(missing());
    const { onClose, to } = show(copy);
    fireEvent.click(button("Begin anew"));
    expect(copy.cancel).toHaveBeenCalled();
    to(copyWith({ state: "none" }));
    await screen.findByText(/3 conversations/);
    expect(onClose).not.toHaveBeenCalled();
  });
});

describe("opened again while it signs in", () => {
  it("waits for that, and then shows where it goes", async () => {
    const busy = copyWith({ state: "none" }, { busy: true });
    const { to } = show(busy);
    expect(screen.getByRole("status").textContent).toBe("Signing in…");
    expect(webCopyLook).not.toHaveBeenCalled();
    to(copyWith(signedIn(), { busy: true }));
    expect(button("Start")).toBeTruthy();
  });

  it("looks through the project if that has failed, and asks again if it is refused", async () => {
    webCopyLook.mockRejectedValueOnce("A copy of this project is under way already.");
    const { to } = show(copyWith({ state: "none" }, { busy: true }));
    const copy = copyWith({ state: "none" }, { error: "This code has ended." });
    to(copy);
    await screen.findByText(/under way already/);
    // Once when it was opened by the other one, and once for the refusal.
    expect(copy.refresh).toHaveBeenCalled();
  });
});

describe("done", () => {
  it("says what came, what stayed and what is different", () => {
    const copy = copyWith({
      state: "done",
      to: TO,
      outcome: outcome({
        beside: [
          {
            kind: "memory",
            name: "projects/-workspace/memory",
            title: null,
            why: null,
            to: "projects/-workspace/memory/from-api",
            pointer: false,
          },
        ],
        stayed: [{ name: "plans/beans.md", why: "gone" }],
        more: 2,
      }),
      is_unseen: false,
    });
    const { onClose } = show(copy);
    const text = screen.getByRole("dialog").textContent;
    expect(text).not.toContain("last answer");
    expect(text).toContain("Copied into garden: 7 conversations.");
    expect(text).toContain("Left as it was there: 1 skill.");
    expect(text).toContain("skill peel");
    expect(text).toContain("~/.claude/projects/-workspace/memory/from-api");
    expect(text).toContain("Claude does not know of it");
    expect(text).toContain("Not everything that you chose came: 1 file was not sent.");
    expect(text).toContain("plans/beans.md was gone");
    expect(screen.getByText("plans/beans.md").closest("details")).toBeNull();
    expect(text).toContain("two copies");
    fireEvent.click(button("Open in Triple-C Web"));
    // The page gives no address: Rust opens the one that was pasted.
    expect(copy.open).toHaveBeenCalledWith();
    fireEvent.click(button("Close"));
    expect(copy.forget).toHaveBeenCalled();
    expect(onClose).toHaveBeenCalled();
  });
});

describe("texts of others", () => {
  const HOSTILE = "<img src=x onerror=alert(1)>\u202egnp.exe";
  const LONG = "n".repeat(3000);

  it("are only ever text, and turn nothing around them", async () => {
    webCopyLook.mockResolvedValue(
      inventory({
        conversations: [one(1, { title: HOSTILE }), one(2, { title: LONG })],
        skills: [own(`skills/${HOSTILE}`)],
      }),
    );
    show(copyWith({ state: "none" }), true, HOSTILE);
    await screen.findByText(/2 conversations/);
    expect(document.querySelector("img")).toBeNull();
    const names = screen.getAllByText(HOSTILE);
    expect(names).toHaveLength(2);
    for (const name of [...names, screen.getByText(LONG)]) {
      expect(name.tagName).toBe("BDI");
      expect(name.className).toContain("overflow-wrap:anywhere");
    }
  });

  it("of the service are, too", () => {
    const to = { host: "web.example.com", system: HOSTILE, account: LONG };
    const { to: next } = show(copyWith(signedIn({ to })));
    expect(screen.getByText(HOSTILE).tagName).toBe("BDI");
    expect(screen.getByText(LONG).tagName).toBe("BDI");
    next(copyWith(stopped({ to, problem: { code: "failed", text: "It failed.", said: HOSTILE } })));
    expect(screen.getByText(/The system says:/)).toBeTruthy();
    expect(document.querySelector("img")).toBeNull();
  });

  it("with a word that nobody knows do not break anything", () => {
    const strange = { kind: "spell", name: "x", title: null, why: "magic", to: null, pointer: null };
    const odd = outcome({ kept: [strange] });
    show(copyWith({ state: "done", to: TO, outcome: odd, is_unseen: false }));
    expect(screen.getByRole("dialog").textContent).toContain("The system could not take it.");
  });
});

describe("done, but the last answer of the service was lost", () => {
  it("shows what came of it all the same, and no error", () => {
    const copy = copyWith({
      state: "done",
      to: TO,
      outcome: outcome({ stayed: [{ name: "plans/beans.md", why: "gone" }] }),
      is_unseen: true,
    });
    show(copy);
    const text = screen.getByRole("dialog").textContent;
    expect(text).toContain("Copied into garden: 7 conversations.");
    expect(text).toContain("The page of the system shows whether it is still there");
    expect(text).toContain("plans/beans.md");
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("the keyboard", () => {
  it("stays in the dialog from step to step, and Escape only hides a copy", async () => {
    const copy = copyWith(signedIn());
    const { onClose, to } = show(copy);
    button("Start").focus();
    to(copyWith(going()));
    // The button is gone, and the focus must not fall out of the dialog.
    expect(screen.getByRole("dialog").contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(document.activeElement!, { key: "Escape" });
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(copy.cancel).not.toHaveBeenCalled();
  });

  it("puts the cursor into the line", async () => {
    show(copyWith({ state: "none" }));
    await screen.findByText(/3 conversations/);
    fireEvent.click(tick(KNOWS));
    fireEvent.click(button("Next"));
    await waitFor(() => expect(document.activeElement).toBe(screen.getByLabelText("Address and code")));
  });
});

describe("the bar in the project", () => {
  it("is only there while there is something to say", () => {
    const onShow = vi.fn();
    const { rerender } = render(<WebCopyBanner view={{ state: "none" }} onShow={onShow} />);
    expect(screen.queryByRole("status")).toBeNull();
    rerender(<WebCopyBanner view={going()} onShow={onShow} />);
    expect(screen.getByRole("status").textContent).toContain("Copying to web.example.com. 212.0 MB of 430.0 MB");
    fireEvent.click(button("Show"));
    expect(onShow).toHaveBeenCalled();
    rerender(<WebCopyBanner view={stopped()} onShow={onShow} />);
    expect(screen.getByRole("status").textContent).toContain("is not finished");
  });
});
