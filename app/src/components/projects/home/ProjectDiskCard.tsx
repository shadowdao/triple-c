import { useCallback, useEffect, useRef, useState } from "react";
import type { CacheClearReport, Project, ProjectDiskUsage } from "../../../lib/types";
import { clearProjectCaches, getProjectDiskUsage } from "../../../lib/tauri-commands";
import { formatBytes } from "../../../lib/formatBytes";
import Button from "../../ui/Button";
import Modal from "../../ui/Modal";
import { formatAge } from "./format";

/** What "Clear caches" touches, for the confirmation. Mirrors
 *  `docker/disk/caches.rs`'s script. */
const CACHES_CLEARED = [
  "Go build cache (go clean -cache)",
  "npm download cache (npm cache clean --force)",
  "pip, uv and yarn caches",
  "older Playwright browser revisions (the newest of each is kept; a project pinned to an older Playwright will need npx playwright install again)",
  "Cargo registry downloads and extracted sources",
];

const CACHE_LABEL: Record<string, string> = {
  go: "Go build cache",
  npm: "npm cache",
  pip: "pip cache",
  uv: "uv cache",
  yarn: "yarn cache",
  playwright: "Old Playwright browsers",
  cargo: "Cargo registry",
};

interface Props {
  project: Project;
}

/**
 * Project Home's disk card (triple-c#89): the home volume, the config volume
 * and the container's writable layer, plus "Clear caches".
 *
 * Sizing is Docker's whole-host measurement and can take minutes on a big
 * disk, so it never blocks the tab: the card renders at once, the backend
 * shares and caches one measurement, and a measurement that outruns its wait
 * comes back as `pending` with an offer to check again.
 */
