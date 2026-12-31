import fs from "node:fs";
import fsp from "node:fs/promises";

import { afterEach, describe, expect, it, vi } from "vitest";

import { renameRetry, renameRetrySync } from "./renameRetry";

const platform = process.platform;
const on = (value: string) => Object.defineProperty(process, "platform", { value });
const eperm = () => Object.assign(new Error("held"), { code: "EPERM" });
afterEach(() => {
  on(platform);
  vi.restoreAllMocks();
});

describe("rename over a file that may be open", () => {
  it("tries again on Windows", async () => {
    on("win32");
    const sync = vi.spyOn(fs, "renameSync").mockImplementationOnce(() => { throw eperm(); }).mockImplementation(() => undefined);
    renameRetrySync("a", "b");
    expect(sync).toHaveBeenCalledTimes(2);
    const later = vi.spyOn(fsp, "rename").mockRejectedValueOnce(eperm()).mockResolvedValue(undefined);
    await renameRetry("a", "b");
    expect(later).toHaveBeenCalledTimes(2);
  });

  it("throws at once for any other failure, and everywhere else", async () => {
    const sync = vi.spyOn(fs, "renameSync").mockImplementation(() => { throw eperm(); });
    on("linux");
    expect(() => renameRetrySync("a", "b")).toThrow("held");
    on("win32");
    sync.mockImplementation(() => { throw Object.assign(new Error("gone"), { code: "ENOENT" }); });
    expect(() => renameRetrySync("a", "b")).toThrow("gone");
    expect(sync).toHaveBeenCalledTimes(2);
  });
});
