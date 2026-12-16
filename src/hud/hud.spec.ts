import assert from "node:assert/strict";
import type { ViteDevServer } from "vite";

class Element {
  private classes = new Set<string>();
  classList = {
    add: (...names: string[]) => names.forEach((name) => this.classes.add(name)),
    remove: (...names: string[]) => names.forEach((name) => this.classes.delete(name)),
    contains: (name: string) => this.classes.has(name),
    toggle: (name: string, value: boolean) => value ? this.classes.add(name) : this.classes.delete(name),
  };
  style = { setProperty() {} };
  children: Element[] = [];
  childElementCount = 1;
  offsetWidth = 100;
  offsetHeight = 32;
  scrollHeight = 16;
  hidden = false;
  textContent = "";
  setAttribute() {}
  querySelector() { return null; }
  querySelectorAll() { return []; }
  appendChild() {}
  replaceChildren(...children: (string | Element)[]) {
    this.textContent = children.map((child) => typeof child === "string" ? child : child.textContent).join("");
  }
}

export async function aNewHudPresentationDoesNotInheritDispatchNotices(server: ViteDevServer) {
  const body = new Element();
  const elements = new Map<string, Element>();
  const get = (id: string) => {
    if (!elements.has(id)) elements.set(id, new Element());
    return elements.get(id)!;
  };
  const callbacks: ((event: { payload: unknown }) => void)[] = [];
  const registered = new Map<string, number>();
  let markReady!: () => void;
  const ready = new Promise<void>((resolve) => { markReady = resolve; });
  const mocks = {
    document: {
      body, hidden: true, documentElement: { lang: "" },
      getElementById: get, querySelector: get, createElement: () => new Element(),
      addEventListener() {},
    },
    window: {
      matchMedia: () => ({ matches: true, addEventListener() {} }),
      screen: { width: 1000 }, innerWidth: 450,
      addEventListener() {}, clearTimeout() {}, setTimeout: () => 1,
      __TAURI_INTERNALS__: {
        transformCallback: (callback: typeof callbacks[number]) => callbacks.push(callback) - 1,
        invoke: async (method: string, args: { event: string; handler: number }) => {
          if (method === "plugin:event|listen") {
            registered.set(args.event, args.handler);
            return args.handler;
          }
          if (method === "hud_ready") markReady();
          return method === "get_resolved_ui_locale" ? "en-US" : {};
        },
      },
    },
    getComputedStyle: () => ({ gap: "4px", paddingLeft: "0", paddingRight: "0", lineHeight: "14px", width: "100px", height: "32px" }),
  };
  const saved = new Map(Object.keys(mocks).map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  for (const [key, value] of Object.entries(mocks)) {
    Object.defineProperty(globalThis, key, { value, configurable: true });
  }
  let deadline: ReturnType<typeof setTimeout> | undefined;
  try {
    await server.ssrLoadModule("/src/hud/hud.ts");
    await Promise.race([ready, new Promise((_, reject) => {
      deadline = setTimeout(() => reject(new Error("HUD handlers did not register")), 2000);
    })]);
    await new Promise<void>((resolve) => setImmediate(resolve));
    const emit = (event: string, payload: unknown) => callbacks[registered.get(event)!]({ payload });
    const assertText = (text: string) => assert.equal(get("textArea").textContent, text);

    emit("state:hud_presentation", { mode: "stream" });
    emit("state:dispatch_notice", { key: "dispatchSent", bot: "test target", copied: false });
    assertText("Sent to test target");
    emit("state:hud_presentation", { mode: "caption" });
    emit("state:reading", { phase: "speaking", kind: "read" });
    emit("state:caption", { text: "New caption" });
    assertText("New caption");

    emit("state:hud_presentation", { mode: "stream" });
    emit("state:dispatch_notice", { key: "dispatchUncertain", bot: "test target", copied: true });
    assertText("Not sure it was sent. Check Orca. Text copied.");
    emit("state:hud_presentation", { mode: "compact_read" });
    emit("state:error", { message: "no_selection" });
    assertText("Nothing is selected");

    emit("state:hud_presentation", { mode: "compact_read" });
    emit("state:error", { message: null });
    emit("state:reading", { phase: "preparing", kind: "read", source: "selection" });
    assert.equal(get("intentChip").textContent, "Reading");
    assert.equal(get("textArea").hidden, true);
  } finally {
    clearTimeout(deadline);
    for (const [key, descriptor] of saved) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else Reflect.deleteProperty(globalThis, key);
    }
  }
}
