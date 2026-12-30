import { createFileRoute } from "@tanstack/react-router";

import mark from "../../../port/assets/icon.png";
import { archive, collections, downloadUrl } from "../branding";
import { Footer } from "../footer";
import { Icon } from "../icon";
import { pageHead } from "../seo";

export const Route = createFileRoute("/branding")({
  head: () =>
    pageHead(
      "/branding/",
      "RSCode Branding Assets, Icons and Screenshots",
      "Download the RSCode app icon, 4K wallpaper, screenshots, banners, installer artwork and project charts individually or in one ZIP file.",
    ),
  component: Branding,
});

function Branding() {
  return (
    <div className="mx-auto max-w-[1148px] px-5 pt-8 pb-20 [--indent:0px] sm:px-6 sm:pt-10 sm:pb-28 sm:[--indent:42px]">
      <header className="mx-(--indent)">
        <a href="/" className="inline-flex items-center gap-2 text-sm font-medium hover:underline">
          <img src={mark} width="28" height="28" alt="" /> RSCode
        </a>
        <div className="mt-7 flex flex-wrap items-center justify-between gap-5">
          <h1 className="text-[32px]/tight font-medium tracking-tight">Branding</h1>
          <a
            href={downloadUrl(archive)}
            download
            className="group/download inline-flex h-10 items-center gap-2 rounded-xl bg-primary px-4 text-[15px] font-medium text-on-primary transition-opacity hover:opacity-90"
          >
            <Icon name="download" className="size-4" /> Download All (ZIP)
          </a>
        </div>
      </header>
      <main className="mx-(--indent)">
        {collections.map(({ title, items }) => (
          <section key={title} className="mt-12">
            <h2 className="mb-4 text-[22px]/tight font-medium tracking-tight">{title}</h2>
            <div
              className={
                items.length === 3 ? "grid gap-6 sm:grid-cols-3" : "grid gap-6 sm:grid-cols-2"
              }
            >
              {items.map(({ name, files }) => (
                <article key={name}>
                  <a
                    href={downloadUrl(files[0][0])}
                    aria-label={`View ${name}`}
                    className="flex aspect-video items-center justify-center overflow-hidden rounded-2xl bg-fg/5 ring-1 ring-line ring-inset"
                  >
                    <img
                      src={downloadUrl(files[0][0])}
                      alt={name}
                      loading="lazy"
                      className="size-full object-contain"
                    />
                  </a>
                  <h3 className="mt-3 text-[15px] font-medium">{name}</h3>
                  <div className="mt-1 flex flex-wrap gap-x-4">
                    {files.map(([source, size]) => {
                      const format = source.split(".").pop()?.toUpperCase();
                      return (
                        <a
                          key={source}
                          href={downloadUrl(source)}
                          download
                          aria-label={`Download ${name}, ${size} ${format}`}
                          className="group/download inline-flex min-h-8 items-center gap-1.5 text-[13px] text-panel-muted hover:text-fg hover:underline"
                        >
                          <Icon name="download" className="size-4" /> {size} · {format}
                        </a>
                      );
                    })}
                  </div>
                </article>
              ))}
            </div>
          </section>
        ))}
      </main>
      <Footer />
    </div>
  );
}
