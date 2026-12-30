import { collections, downloadUrl } from "./branding.ts";

export const origin = "https://rscode.app";
export const publicPaths = ["/", "/branding/", "/sponsors/"] as const;

export const screenshots = [downloadUrl("screenshot.png"), downloadUrl("screenshot-light.png")];

export function sitemap() {
  const images = {
    "/": screenshots,
    "/sponsors/": [downloadUrl("social-preview.png")],
    "/branding/": collections.flatMap(({ items }) =>
      items.flatMap(({ files }) =>
        files.filter(([file]) => !file.endsWith(".ico")).map(([file]) => downloadUrl(file)),
      ),
    ),
  };
  const entries = publicPaths.map((path) => {
    const locations = images[path].map(
      (image) =>
        `    <image:image><image:loc>${origin}${encodeURI(image).replaceAll("&", "&amp;")}</image:loc></image:image>`,
    );
    return `  <url>
    <loc>${origin}${path}</loc>
${locations.join("\n")}
  </url>`;
  });
  return `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:image="http://www.google.com/schemas/sitemap-image/1.1">
${entries.join("\n")}
</urlset>
`;
}

export function pageHead(
  path: (typeof publicPaths)[number] | "/404",
  title: string,
  description: string,
) {
  const basic = [{ title }, { name: "description", content: description }];
  if (path === "/404") {
    return {
      meta: [...basic, { name: "robots", content: "noindex" }],
      links: [],
      scripts: [],
    };
  }
  const branding = path === "/branding/";
  const url = origin + path;
  const image = origin + downloadUrl(branding ? "readme-editor.png" : "social-preview.png");
  const website = {
    "@type": "WebSite",
    "@id": origin + "/#website",
    name: "RSCode",
    url: origin + "/",
  };
  const alt = branding
    ? "RSCode editing Rust source code"
    : "RSCode logo and the words Visual Studio Code, rebuilt in Rust";
  return {
    meta: [
      ...basic,
      { name: "robots", content: "index, follow, max-image-preview:large" },
      { property: "og:type", content: "website" },
      { property: "og:site_name", content: "RSCode" },
      { property: "og:locale", content: "en_US" },
      { property: "og:title", content: title },
      { property: "og:description", content: description },
      { property: "og:url", content: url },
      { property: "og:image", content: image },
      { property: "og:image:type", content: "image/png" },
      { property: "og:image:width", content: branding ? "2368" : "1280" },
      { property: "og:image:height", content: branding ? "1480" : "640" },
      { property: "og:image:alt", content: alt },
      { name: "twitter:card", content: "summary_large_image" },
      { name: "twitter:title", content: title },
      { name: "twitter:description", content: description },
      { name: "twitter:image", content: image },
      { name: "twitter:image:alt", content: alt },
    ],
    links: [{ rel: "canonical", href: url }],
    scripts: [
      {
        type: "application/ld+json",
        children: JSON.stringify({
          "@context": "https://schema.org",
          "@type": branding ? "CollectionPage" : "WebPage",
          name: title,
          description,
          url,
          image,
          inLanguage: "en",
          isPartOf: website,
          ...(path !== "/" && {
            breadcrumb: {
              "@type": "BreadcrumbList",
              itemListElement: [
                { "@type": "ListItem", position: 1, name: "RSCode", item: website.url },
                {
                  "@type": "ListItem",
                  position: 2,
                  name: branding ? "Branding" : "Sponsor RSCode",
                  item: url,
                },
              ],
            },
          }),
          ...(path === "/" && {
            mainEntity: {
              "@type": "SoftwareApplication",
              name: "RSCode",
              url,
              image,
              description,
              isAccessibleForFree: true,
              screenshot: screenshots.map((path) => origin + path),
              applicationCategory: "DeveloperApplication",
              operatingSystem: ["macOS", "Linux", "Windows"],
              downloadUrl: "https://github.com/rokartur/rscode/releases/latest",
              offers: { "@type": "Offer", price: 0, priceCurrency: "USD" },
            },
          }),
        }),
      },
    ],
  };
}
