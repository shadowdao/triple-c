import { describe, it, expect, vi, beforeEach } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import OrphanVolumesSettings from "./OrphanVolumesSettings";
import type { OrphanVolume, OrphanVolumeReport, VolumeSizes } from "../../lib/types";

const listOrphanVolumes = vi.fn<() => Promise<OrphanVolumeReport>>();
const deleteOrphanVolume = vi.fn<(name: string, confirmation: string) => Promise<void>>();
const getVolumeSizes = vi.fn<(refresh?: boolean) => Promise<VolumeSizes>>();

vi.mock("../../lib/tauri-commands", () => ({
  listOrphanVolumes: () => listOrphanVolumes(),
  deleteOrphanVolume: (n: string, c: string) => deleteOrphanVolume(n, c),
  getVolumeSizes: (r?: boolean) => getVolumeSizes(r),
}));

const HOME: OrphanVolume = {
  name: "triple-c-home-gone",
  project_id: "gone",
  role: "home",
  project_name: "whp",
  created_at: "2026-01-01T00:00:00Z",
  last_used_at: "2026-05-01T00:00:00Z",
};
const CONFIG: OrphanVolume = {
  ...HOME,
  name: "triple-c-claude-config-gone",
  role: "config",
  project_name: null,
  last_used_at: null,
};

function sizes(s: Record<string, number>): VolumeSizes {
  return { sizes: s, measured_at: "2026-12-08T00:00:00Z", error: null, pending: false };
}

beforeEach(() => {
  vi.clearAllMocks();
  getVolumeSizes.mockResolvedValue(sizes({ [HOME.name]: 9_500_000_000 }));
});

describe("OrphanVolumesSettings", () => {
  it("lists each orphan with its project, role, size and dates", async () => {
    listOrphanVolumes.mockResolvedValue({ volumes: [HOME, CONFIG], unavailable: null });
    render(<OrphanVolumesSettings />);

    const home = await screen.findByTestId(`orphan-${HOME.name}`);
    expect(home).toHaveTextContent("whp");
    expect(home).toHaveTextContent("Home volume");
    await waitFor(() => expect(home).toHaveTextContent("9.5 GB"));
    expect(home).toHaveTextContent("created");
    expect(home).not.toHaveTextContent("last used unknown");

    const config = screen.getByTestId(`orphan-${CONFIG.name}`);
    expect(config).toHaveTextContent("Unknown project");
    expect(config).toHaveTextContent("Claude config volume");
    expect(config).toHaveTextContent("Size unknown");
    expect(config).toHaveTextContent("last used unknown");
    expect(getVolumeSizes).toHaveBeenCalledWith(false);
  });

  it("says so when there are none, and does not measure", async () => {
    listOrphanVolumes.mockResolvedValue({ volumes: [], unavailable: null });
    render(<OrphanVolumesSettings />);
    expect(await screen.findByText("No orphaned volumes.")).toBeInTheDocument();
    expect(getVolumeSizes).not.toHaveBeenCalled();
  });

  it("shows why detection was refused instead of an empty list", async () => {
    listOrphanVolumes.mockResolvedValue({
      volumes: [],
      unavailable: "Triple-C once loaded a projects.json it could not read",
    });
    render(<OrphanVolumesSettings />);
    expect(await screen.findByText(/could not read/)).toBeInTheDocument();
    expect(screen.queryByText("No orphaned volumes.")).not.toBeInTheDocument();
  });

  it("deletes only after the volume name is typed, and reloads", async () => {
    listOrphanVolumes
      .mockResolvedValueOnce({ volumes: [HOME], unavailable: null })
      .mockResolvedValueOnce({ volumes: [], unavailable: null });
    deleteOrphanVolume.mockResolvedValue(undefined);
    render(<OrphanVolumesSettings />);

    fireEvent.click(await screen.findByRole("button", { name: "Delete…" }));
    const confirm = screen.getByRole("button", { name: "Delete volume" });
    expect(confirm).toBeDisabled();
    // The project name is not enough: the gate is the volume's own name.
    fireEvent.change(screen.getByLabelText(/Type/), { target: { value: "whp" } });
    expect(confirm).toBeDisabled();
    fireEvent.change(screen.getByLabelText(/Type/), { target: { value: HOME.name } });
    expect(confirm).toBeEnabled();
    fireEvent.click(confirm);

    await waitFor(() => expect(deleteOrphanVolume).toHaveBeenCalledWith(HOME.name, HOME.name));
    expect(await screen.findByText(`Deleted ${HOME.name}.`)).toBeInTheDocument();
    expect(await screen.findByText("No orphaned volumes.")).toBeInTheDocument();
  });

  it("keeps the dialog open with the reason when the backend refuses", async () => {
    listOrphanVolumes.mockResolvedValue({ volumes: [HOME], unavailable: null });
    deleteOrphanVolume.mockRejectedValue("triple-c-home-gone is not an orphaned volume");
    render(<OrphanVolumesSettings />);

    fireEvent.click(await screen.findByRole("button", { name: "Delete…" }));
    fireEvent.change(screen.getByLabelText(/Type/), { target: { value: HOME.name } });
    fireEvent.click(screen.getByRole("button", { name: "Delete volume" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("not an orphaned volume");
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("warns that a config volume holds the Claude login and transcripts", async () => {
    listOrphanVolumes.mockResolvedValue({ volumes: [CONFIG], unavailable: null });
    render(<OrphanVolumesSettings />);
    fireEvent.click(await screen.findByRole("button", { name: "Delete…" }));
    expect(screen.getByRole("dialog")).toHaveTextContent("Claude login");
    expect(screen.getByRole("dialog")).toHaveTextContent("transcript");
  });

  it("reports a measurement still running without blocking the list", async () => {
    listOrphanVolumes.mockResolvedValue({ volumes: [HOME], unavailable: null });
    getVolumeSizes.mockResolvedValue({ sizes: {}, measured_at: null, error: "Still measuring.", pending: true });
    render(<OrphanVolumesSettings />);
    expect(await screen.findByTestId(`orphan-${HOME.name}`)).toBeInTheDocument();
    expect(await screen.findByText("Still measuring.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Measure again" }));
    await waitFor(() => expect(getVolumeSizes).toHaveBeenLastCalledWith(true));
  });
});
