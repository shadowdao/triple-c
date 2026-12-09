import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen } from "@testing-library/react";
import SttSettings from "./SttSettings";
import type { AppSettings, SttStatus } from "../../lib/types";

const getSttStatus = vi.fn();

vi.mock("../../lib/tauri-commands", () => ({
  getSttStatus: () => getSttStatus(),
  startStt: vi.fn(),
  stopStt: vi.fn(),
  pullSttImage: vi.fn(),
  buildSttImage: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => vi.fn()) }));

const appSettings = {
  stt: { enabled: true, model: "tiny", port: 9876, language: null },
} as unknown as AppSettings;
vi.mock("../../hooks/useSettings", () => ({
  useSettings: () => ({ appSettings, saveSettings: vi.fn() }),
}));

const status = (over: Partial<SttStatus> = {}): SttStatus => ({
  container_exists: true,
  running: true,
  port: 9876,
  model: "tiny",
  image_exists: true,
  ...over,
});

describe("SttSettings", () => {
  beforeEach(() => vi.clearAllMocks());

  it("shows a running container and its Stop button even with no current image", async () => {
    // A container on a legacy `triple-c-stt:latest` build: the app no longer
    // counts that image, but the container still runs and must be stoppable.
    getSttStatus.mockResolvedValue(status({ image_exists: false }));
    render(<SttSettings />);
    expect(await screen.findByText("Running (port 9876, model: tiny)")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Stop" })).toBeInTheDocument();
  });

  it("offers Start for a stopped container with no current image", async () => {
    getSttStatus.mockResolvedValue(status({ running: false, image_exists: false }));
    render(<SttSettings />);
    expect(await screen.findByText("Stopped")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Start" })).toBeInTheDocument();
  });

  it("reports a failed image lookup as unknown, not as no image", async () => {
    getSttStatus.mockResolvedValue(
      status({ container_exists: false, running: false, image_exists: null }),
    );
    render(<SttSettings />);
    expect(await screen.findByText("Image status unknown")).toBeInTheDocument();
    // Start stays available: the backend decides, and says why if it can't.
    expect(screen.getByRole("button", { name: "Start" })).toBeInTheDocument();
  });

  it("says No image and offers no Start with neither an image nor a container", async () => {
    getSttStatus.mockResolvedValue(
      status({ container_exists: false, running: false, image_exists: false }),
    );
    render(<SttSettings />);
    expect(await screen.findByText("No image")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Start" })).toBeNull();
  });
});
