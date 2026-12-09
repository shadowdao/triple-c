import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import ProjectDiskCard from "./ProjectDiskCard";
import type { CacheClearReport, Project, ProjectDiskUsage } from "../../../lib/types";

const getProjectDiskUsage = vi.fn<(id: string, refresh?: boolean) => Promise<ProjectDiskUsage>>();
const clearProjectCaches = vi.fn<(id: string) => Promise<CacheClearReport>>();

vi.mock("../../../lib/tauri-commands", () => ({
  getProjectDiskUsage: (id: string, r?: boolean) => getProjectDiskUsage(id, r),
  clearProjectCaches: (id: string) => clearProjectCaches(id),
}));

const WARN = 20_000_000_000;

function usage(over: Partial<ProjectDiskUsage> = {}): ProjectDiskUsage {
  return {
    home_volume_bytes: 3_200_000_000,
    config_volume_bytes: 120_000_000,
    container_bytes: 1_500_000_000,
    measured_at: new Date().toISOString(),
    home_warn_bytes: WARN,
    error: null,
    pending: false,
    ...over,
  };
}

function project(status: Project["status"], id = "p1", name = "whp"): Project {
  return { id, name, status } as unknown as Project;
}

beforeEach(() => {
  vi.clearAllMocks();
  getProjectDiskUsage.mockResolvedValue(usage());
});

