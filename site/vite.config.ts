import { copyFileSync, mkdirSync, writeFileSync } from "node:fs";

import tailwindcss from "@tailwindcss/vite";
import { tanstackStart } from "@tanstack/react-start/plugin/vite";
import viteReact from "@vitejs/plugin-react";
import { defineConfig } from "vite";

import { brandingFiles } from "./branding-files.ts";
import { origin, publicPaths, sitemap } from "./src/seo.ts";

const publicDir = brandingFiles();
copyFileSync("install.py", `${publicDir}/install`);
copyFileSync("install.py", `${publicDir}/install.py`);
copyFileSync("../funding.json", `${publicDir}/funding.json`);
writeFileSync(
  `${publicDir}/robots.txt`,
  `User-agent: *\nAllow: /\nSitemap: ${origin}/sitemap.xml\n`,
);
writeFileSync(`${publicDir}/sitemap.xml`, sitemap());
// FLOSS/Fund proves the manifest on GitHub and the one on rscode.app belong to rscode.app (funding.json, projects[].webpageUrl.wellKnown).
mkdirSync(`${publicDir}/.well-known`, { recursive: true });
writeFileSync(
  `${publicDir}/.well-known/funding-manifest-urls`,
  "https://rscode.app/funding.json\nhttps://github.com/rokartur/rscode/blob/main/funding.json\n",
);
export default defineConfig({
  publicDir,
  plugins: [
    tailwindcss(),
    tanstackStart({
      pages: [...publicPaths, "/404/"].map((path) => ({ path })),
      prerender: { enabled: true, crawlLinks: false, failOnError: true },
    }),
    viteReact(),
  ],
  // Shared assets live one level above the Vite root.
  server: { fs: { allow: [".."] } },
  environments: {
    client: { build: { outDir: "out" } },
    ssr: { build: { outDir: ".tanstack/server" } },
  },
});
