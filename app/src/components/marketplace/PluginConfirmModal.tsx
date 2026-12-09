import { useEffect, useState } from "react";
import Modal from "../ui/Modal";
import Button from "../ui/Button";
import { marketplacePluginComponents } from "../../lib/tauri-commands";
import type { CatalogItem, MarketplaceItemRef, PluginComponent } from "../../lib/types";

interface Props {
  item: CatalogItem;
  itemRef: MarketplaceItemRef;
  /** The commit whose components are listed; the install pins exactly this one. */
  commit: string;
  onConfirm: () => void;
  onCancel: () => void;
}

type Loaded =
  | { state: "loading" }
  | { state: "ready"; components: PluginComponent[] }
  | { state: "error"; message: string };

/**
 * Plugins can bring hooks, MCP servers and commands — from their catalog
 * entry as well as their folder — so installing one is always confirmed with
 * everything that will run listed (PR review #4). The list is read when the
 * modal opens, at `commit`, rather than carried in every snapshot; until it
 * has been shown, the install cannot be confirmed.
 */
export default function PluginConfirmModal({ item, itemRef, commit, onConfirm, onCancel }: Props) {
  const [loaded, setLoaded] = useState<Loaded>({ state: "loading" });
  const { marketplace_id, kind, key } = itemRef;

  useEffect(() => {
    let live = true;
    setLoaded({ state: "loading" });
    marketplacePluginComponents({ marketplace_id, kind, key }, commit).then(
      (components) => live && setLoaded({ state: "ready", components }),
      (e) => live && setLoaded({ state: "error", message: String(e) }),
    );
    return () => {
      live = false;
    };
  }, [marketplace_id, kind, key, commit]);

  return (
    <Modal
      title={`Install plugin “${item.name}”?`}
      description={`This plugin adds what is listed below to Claude Code inside the container; hooks and servers run there.${
        commit ? ` Version ${commit.slice(0, 8)}.` : ""
      }`}
      widthClassName="w-[44rem]"
      onClose={onCancel}
      footer={
        <>
          <Button size="md" variant="ghost" onClick={onCancel}>
            Cancel
          </Button>
          <Button size="md" variant="primary" onClick={onConfirm} disabled={loaded.state !== "ready"}>
            Install plugin
          </Button>
        </>
      }
    >
      {loaded.state === "loading" && (
        <p className="text-xs text-[var(--text-secondary)]">Reading what this plugin runs…</p>
      )}
      {loaded.state === "error" && (
        <p role="alert" className="text-xs text-[var(--error)]">
          Could not read what this plugin runs, so it cannot be installed: {loaded.message}
        </p>
      )}
      {loaded.state === "ready" &&
        (loaded.components.length === 0 ? (
          <p className="text-xs text-[var(--text-secondary)]">
            This plugin declares no hooks, MCP servers or commands. It may still add skills or agents.
          </p>
        ) : (
          <ul className="space-y-2 max-h-[60vh] overflow-auto">
            {loaded.components.map((c) => (
              <li key={c.label}>
                <p className="text-xs font-medium mb-1">{c.label}</p>
                <pre className="p-2 text-xs font-mono whitespace-pre-wrap break-all rounded-[var(--radius-control)] bg-[var(--bg-primary)] border border-[var(--border-color)]">
                  {c.content}
                </pre>
              </li>
            ))}
          </ul>
        ))}
    </Modal>
  );
}