describe("ProjectDiskCard", () => {
  it("shows the home volume, config volume and container layer sizes", async () => {
    render(<ProjectDiskCard project={project("running")} />);
    await waitFor(() => expect(screen.getByTestId("disk-home")).toHaveTextContent("3.2 GB"));
    expect(screen.getByText("120.0 MB")).toBeInTheDocument();
    expect(screen.getByTestId("disk-container")).toHaveTextContent("1.5 GB");
    expect(getProjectDiskUsage).toHaveBeenCalledWith("p1", false);
    expect(screen.queryByText(/is over/)).not.toBeInTheDocument();
  });

  it("warns with words, not colour alone, past the threshold", async () => {
    getProjectDiskUsage.mockResolvedValue(usage({ home_volume_bytes: 258_000_000_000 }));
    render(<ProjectDiskCard project={project("stopped")} />);
    expect(await screen.findByText(/home volume is over 20\.0 GB/)).toBeInTheDocument();
  });

  it("treats an unknown size as unknown, never as zero", async () => {
    getProjectDiskUsage.mockResolvedValue(usage({ container_bytes: null }));
    render(<ProjectDiskCard project={project("running")} />);
    await waitFor(() => expect(screen.getByTestId("disk-container")).toHaveTextContent("Unknown"));
  });

  it("offers to check again while the measurement is still running", async () => {
    getProjectDiskUsage.mockResolvedValueOnce(
      usage({
        home_volume_bytes: null,
        config_volume_bytes: null,
        container_bytes: null,
        measured_at: null,
        error: "Still measuring.",
        pending: true,
      }),
    );
    render(<ProjectDiskCard project={project("running")} />);
    expect(await screen.findByText("Still measuring.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Check again" }));
    await waitFor(() => expect(getProjectDiskUsage).toHaveBeenLastCalledWith("p1", true));
    await waitFor(() => expect(screen.getByTestId("disk-home")).toHaveTextContent("3.2 GB"));
  });

  it("says Clear caches needs a running container, and will not run it", async () => {
    render(<ProjectDiskCard project={project("stopped")} />);
    expect(await screen.findByText("Clear caches needs the container running.")).toBeInTheDocument();
    const button = screen.getByRole("button", { name: "Clear caches" });
    expect(button).toHaveAttribute("aria-disabled", "true");
    fireEvent.click(button);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(clearProjectCaches).not.toHaveBeenCalled();
  });

  it("confirms, clears, reports the space freed and re-measures", async () => {
    clearProjectCaches.mockResolvedValue({
      freed_bytes: 258_000_000_000,
      items: [
        { name: "go", status: "cleared", freed_bytes: 257_000_000_000 },
        { name: "npm", status: "failed", freed_bytes: 0 },
        { name: "uv", status: "absent", freed_bytes: 0 },
      ],
    });
    render(<ProjectDiskCard project={project("running")} />);
    await screen.findByText("3.2 GB");

    fireEvent.click(screen.getByRole("button", { name: "Clear caches" }));
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveTextContent("go clean -cache");
    fireEvent.click(screen.getAllByRole("button", { name: "Clear caches" }).at(-1)!);

    expect(await screen.findByText("Freed 258.0 GB.")).toBeInTheDocument();
    expect(screen.getByText("Go build cache: 257.0 GB")).toBeInTheDocument();
    expect(screen.getByText("npm cache: could not be cleared")).toBeInTheDocument();
    expect(screen.queryByText(/uv cache/)).not.toBeInTheDocument();
    expect(clearProjectCaches).toHaveBeenCalledWith("p1");
    await waitFor(() => expect(getProjectDiskUsage).toHaveBeenLastCalledWith("p1", true));
  });

  it("shows why a cache clear failed", async () => {
    clearProjectCaches.mockRejectedValue("The container is not running.");
    render(<ProjectDiskCard project={project("running")} />);
    await screen.findByText("3.2 GB");
    fireEvent.click(screen.getByRole("button", { name: "Clear caches" }));
    fireEvent.click(screen.getAllByRole("button", { name: "Clear caches" }).at(-1)!);
    expect(await screen.findByRole("alert")).toHaveTextContent("The container is not running.");
  });

  it("keeps a running clear and its result with the project it was started for", async () => {
    let finish: (r: CacheClearReport) => void = () => {};
    clearProjectCaches.mockImplementation(
      () => new Promise<CacheClearReport>((resolve) => (finish = resolve)),
    );
    const { rerender } = render(<ProjectDiskCard project={project("running", "p1", "alpha")} />);
    await screen.findByText("3.2 GB");
    fireEvent.click(screen.getByRole("button", { name: "Clear caches" }));
    fireEvent.click(screen.getAllByRole("button", { name: "Clear caches" }).at(-1)!);
    expect(await screen.findByRole("button", { name: "Clearing caches…" })).toBeInTheDocument();

    // Switch to another project while alpha's clear is still running.
    rerender(<ProjectDiskCard project={project("running", "p2", "beta")} />);
    const betaButton = screen.getByRole("button", { name: "Clear caches" });
    expect(betaButton).not.toHaveAttribute("aria-disabled", "true");

    // Alpha's clear finishes while beta is shown: beta shows nothing of it.
    finish({ freed_bytes: 5_000_000_000, items: [{ name: "go", status: "cleared", freed_bytes: 5_000_000_000 }] });
    await waitFor(() => expect(clearProjectCaches).toHaveBeenCalledTimes(1));
    await new Promise((r) => setTimeout(r, 0));
    expect(screen.queryByText(/Freed/)).not.toBeInTheDocument();
    // Alpha's usage is not re-measured into beta's card.
    expect(getProjectDiskUsage).not.toHaveBeenCalledWith("p1", true);

    // Back on alpha, its result is there.
    rerender(<ProjectDiskCard project={project("running", "p1", "alpha")} />);
    expect(await screen.findByText("Freed 5.0 GB.")).toBeInTheDocument();
  });

  it("calls a failed measurement a failure", async () => {
    getProjectDiskUsage.mockResolvedValue(
      usage({
        home_volume_bytes: null,
        config_volume_bytes: null,
        container_bytes: null,
        measured_at: null,
        error: "Measuring failed: Docker did not finish measuring disk usage within 30 minutes.",
        pending: false,
      }),
    );
    render(<ProjectDiskCard project={project("running")} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Measuring failed");
    expect(screen.getByRole("button", { name: "Measure again" })).toBeInTheDocument();
  });
});
