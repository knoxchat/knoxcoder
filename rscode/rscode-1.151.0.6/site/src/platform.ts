// Self-contained: __root.tsx inlines this function's source into the page head.
export function platformOf(userAgent: string, touchPoints = 0) {
  if (/Android|Mobile|iPhone|iPad|CrOS/.test(userAgent)) return "unknown";
  if (userAgent.includes("Windows")) return "windows";
  if (userAgent.includes("Linux")) return "linux";
  if (userAgent.includes("Macintosh") && touchPoints < 2) return "macos";
  return "unknown";
}

export type Platform = Exclude<ReturnType<typeof platformOf>, "unknown">;
export type Architecture = "arm64" | "x64";

type Browser = Navigator & {
  userAgentData?: {
    getHighEntropyValues(keys: string[]): Promise<{ architecture?: string; bitness?: string }>;
  };
};

export async function architectureOf(browser: Browser): Promise<Architecture | undefined> {
  const hints = await browser.userAgentData
    ?.getHighEntropyValues(["architecture", "bitness"])
    .catch(() => undefined);
  if (hints?.architecture) {
    if (hints.bitness !== "64") return;
    if (hints.architecture === "arm") return "arm64";
    if (hints.architecture === "x86") return "x64";
    return;
  }
  // Macs report Intel even on Apple Silicon. Reduced Chromium UAs also mask ARM.
  if (/arm64|aarch64/i.test(browser.userAgent)) return "arm64";
  if (
    !/Chrome|Chromium|Macintosh/.test(browser.userAgent) &&
    /x86_64|Win64|x64/.test(browser.userAgent)
  )
    return "x64";
}

export const repo = "https://github.com/rokartur/rscode";
export const latest = `${repo}/releases/latest`;

export async function downloadFor(os: Platform, arch: Architecture) {
  try {
    const response = await fetch("https://api.github.com/repos/rokartur/rscode/releases/latest", {
      signal: AbortSignal.timeout(6000),
    });
    if (!response.ok) return latest;
    const { tag_name: tag, assets } = await response.json();
    if (!/^v\d+\.\d+\.\d+\.\d+$/.test(tag)) return latest;
    const version = tag.slice(1);
    const name = {
      windows: `RSCodeUserSetup-${arch}-${version}.exe`,
      macos: `RSCode-${version}-darwin-${arch}.zip`,
      linux: `RSCode-${version}-linux-${arch}.AppImage`,
    }[os];
    if (assets.some((asset: { name: string }) => asset.name === name)) {
      return `${repo}/releases/download/${tag}/${name}`;
    }
  } catch {
    // The release page also works when GitHub's API is blocked or rate limited.
  }
  return latest;
}
