import { expect, test } from "bun:test";
import { preferences } from "../public/preferences.js";

test("blocked storage keeps UI preferences in this tab only", () => {
  const blocked = () => {
    throw new DOMException("Denied", "SecurityError");
  };
  const prefs = preferences(blocked);
  expect(prefs.get("mt.mac")).toBeNull();
  prefs.set("mt.fit", "0");
  expect(prefs.get("mt.fit")).toBe("0");
  expect(preferences(blocked).get("mt.fit")).toBeNull();
  expect(prefs.remove("mt.key")).toBe(false);
  expect(prefs.clear()).toBe(false);
  expect(prefs.get("mt.fit")).toBeNull();
});

test("a quota error keeps the latest setting and cleanup only affects midterm", () => {
  const store = {
    "mt.size": "14",
    unrelated: "keep",
    getItem(key) {
      return this[key] ?? null;
    },
    setItem() {
      throw new DOMException("Full", "QuotaExceededError");
    },
    removeItem(key) {
      delete this[key];
    },
  };
  const prefs = preferences(() => store);
  expect(prefs.get("mt.size")).toBe("14");
  prefs.set("mt.size", "18");
  expect(prefs.get("mt.size")).toBe("18");
  expect(prefs.clear()).toBe(true);
  expect(prefs.get("mt.size")).toBeNull();
  expect(store.unrelated).toBe("keep");
});
