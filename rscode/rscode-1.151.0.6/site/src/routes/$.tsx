import { createFileRoute } from "@tanstack/react-router";
import { useEffect, useRef, useState } from "react";

import mark from "../../../port/assets/icon.png";
import { pageHead } from "../seo";

import "../missing.css";

export const Route = createFileRoute("/$")({
  head: () =>
    pageHead(
      "/404",
      "Page Not Found · RSCode",
      "This page could not be found. Visit the RSCode home page or download branding assets.",
    ),
  component: Missing,
});

const clues = [
  "error[E0404]  page not found",
  "info  you found the zero",
  "hint  one more tap",
  "unlocked  incognito mode",
];

function Missing() {
  const [level, setLevel] = useState(0);
  const [orbit, setOrbit] = useState(false);
  const face = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)");
    const follow = (event: PointerEvent) => {
      if (reduced.matches || event.pointerType !== "mouse") return;
      const style = face.current?.style;
      style?.setProperty("--look-x", `${(event.clientX / window.innerWidth - 0.5) * 28}%`);
      style?.setProperty("--look-y", `${(event.clientY / window.innerHeight - 0.5) * 22}%`);
    };
    let typed = "";
    const key = (event: KeyboardEvent) => {
      if (event.altKey || event.metaKey || event.ctrlKey || event.repeat) return;
      if (event.key === "Escape") {
        setLevel(0);
        setOrbit(false);
        typed = "";
      } else if (event.key.length === 1) {
        typed = (typed + event.key.toLowerCase()).slice(-4);
        if (typed === "rust") setOrbit((active) => !active);
      }
    };
    window.addEventListener("pointermove", follow);
    window.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("pointermove", follow);
      window.removeEventListener("keydown", key);
    };
  }, []);

  return (
    <main className="missing" data-orbit={orbit}>
      <a href="/" className="inline-flex items-center gap-2 text-sm font-medium hover:underline">
        <img src={mark} width="28" height="28" alt="" /> RSCode
      </a>
      <div className="my-auto flex flex-col items-center py-10">
        <div className="missing-code">
          <span aria-hidden>4</span>
          <button
            ref={face}
            type="button"
            aria-label="Poke the zero"
            title="Poke the zero"
            onClick={() => setLevel((value) => (value + 1) % clues.length)}
          >
            <span className="missing-body" key={level}>
              <span className="missing-eyes" data-shades={level === 3} />
            </span>
          </button>
          <span aria-hidden>4</span>
        </div>
        <h1 className="mt-9 text-[26px]/tight font-medium tracking-tight">
          <span className="sr-only">404 · </span>Page Not Found
        </h1>
        <p aria-live="polite" className="mt-3 font-mono text-[13px] whitespace-pre text-fg/70">
          {orbit ? "cargo run  --release  🚀" : clues[level]}
          <span className="missing-caret" />
        </p>
        <div className="mt-8 flex flex-wrap justify-center gap-3 text-[15px] font-medium">
          <a className="rounded-xl bg-primary px-5 py-3 text-on-primary hover:opacity-90" href="/">
            Back to RSCode
          </a>
          <a
            className="rounded-xl px-5 py-3 ring-1 ring-fg/15 ring-inset hover:bg-hover"
            href="/branding/"
          >
            Branding
          </a>
        </div>
      </div>
      <button
        className="group py-3 font-mono text-xs text-fg/65 hover:text-fg"
        type="button"
        onClick={() => setOrbit(!orbit)}
        aria-pressed={orbit}
      >
        {orbit ? (
          "esc to reset"
        ) : (
          <>
            built with{" "}
            <span className="underline decoration-dotted underline-offset-4 group-hover:decoration-solid">
              rust
            </span>
          </>
        )}
      </button>
    </main>
  );
}
