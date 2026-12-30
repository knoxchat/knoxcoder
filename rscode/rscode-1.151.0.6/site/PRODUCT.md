# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Stack

TanStack Start, React, Tailwind, Vite, Bun (the owner's answer). The site lives in `site/` of the RSCode repository and has no other frontend to share code with.

## Users

Two audiences, both confirmed by the owner. First, a VS Code user who finds VS Code heavy: slow to settle, hungry for memory. They want the same editor, extensions and keybindings without the weight, and their job on the site is to download RSCode for macOS, Windows or Linux. Second, a Rust or GPUI developer who wants to see how the port is built: their job is to reach the repository, read the code and star it.

## Product Purpose

RSCode is VS Code 1.151.0 rebuilt as a native app in Rust on GPUI. The workbench, editor and services are Rust; extensions run unchanged in VS Code's own extension host, on Bun. It keeps VS Code's look, keyboard, mouse, settings and extension API, checked part by part against the upstream source. The site succeeds when a visitor downloads a release or opens the repository.

## Positioning

RSCode reached the ready state before VS Code and Zed in the 1.151.0.4 benchmark. Its peak memory footprint was about one fifth of VS Code’s and higher than Zed’s. The repository holds the port and reads a separate checkout of the VS Code release tag.

## Operating Context

Visitors arrive from GitHub, Hacker News or a shared link, on a desktop or laptop, often with VS Code or Zed open next to the browser. They compare numbers against what they run today and check the method before they trust them.

## Capabilities and Constraints

- The latest release includes macOS, Linux and Windows on x64 and arm64. Windows offers a per-user installer and a portable zip. See `README.md` for packaging and system requirements.
- Extensions come from Open VSX; more VS Code galleries can be added as stores.
- Left out on purpose: AI features, Microsoft services, telemetry, remote and tunnels.
- 7309 of 7866 detected UI sites check the display language pack.
- Use `README.md` for coverage and the release notes for benchmark figures.
- Required legal line: "Not affiliated with Microsoft. Visual Studio Code is a trademark of Microsoft."
- The official site is https://rscode.app.

## Brand Commitments

Name: RSCode. Tagline in the README: "Visual Studio Code, rebuilt in Rust". App icon: `port/assets/icon.png`. Voice in the README: plain statements, exact numbers, no superlatives. License: Apache-2.0, the port by Artur Rok, derived from VS Code by Microsoft (MIT).

## Evidence on Hand

- The page follows poo's landing page (the owner's choice): the icon, the tagline with a summary, the downloads, the screenshot on a Mac desktop with a benchmark panel (ready and peak memory), and three paragraphs from the README; the rest of the evidence below lives in the README.
- The benchmark in the [RSCode 1.151.0.4 release notes](https://github.com/rokartur/rscode/releases/tag/v1.151.0.4) compares RSCode, VS Code 1.151.0 and Zed 1.33.0 opening the VS Code 1.151.0 source tree. It reports the median of five runs.
- Coverage: 419 of 442 covered parts match upstream 1:1, 156 left out on purpose, in `README.md` under "Coverage".
- The [cost chart](../README.md#cost) shows estimated token costs by model.
- Screenshot of the app: `port/assets/screenshot.png` (Dark 2026) and `port/assets/screenshot-light.png` (Light 2026), 1600 x 1200, taken together with `port/tools/ui/ui-pair` (`ONLY=port`, the VS Code 1.150.0 source open on `src/vs/editor/common/core/range.ts`).
- No testimonials, user counts or press exist. None may be invented.

## Product Principles

1. A number names its method: every figure links to how it was measured.
2. The same VS Code: nothing to relearn, nothing to reconfigure.
3. Speed and memory are the product.
4. Left out is stated, not hidden.

## Accessibility & Inclusion

No standard set by the owner. The site targets WCAG 2.2 AA and honors `prefers-reduced-motion`.
