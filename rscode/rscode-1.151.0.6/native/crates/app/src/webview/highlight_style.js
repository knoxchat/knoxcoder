// Gives every CSS custom highlight an extension frame registers a `::highlight()` rule that matches each element and
// sets nothing the page can see. To paint a text box, WebKit resolves the style of every registered name, ranges or not
// (`MarkedText::collectForHighlights`), up the ancestor chain. It keeps a style it found with the element's own, but not
// that there was none, so without a matching rule each paint runs the page's selectors again, `:has()` included. The
// Claude Code chat leaves its menu's highlight registered after the menu closes, with rules for the menu only, and each
// paint of a long conversation then took hundreds of milliseconds (rscode#1619). Chromium resolves these styles with the element's.
// Runs in the top frame before index.html's script and puts itself at the head of each document `toContentHtml` parses,
// as edit_context.js does. WebKit only: WebView2 has nothing to work around.
(() => {
  if (!navigator.vendor.startsWith('Apple')) {
    return;
  }
  const install = () => {
    if (!window.CSS?.highlights) {
      return;
    }
    const names = new Set();
    const sheet = new CSSStyleSheet();
    const set = HighlightRegistry.prototype.set;
    HighlightRegistry.prototype.set = function (name, highlight) {
      set.call(this, name, highlight);
      const key = String(name);
      if (!names.has(key)) {
        try {
          sheet.insertRule(`::highlight(${CSS.escape(key)}) { --rscode-highlight: 0; }`);
          names.add(key);
        } catch {
          // The registry takes '', which no selector can name: it stays registered, without a rule.
        }
      }
      if (!document.adoptedStyleSheets.includes(sheet)) {
        document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
      }
      return this;
    };
  };
  const parseFromString = DOMParser.prototype.parseFromString;
  DOMParser.prototype.parseFromString = function (text, type) {
    const parsed = parseFromString.call(this, text, type);
    if (type === 'text/html') {
      const script = parsed.createElement('script');
      script.textContent = `(${install})();`;
      parsed.head.prepend(script);
    }
    return parsed;
  };
})();
