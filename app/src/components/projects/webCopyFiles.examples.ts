import type {
  WebCopyHere,
  WebCopyChecked,
  WebCopyFolder,
  WebCopyFolderRepository,
  WebCopyFolders,
  WebCopyInventory,
} from "../../lib/types";

/** Made-up projects for the tests of the dialog. */

const none = { count: 0, names: [] };
export const amount = (files: number, bytes: number) => ({ files, bytes, links: 0 });

export const repository = (
  path: string,
  more: Partial<WebCopyFolderRepository> = {},
): WebCopyFolderRepository => ({
  path,
  name: path,
  of: null,
  is_worktree: false,
  branch: "main",
  ahead: 3,
  changed: 12,
  stashes: 1,
  unwatched: 0,
  pushed: "not-all",
  obstacles: [],
  history: {
    reasons: [],
    more_reasons: 0,
    is_only_by_names: true,
    open: [],
    needs_yes: false,
    amount: amount(310, 886 * 2 ** 20),
  },
  lost: [],
  hooks: 0,
  left_refs: none,
  left_logs: 0,
  ...more,
});

export const folder = (path: string, more: Partial<WebCopyFolder> = {}): WebCopyFolder => ({
  path,
  name: path,
  amount: amount(4_210, 1.2 * 2 ** 30),
  is_on: true,
  lines: [],
  more_lines: 0,
  keys: [],
  more_keys: 0,
  doubtful: [],
  more_doubtful: 0,
  repositories: [],
  stays: {},
  aside: {},
  over: null,
  not_searched: none,
  left_links: none,
  ...more,
});

export const folders = (more: Partial<WebCopyFolders> = {}): WebCopyFolders => ({
  folders: [folder("shop")],
  more_folders: 0,
  loose: [],
  more_loose: 0,
  stays: {},
  runs: [],
  more_runs: 0,
  is_incomplete: false,
  over: null,
  ...more,
});

export const stays = (more: Partial<WebCopyHere> = {}): WebCopyHere => ({
  files: none,
  again: none,
  missed: none,
  history: none,
  no_history: none,
  ...more,
});

export const checked = (more: Partial<WebCopyChecked> = {}): WebCopyChecked => ({
  folders: [{ path: "shop", ...amount(4_210, 1.2 * 2 ** 30) }],
  files: 4_210,
  bytes: 1.2 * 2 ** 30,
  runs: [],
  here: stays(),
  without_yes: [],
  over: null,
  ...more,
});

/** One repository, one `.env` and one `node_modules`: what most people have. */
export const usual = () =>
  folders({
    folders: [
      folder("shop", {
        repositories: [
          repository("shop", {
            history: {
              ...repository("shop").history,
              open: ["gone"],
              needs_yes: true,
            },
            lost: ["author", "usual"],
          }),
        ],
        keys: [{ path: "shop/.env", name: "shop/.env", why: "key", is_tracked: false }],
        lines: [
          {
            path: "shop/node_modules",
            name: "shop/node_modules",
            why: "remade",
            amount: amount(31_000, 800 * 2 ** 20),
          },
        ],
        aside: { "empty-folder": { count: 1, names: ["shop/tmp"] } },
      }),
    ],
  });

export const known = (): WebCopyInventory => ({
  conversations: [
    {
      name: "projects/-workspace/1",
      title: "Talk 1",
      last: null,
      time: 1_790_000_000,
      cwd: "/workspace",
      scripted: false,
      bytes: 1024 * 1024,
      work: { files: 1, bytes: 1024 },
      plans: [],
      has_more_plans: false,
    },
  ],
  memory: [],
  without_titles: 0,
  skills: [],
  agents: [],
  commands: [],
  instructions: null,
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
    environment: [],
    mcp_servers: [],
    plugins: [],
    more_mcp_servers: 0,
    more_plugins: 0,
    more_repositories: 0,
    from_triple_c: [],
    from_marketplace: [],
    repositories: [],
    other_plans: [],
    left: {},
    is_incomplete: false,
  },
});
