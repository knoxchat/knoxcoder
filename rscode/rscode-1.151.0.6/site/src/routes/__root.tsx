import { createRootRoute, HeadContent, Outlet, Scripts } from "@tanstack/react-router";

import icon from "../../../port/assets/icon.png";
import { platformOf } from "../platform";

import styles from "../styles.css?url";

export const Route = createRootRoute({
  head: () => ({
    meta: [
      { charSet: "utf-8" },
      { name: "viewport", content: "width=device-width, initial-scale=1" },
      { name: "color-scheme", content: "light dark" },
    ],
    links: [
      { rel: "stylesheet", href: styles },
      { rel: "icon", href: icon },
    ],
    // Vexdock analytics beacon, served first-party by the rscode.app proxy.
    scripts: [{ src: "/_vx/script.js", defer: true }],
  }),
  component: Root,
});

// In the head, so it runs before first paint: the detected platform's button never swaps in late.
const detectPlatform = `document.documentElement.dataset.platform=(${platformOf})(navigator.userAgent,navigator.maxTouchPoints)`;

function Root() {
  return (
    <html
      lang="en"
      data-platform="unknown"
      suppressHydrationWarning
      className="bg-page font-sans text-fg"
    >
      <head>
        <HeadContent />
        <script suppressHydrationWarning dangerouslySetInnerHTML={{ __html: detectPlatform }} />
      </head>
      <body>
        <Outlet />
        <Scripts />
      </body>
    </html>
  );
}