export default function ProjectDiskCard({ project }: Props) {
  const [usage, setUsage] = useState<ProjectDiskUsage | null>(null);
  const [loading, setLoading] = useState(false);
  const [confirmOpen, setConfirmOpen] = useState(false);
  // Every piece of clear state names the project it belongs to. The card is
  // reused when the user switches projects, and a clear can run for minutes:
  // without the id, project B would show A's "Clearing…" or A's result.
  const [clearingIds, setClearingIds] = useState<ReadonlySet<string>>(new Set());
  const [clearOutcome, setClearOutcome] = useState<
    { projectId: string; report: CacheClearReport | null; error: string | null } | null
  >(null);
  const running = project.status === "running";
  // Drop answers for a project this card no longer shows.
  const currentId = useRef(project.id);
  currentId.current = project.id;
  const clearing = clearingIds.has(project.id);
  const outcome = clearOutcome?.projectId === project.id ? clearOutcome : null;
  const clearResult = outcome?.report ?? null;
  const clearError = outcome?.error ?? null;

  const load = useCallback(
    async (refresh: boolean) => {
      const id = project.id;
      setLoading(true);
      try {
        const u = await getProjectDiskUsage(id, refresh);
        if (currentId.current === id) setUsage(u);
      } catch (e) {
        if (currentId.current === id)
          setUsage({
            home_volume_bytes: null,
            config_volume_bytes: null,
            container_bytes: null,
            measured_at: null,
            home_warn_bytes: 0,
            error: String(e),
            pending: false,
          });
      } finally {
        if (currentId.current === id) setLoading(false);
      }
    },
    [project.id],
  );

  useEffect(() => {
    setUsage(null);
    setConfirmOpen(false);
    void load(false);
  }, [load]);

  const handleClear = async () => {
    const id = project.id;
    setConfirmOpen(false);
    setClearOutcome(null);
    setClearingIds((s) => new Set(s).add(id));
    try {
      const report = await clearProjectCaches(id);
      setClearOutcome({ projectId: id, report, error: null });
      if (currentId.current === id) void load(true);
    } catch (e) {
      setClearOutcome({ projectId: id, report: null, error: String(e) });
    } finally {
      setClearingIds((s) => {
        const next = new Set(s);
        next.delete(id);
        return next;
      });
    }
  };

  const overThreshold =
    usage?.home_volume_bytes != null &&
    usage.home_warn_bytes > 0 &&
    usage.home_volume_bytes > usage.home_warn_bytes;

  const size = (bytes: number | null | undefined) =>
    bytes == null ? (loading ? "Measuring…" : "Unknown") : formatBytes(bytes);

  return (
    <section
      aria-label="Disk usage"
      className={`p-3 border rounded-[var(--radius-panel)] bg-[var(--bg-secondary)] space-y-2 ${
        overThreshold ? "border-[var(--warning)]" : "border-[var(--border-color)]"
      }`}
    >
      <div className="flex items-baseline justify-between gap-2">
        <h2 className="text-[11px] font-semibold uppercase tracking-wide text-[var(--text-secondary)]">
          Disk usage
        </h2>
        <span className="text-xs text-[var(--text-secondary)]">
          {usage?.measured_at ? `Measured ${formatAge(usage.measured_at) ?? ""}` : null}
        </span>
      </div>

      <dl className="flex flex-wrap gap-x-6 gap-y-1 text-xs">
        <div>
          <dt className="inline text-[var(--text-secondary)]">Home volume </dt>
          <dd className="inline text-[var(--text-primary)] font-medium" data-testid="disk-home">
            {size(usage?.home_volume_bytes)}
          </dd>
        </div>
        <div>
          <dt className="inline text-[var(--text-secondary)]">Claude config </dt>
          <dd className="inline text-[var(--text-primary)] font-medium">
            {size(usage?.config_volume_bytes)}
          </dd>
        </div>
        <div>
          <dt className="inline text-[var(--text-secondary)]">Container layer </dt>
          <dd className="inline text-[var(--text-primary)] font-medium" data-testid="disk-container">
            {size(usage?.container_bytes)}
          </dd>
        </div>
      </dl>

      {overThreshold && usage && (
        // Glyph and words, not colour alone.
        <p role="status" className="text-xs text-[var(--text-primary)]">
          <span aria-hidden="true">⚠ </span>
          The home volume is over {formatBytes(usage.home_warn_bytes)}. Package caches are the
          usual cause; Clear caches removes the ones that refill themselves.
        </p>
      )}

      {usage?.error && (
        // Pending is progress, not a fault; a failure or timeout says so, and
        // the backend will not start another walk for a couple of minutes.
        <p
          className={`text-xs ${usage.pending ? "text-[var(--text-secondary)]" : "text-[var(--error)]"}`}
          role={usage.pending ? "status" : "alert"}
        >
          {usage.error}
        </p>
      )}

      <div className="flex flex-wrap items-center gap-2">
        <Button onClick={() => void load(true)} disabled={loading}>
          {loading ? "Measuring…" : usage?.pending ? "Check again" : "Measure again"}
        </Button>
        <Button
          onClick={() => setConfirmOpen(true)}
          unavailable={!running || clearing}
          unavailableReason={
            clearing ? "Clearing caches…" : "Start the container to clear its caches."
          }
        >
          {clearing ? "Clearing caches…" : "Clear caches"}
        </Button>
        {!running && (
          <span className="text-xs text-[var(--text-secondary)]">
            Clear caches needs the container running.
          </span>
        )}
      </div>

      {clearError && (
        <p role="alert" className="text-xs text-[var(--error)]">
          {clearError}
        </p>
      )}

      {clearResult && (
        <div role="status" className="text-xs text-[var(--text-secondary)] space-y-0.5">
          <p className="text-[var(--text-primary)]">
            Freed {formatBytes(clearResult.freed_bytes)}.
          </p>
          <ul>
            {clearResult.items
              .filter((i) => i.status !== "absent")
              .map((i) => (
                <li key={i.name}>
                  {CACHE_LABEL[i.name] ?? i.name}:{" "}
                  {i.status === "failed" ? "could not be cleared" : formatBytes(i.freed_bytes)}
                </li>
              ))}
          </ul>
        </div>
      )}

      {confirmOpen && (
        <Modal
          title="Clear caches"
          onClose={() => setConfirmOpen(false)}
          widthClassName="w-[28rem]"
          footer={
            <>
              <Button size="md" variant="ghost" onClick={() => setConfirmOpen(false)}>
                Cancel
              </Button>
              <Button size="md" variant="primary" onClick={() => void handleClear()}>
                Clear caches
              </Button>
            </>
          }
        >
          <div className="space-y-2 text-[13px] text-[var(--text-secondary)]">
            <p>
              Runs these cleanups as <code>claude</code> inside{" "}
              <strong className="text-[var(--text-primary)]">{project.name}</strong>:
            </p>
            <ul className="list-disc pl-5">
              {CACHES_CLEARED.map((c) => (
                <li key={c}>{c}</li>
              ))}
            </ul>
            <p>
              Each refills itself the next time its tool needs it, at the cost of a download or
              rebuild. Nothing else in the home directory is touched. Best run while nothing is
              building.
            </p>
          </div>
        </Modal>
      )}
    </section>
  );
}
