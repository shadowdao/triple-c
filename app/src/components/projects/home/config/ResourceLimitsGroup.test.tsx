import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";
import ResourceLimitsGroup from "./ResourceLimitsGroup";
import type { Project, ResourceLimitDefaults } from "../../../../lib/types";

const getDefaults = vi.fn<() => Promise<ResourceLimitDefaults>>();
vi.mock("../../../../lib/tauri-commands", () => ({
  getResourceLimitDefaults: () => getDefaults(),
}));

const save = vi.fn().mockResolvedValue(true);

function show(over: Partial<Project> = {}, disabled = false) {
  const project = {
    id: "p1",
    memory_limit: { mode: "default" },
    pids_limit: { mode: "default" },
    ...over,
  } as Project;
  return render(<ResourceLimitsGroup project={project} save={save} disabled={disabled} />);
}

const mode = (name: string) => screen.getByRole("combobox", { name }) as HTMLSelectElement;
const amount = (name: string) => screen.getByRole("textbox", { name }) as HTMLInputElement;

describe("ResourceLimitsGroup", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    getDefaults.mockResolvedValue({ engine_memory_mib: 61872, memory_mib: 30936, pids: 8192 });
  });

  it("shows what the defaults come to on this Docker engine", async () => {
    show();
    expect(await screen.findByText(/30.2 GiB, half of the 60.4 GiB/)).toBeTruthy();
    expect(screen.getByRole("option", { name: "Default (8192)" })).toBeTruthy();
    expect(mode("Memory limit").value).toBe("default");
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("still works when Docker cannot say how much memory it has", async () => {
    getDefaults.mockRejectedValue(new Error("no docker"));
    show();
    await waitFor(() => expect(getDefaults).toHaveBeenCalled());
    fireEvent.change(mode("Memory limit"), { target: { value: "unlimited" } });
    expect(save).toHaveBeenCalledWith({ memory_limit: { mode: "unlimited" } });
  });

  it("keeps default and unlimited apart", async () => {
    show({ pids_limit: { mode: "unlimited" } });
    expect(mode("Process limit").value).toBe("unlimited");
    fireEvent.change(mode("Process limit"), { target: { value: "default" } });
    expect(save).toHaveBeenCalledWith({ pids_limit: { mode: "default" } });
  });

  it("takes memory in GiB, saves it as MiB, and starts from the default", async () => {
    show();
    await screen.findByText(/half of/);
    fireEvent.change(mode("Memory limit"), { target: { value: "custom" } });
    expect(save).not.toHaveBeenCalled();
    const input = amount("Memory limit in GiB");
    expect(input.value).toBe("30.2");
    fireEvent.change(input, { target: { value: "1.5" } });
    fireEvent.blur(input);
    expect(save).toHaveBeenCalledWith({ memory_limit: { mode: "custom", value: 1536 } });
  });

  it("does not save a value that would leave the container unusable", () => {
    show({ memory_limit: { mode: "custom", value: 2048 }, pids_limit: { mode: "custom", value: 1000 } });
    expect(amount("Memory limit in GiB").value).toBe("2");
    for (const [name, bad] of [
      ["Memory limit in GiB", "0.1"],
      ["Memory limit in GiB", ""],
      ["Memory limit in GiB", "lots"],
      ["Process limit count", "10"],
      ["Process limit count", "300.5"],
    ]) {
      fireEvent.change(amount(name), { target: { value: bad } });
      fireEvent.blur(amount(name));
      expect(amount(name).getAttribute("aria-invalid")).toBe("true");
    }
    expect(save).not.toHaveBeenCalled();
    expect(screen.getAllByRole("alert")).toHaveLength(2);
  });

  it("does not save on a blur that changed nothing", () => {
    // 30936 MiB shows as 30.2 GiB, which would come back as another number.
    show({ memory_limit: { mode: "custom", value: 30936 } });
    fireEvent.blur(amount("Memory limit in GiB"));
    expect(save).not.toHaveBeenCalled();
  });

  it("is locked while the container runs", () => {
    show({ memory_limit: { mode: "custom", value: 2048 } }, true);
    expect(mode("Memory limit").disabled).toBe(true);
    expect(amount("Memory limit in GiB").disabled).toBe(true);
  });
});
