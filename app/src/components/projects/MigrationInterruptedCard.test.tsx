import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import MigrationInterruptedCard from "./MigrationInterruptedCard";
import type { MigrationState } from "../../lib/types";

function record(over: Partial<MigrationState> = {}): MigrationState {
  return {
    phase: "interrupted",
    from_image_id: null,
    to_base_id: null,
    started_at: "2026-12-09T10:00:00Z",
    report: null,
    rollback_image: "triple-c-snapshot-x:pre-migration-1",
    staging_path: null,
    options: { replay_packages: true, copy_paths: true, keep_rollback: true },
    plan: null,
    ...over,
  } as MigrationState;
}

describe("MigrationInterruptedCard", () => {
  it("says which step the run stopped in", () => {
    render(
      <MigrationInterruptedCard
        record={record({
          last_step: "Saving the migrated image",
          last_step_at: "2026-12-09T10:05:00Z",
        })}
        onResume={vi.fn()}
        onRollback={vi.fn()}
      />,
    );
    expect(screen.getByText(/It stopped during:/)).toBeInTheDocument();
    expect(screen.getByText("Saving the migrated image")).toBeInTheDocument();
    expect(screen.getByText(/that step began/)).toBeInTheDocument();
  });

  it("says nothing about a step for a record from an older build", () => {
    render(
      <MigrationInterruptedCard record={record()} onResume={vi.fn()} onRollback={vi.fn()} />,
    );
    expect(screen.queryByText(/It stopped during:/)).toBeNull();
    expect(screen.getByRole("button", { name: "Resume update" })).toBeInTheDocument();
  });
});
