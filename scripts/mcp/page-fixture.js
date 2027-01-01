import { afterEach } from "bun:test";
import { Window } from "happy-dom";

const source = await Bun.file(
  new URL("../../src/app/mcppage.js", import.meta.url),
).text();
const load = new Function(
  "window",
  "document",
  "NodeFilter",
  "MutationObserver",
  "performance",
  "return (" + source + ")",
);

// Cada archivo registra su propia limpieza, incluso si Bun los ejecuta en el mismo proceso.
export function setupPage() {
  let window;
  afterEach(async () => {
    await window?.happyDOM.close();
    window = undefined;
  });
  return function page(html) {
    window = new Window({
      settings: {
        disableJavaScriptEvaluation: true,
        disableJavaScriptFileLoading: true,
        disableCSSFileLoading: true,
      },
    });
    const { document, NodeFilter, MutationObserver, performance } = window;
    document.body.innerHTML = html;
    const m = load(window, document, NodeFilter, MutationObserver, performance);
    return {
      window,
      m,
      document,
      snapshot: (options = {}) => m.snapshot(options).text,
    };
  };
}
