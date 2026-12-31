import { createFileRoute } from "@tanstack/react-router";

import mark from "../../../port/assets/icon.png";
import { Footer } from "../footer";
import { repo } from "../platform";
import { pageHead } from "../seo";

export const Route = createFileRoute("/sponsors")({
  head: () =>
    pageHead(
      "/sponsors/",
      "Sponsor RSCode",
      "Support extension compatibility, performance testing and releases for macOS, Linux and Windows. Explore individual and company sponsorships on GitHub.",
    ),
  component: Sponsors,
});

const sponsors = "https://github.com/sponsors/rokartur";
const tiers = [
  ["Individual", "Help test and package each release.", 10, 186546],
  ["Team", "Your team’s name and website in the project README.", 100, 700038],
  ["Company", "Your linked logo in the project README.", 500, 700039],
] as const;

function Sponsors() {
  return (
    <div className="mx-auto max-w-[820px] px-5 pt-8 pb-20 [--indent:0px] sm:px-6 sm:pt-10 sm:pb-28">
      <header className="flex items-center justify-between text-sm">
        <a href="/" className="inline-flex items-center gap-2 font-medium hover:underline">
          <img src={mark} width="32" height="32" alt="" /> RSCode
        </a>
        <a href="/" className="underline underline-offset-4">
          Back to RSCode ↗
        </a>
      </header>
      <main className="text-[15px] tracking-[-0.012em]">
        <h1 className="mt-9 mb-3.5 text-[32px]/[1.1] font-medium tracking-[-0.05em] sm:text-[44px]">
          Sponsor RSCode
        </h1>
        <p className="max-w-[570px] text-fg/75">
          Help keep your VS Code extensions working in a native Rust editor. Sponsorship funds
          compatibility tests, performance checks and releases for macOS, Linux and Windows.
        </p>
        <div className="mt-6 flex flex-wrap items-center gap-5 text-sm font-medium">
          <a
            href={sponsors}
            className="rounded-xl bg-primary px-4 py-3 text-on-primary transition-opacity hover:opacity-90"
          >
            Sponsor on GitHub ↗
          </a>
          <a href="https://linkedin.com/in/rokartur/en" className="underline underline-offset-4">
            Discuss a company sponsorship ↗
          </a>
        </div>
        <h2 className="mt-9 mb-3.5 text-[22px]/tight font-medium tracking-tight">
          Monthly Sponsorships
        </h2>
        <ul>
          {tiers.map(([name, description, amount, tierId]) => (
            <li
              key={name}
              className="grid grid-cols-[1fr_auto] items-center gap-x-3 gap-y-1 border-t border-line py-4 sm:grid-cols-[110px_1fr_auto]"
            >
              <span className="font-medium">{name}</span>
              <p className="col-span-2 row-start-2 text-[13px] text-fg/75 sm:col-span-1 sm:row-start-auto">
                {description}
              </p>
              <a
                href={`${sponsors}/sponsorships?tier_id=${tierId}`}
                className="font-medium underline-offset-4 hover:underline"
              >
                <span className="sr-only">{name} sponsorship on GitHub, </span>${amount}{" "}
                <span className="text-[13px] font-normal text-fg/75">/ month</span> ↗
              </a>
            </li>
          ))}
        </ul>
        <h2 className="mt-8 mb-3.5 text-[22px]/tight font-medium tracking-tight">
          Who Will See Your Company?
        </h2>
        <p className="max-w-[570px] text-fg/75">
          RSCode has over{" "}
          <a className="font-medium underline underline-offset-4" href={repo}>
            14,000 stars
          </a>{" "}
          on GitHub. Developers downloaded packages for{" "}
          <a className="underline underline-offset-4" href={`${repo}/releases/tag/v1.151.0.4`}>
            version 1.151.0.4
          </a>{" "}
          more than <strong className="font-medium">27,000 times</strong>, including updates.
        </p>
      </main>
      <Footer />
    </div>
  );
}
