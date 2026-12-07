import { describe, it, expect, beforeEach } from "vitest";
import {
  saveDrawings,
  loadDrawings,
  importDrawings,
  exportDrawings,
  keyFor,
  legacyKeyFor,
} from "./drawings";

beforeEach(() => {
  localStorage.clear();
});

describe("drawings store", () => {
  it("roundtrips state", () => {
    saveDrawings("test", { lines: [1] });
    expect(loadDrawings("test")).toEqual({ lines: [1] });
  });
  it("rejects corrupt json", () => {
    expect(() => importDrawings("test", "not-json")).toThrow("bad drawings json");
  });
  it("saveDrawings swallows quota errors", () => {
    const orig = Storage.prototype.setItem;
    Storage.prototype.setItem = () => {
      throw new Error("QuotaExceededError");
    };
    try {
      expect(() => saveDrawings("test", { lines: [1] })).not.toThrow();
    } finally {
      Storage.prototype.setItem = orig;
    }
  });
  it("isolates drawings per user scope", () => {
    saveDrawings("chart", { lines: [1] }, "user-a");
    expect(loadDrawings("chart", "user-b")).toBeNull();
    expect(loadDrawings("chart", "user-a")).toEqual({ lines: [1] });
    // Anonymous (legacy) storage does not see scoped data either.
    expect(loadDrawings("chart")).toBeNull();
  });
  it("migrates legacy drawings to the first signed-in scope exactly once", () => {
    localStorage.setItem(legacyKeyFor("chart"), JSON.stringify({ version: 1, state: { lines: [9] } }));
    expect(loadDrawings("chart", "user-a")).toEqual({ lines: [9] });
    // Legacy copy is removed so a second user on the same machine is clean.
    expect(localStorage.getItem(legacyKeyFor("chart"))).toBeNull();
    expect(loadDrawings("chart", "user-b")).toBeNull();
    expect(exportDrawings("chart", "user-a")).toContain("lines");
  });
  it("scoped keys differ per user", () => {
    expect(keyFor("c", "a")).not.toBe(keyFor("c", "b"));
    expect(keyFor("c", "a")).not.toBe(legacyKeyFor("c"));
    expect(keyFor("c")).toBe(legacyKeyFor("c"));
  });
});
