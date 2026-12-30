import { expect, expectTypeOf, test } from "vitest";

import type { FileRoutesByFullPath } from "./routeTree.gen";
import { origin, pageHead, publicPaths, sitemap } from "./seo";

test("every static route has a canonical sitemap path", () => {
  type StaticRoute = Exclude<keyof FileRoutesByFullPath, "/$" | "/">;
  type CanonicalPath = "/" | `${StaticRoute}/`;
  expectTypeOf<(typeof publicPaths)[number]>().toEqualTypeOf<CanonicalPath>();
});

test("the sitemap lists each canonical page once and includes its images", () => {
  const xml = sitemap();
  const urls = Array.from(xml.matchAll(/<loc>(.*?)<\/loc>/g), (match) => match[1]);
  expect(urls).toEqual(publicPaths.map((path) => origin + path));
  expect(new Set(urls).size).toBe(urls.length);
  for (const path of publicPaths) {
    const { links, meta, scripts } = pageHead(path, "Title", "Description");
    const url = origin + path;
    expect(urls).toContain(url);
    expect(links).toEqual([{ rel: "canonical", href: url }]);
    expect(meta).toContainEqual({ property: "og:url", content: url });
    const page = JSON.parse(scripts[0].children);
    expect(page.url).toBe(url);
    const entry = xml.split(`<loc>${url}</loc>`)[1].split("</url>")[0];
    if (path === "/") {
      for (const image of page.mainEntity.screenshot) {
        expect(entry).toContain(`<image:loc>${image}</image:loc>`);
      }
    } else {
      expect(page.mainEntity).toBeUndefined();
      expect(page.breadcrumb.itemListElement.map((item: { item: string }) => item.item)).toEqual([
        origin + "/",
        url,
      ]);
      expect(entry).toContain(`<image:loc>${page.image}</image:loc>`);
    }
  }
  expect(xml).not.toMatch(/\.(ico|zip|py)</);
});

test("missing pages cannot advertise themselves as canonical pages", () => {
  const { links, meta, scripts } = pageHead("/404", "Missing", "Description");
  expect(meta).toContainEqual({ name: "robots", content: "noindex" });
  expect(meta.some((tag) => "property" in tag && tag.property === "og:url")).toBe(false);
  expect(links).toEqual([]);
  expect(scripts).toEqual([]);
});
