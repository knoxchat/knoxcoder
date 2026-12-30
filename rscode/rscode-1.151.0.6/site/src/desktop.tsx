import { useEffect, useRef, useState } from "react";

import { Icon } from "./icon";
import wallpaperDark from "./images/wallpaper-dark.webp";
import wallpaperLight from "./images/wallpaper-light.webp";
import { screenshots } from "./seo";

const [screenshot, screenshotLight] = screenshots;

// RSCode 1.151.0.5 release notes, opening the VS Code 1.151.0 source, median of 5 runs.
const benchmark = [
  {
    name: "Ready (CPU settled)",
    rows: [
      ["RSCode", 2.46, "2.46 s"],
      ["VS Code", 14.4, "14.40 s"],
      ["Zed", 4.57, "4.57 s"],
    ],
  },
  {
    name: "Peak memory",
    rows: [
      ["RSCode", 240, "240 MiB"],
      ["VS Code", 1210, "1210 MiB"],
      ["Zed", 200, "200 MiB"],
    ],
  },
] as const;

export function Desktop() {
  const clock = useClock();
  return (
    <figure className="group relative mt-[38px] aspect-square w-full max-w-[976px] overflow-hidden rounded-[17px] border border-line sm:aspect-[1.42]">
      <picture>
        <source srcSet={wallpaperDark} media="(prefers-color-scheme: dark)" />
        <img
          src={wallpaperLight}
          alt=""
          width="2000"
          height="1379"
          className="absolute inset-0 size-full object-cover motion-safe:animate-wallpaper"
        />
      </picture>
      <div
        aria-hidden
        className="absolute inset-x-0 top-0 flex h-7 items-center justify-between bg-bar px-3 text-[13px] text-bar-fg backdrop-blur-xl backdrop-saturate-150"
      >
        <div className="flex gap-[17px]">
          <b>RSCode</b>
          {["File", "Edit", "Selection", "View", "Go", "Run", "Terminal", "Window", "Help"].map(
            (menu) => (
              <span
                key={menu}
                className="-mx-1.5 rounded-[5px] px-1.5 transition-colors duration-100 hover:bg-bar-fg/10 max-sm:hidden"
              >
                {menu}
              </span>
            ),
          )}
        </div>
        <span className="tabular-nums">{clock}</span>
      </div>
      {/* No transform on the window at rest: a half-pixel translate blurs the screenshot in Chrome. */}
      <picture className="absolute inset-x-0 top-[46px] mx-auto w-[92%] drop-shadow-[0_22px_40px_rgb(0_0_0/0.28)] transition-[filter] duration-500 ease-out-expo group-hover:drop-shadow-[0_30px_60px_rgb(0_0_0/0.36)] sm:w-[74%]">
        <source srcSet={screenshotLight} media="(prefers-color-scheme: light)" />
        <img
          src={screenshot}
          alt="RSCode with the VS Code source open"
          width="1600"
          height="1200"
          className="block w-full motion-safe:animate-window motion-reduce:animate-fade"
        />
      </picture>
      <Benchmark />
    </figure>
  );
}

// The prerendered page has no visitor clock: it shows Apple's 9:41 until hydration.
function useClock() {
  const [clock, setClock] = useState("Mon 9:41 AM");
  useEffect(() => {
    const tick = () => {
      const now = new Date();
      const day = now.toLocaleDateString("en-US", { weekday: "short" });
      const time = now.toLocaleTimeString("en-US", { hour: "numeric", minute: "2-digit" });
      setClock(`${day} ${time}`);
    };
    tick();
    const timer = setInterval(tick, 15_000);
    return () => clearInterval(timer);
  }, []);
  return clock;
}
// Every bar grows at the same speed, so the shorter time or memory finishes first.
const barSeconds = 1.4;

function Benchmark() {
  const panel = useRef<HTMLElement>(null);
  const [run, setRun] = useState(0);

  useEffect(() => {
    const observer = new IntersectionObserver(
      ([entry]) => {
        if (!entry.isIntersecting) return;
        setRun(1);
        observer.disconnect();
      },
      { threshold: 0.6 },
    );
    observer.observe(panel.current!);
    return () => observer.disconnect();
  }, []);

  return (
    <figcaption
      ref={panel}
      className={`absolute right-[26px] bottom-[26px] w-[300px] overflow-hidden rounded-[14px] border-[0.5px] border-panel-line bg-panel text-[13px] text-panel-fg shadow-[0_20px_50px_rgb(0_0_0/0.22),0_2px_6px_rgb(0_0_0/0.08)] backdrop-blur-2xl backdrop-saturate-[1.8] max-sm:hidden ${run ? "motion-safe:animate-panel" : ""}`}
    >
      <p className="px-[15px] pt-[13px] text-[15px] font-semibold">Opening the VS Code source</p>
      <p className="px-[15px] text-[11.5px] text-panel-muted">VS Code 1.151.0, median of 5 runs</p>
      <div key={run}>
        {benchmark.map((metric) => (
          <dl key={metric.name} className="px-[15px] pt-[6px] pb-2">
            <dt className="mb-[5px] text-[11.5px] text-panel-muted">{metric.name}</dt>
            {metric.rows.map(([editor, value, label]) => {
              const share = value / metric.rows[1][1];
              const seconds = `${share * barSeconds}s`;
              return (
                <dd key={editor} className="flex items-center gap-2 text-xs/normal tabular-nums">
                  <span className="w-16 flex-none">{editor}</span>
                  <i
                    className={`block h-1.5 origin-left rounded-[3px] ${editor === "RSCode" ? "bg-accent" : "bg-panel-muted/45"} ${run ? "motion-safe:animate-bar" : ""}`}
                    style={{ width: share * 130, animationDuration: seconds }}
                  />
                  <b
                    className={`ml-auto font-medium whitespace-nowrap ${run ? "motion-safe:animate-score" : ""}`}
                    style={{ animationDelay: `${0.35 + share * barSeconds}s` }}
                  >
                    {label}
                  </b>
                </dd>
              );
            })}
          </dl>
        ))}
      </div>
      <p className="flex justify-between border-t-[0.5px] border-panel-line px-[15px] py-2 text-panel-muted">
        <a
          href="https://github.com/rokartur/rscode/releases/tag/v1.151.0.5"
          className="transition-colors duration-150 hover:text-panel-fg"
        >
          How it was measured
        </a>
        <button
          type="button"
          onClick={() => setRun(run + 1)}
          className="group/replay flex cursor-pointer items-center gap-1.5 transition-[color,scale] duration-150 hover:text-panel-fg active:scale-95"
        >
          <Icon
            name="refresh"
            className="size-3.5 transition-transform duration-500 ease-out-expo group-hover/replay:-rotate-180 group-active/replay:-rotate-360"
          />
          Replay
        </button>
      </p>
    </figcaption>
  );
}
