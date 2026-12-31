import { afterEach, expect, test, vi } from "vitest";

import { architectureOf, downloadFor, latest, platformOf, repo } from "./platform";

test("platformOf names the desktop platform a download exists for", () => {
  expect(platformOf("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")).toBe(
    "windows",
  );
  expect(platformOf("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36")).toBe("linux");
  expect(platformOf("Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:140.0) Gecko/20100101")).toBe(
    "linux",
  );
  expect(platformOf("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15")).toBe(
    "macos",
  );
});

test("platformOf does not recommend a desktop build on mobile", () => {
  expect(platformOf("Mozilla/5.0 (Linux; Android 16; Pixel 9) AppleWebKit/537.36")).toBe("unknown");
  expect(platformOf("Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X)")).toBe("unknown");
});

test("desktop-mode iPad and unknown clients have no preferred download", () => {
  expect(platformOf("Macintosh; Intel Mac OS X", 5)).toBe("unknown");
  expect(platformOf("")).toBe("unknown");
});

test("CPU hints override masked Intel and x64 user agents", async () => {
  const userAgent = "Macintosh; Intel Mac OS X";
  expect(await architectureOf({ userAgent } as Navigator)).toBeUndefined();
  for (const [architecture, bitness, expected] of [
    ["arm", "64", "arm64"],
    ["x86", "64", "x64"],
    ["x86", "32", undefined],
  ]) {
    expect(
      await architectureOf({
        userAgent,
        userAgentData: { getHighEntropyValues: async () => ({ architecture, bitness }) },
      } as unknown as Navigator),
    ).toBe(expected);
  }
  expect(await architectureOf({ userAgent: "Linux aarch64" } as Navigator)).toBe("arm64");
  expect(await architectureOf({ userAgent: "Linux x86_64 Firefox" } as Navigator)).toBe("x64");
});

afterEach(() => {
  vi.unstubAllGlobals();
});

test("selects only the requested package from the stable release", async () => {
  const names = [
    "RSCode-1.151.0.3-linux-x64.AppImage.zsync",
    "RSCode-1.151.0.3-linux-x64.AppImage",
    "RSCode-1.151.0.3-darwin-arm64.zip",
    "RSCodeUserSetup-x64-1.151.0.3.exe",
  ];
  vi.stubGlobal("fetch", async () =>
    Response.json({ tag_name: "v1.151.0.3", assets: names.map((name) => ({ name })) }),
  );
  const base = repo + "/releases/download/v1.151.0.3/";
  expect(await downloadFor("linux", "x64")).toBe(base + names[1]);
  expect(await downloadFor("macos", "arm64")).toBe(base + names[2]);
  expect(await downloadFor("windows", "x64")).toBe(base + names[3]);
  expect(await downloadFor("windows", "arm64")).toBe(latest);
});

test("API failures leave the release page available", async () => {
  vi.stubGlobal(
    "fetch",
    vi
      .fn()
      .mockRejectedValueOnce(new Error())
      .mockResolvedValueOnce(new Response(null, { status: 403 })),
  );
  expect(await downloadFor("linux", "arm64")).toBe(latest);
  expect(await downloadFor("windows", "x64")).toBe(latest);
});
