const PREFIX = "cg-drawings:";
const VERSION = 1;

/** Stable per-user namespace. Null/undefined = anonymous (legacy global keys). */
export type DrawingsScope = string | null | undefined;

export function legacyKeyFor(chartKey: string): string {
  return `${PREFIX}${chartKey}:v${VERSION}`;
}

export function keyFor(chartKey: string, scope?: DrawingsScope): string {
  if (scope) return `${PREFIX}${scope}:${chartKey}:v${VERSION}`;
  return legacyKeyFor(chartKey);
}

function readKey(key: string): unknown | null {
  const raw = localStorage.getItem(key);
  if (!raw) return null;
  try {
    return (JSON.parse(raw) as { state: unknown }).state;
  } catch {
    return null;
  }
}

export function saveDrawings(chartKey: string, state: unknown, scope?: DrawingsScope): void {
  try {
    localStorage.setItem(keyFor(chartKey, scope), JSON.stringify({ version: VERSION, state }));
  } catch {
    // Swallow QuotaExceededError / private-mode DOMExceptions: drawings are
    // best-effort local persistence; the chart must keep working.
  }
}

export function loadDrawings(chartKey: string, scope?: DrawingsScope): unknown | null {
  if (scope) {
    const scoped = readKey(keyFor(chartKey, scope));
    if (scoped !== null) return scoped;
    // One-time migration: pre-fix installs stored drawings under the legacy
    // global key with no owner. Attribute it to the first signed-in user who
    // loads after the upgrade, then remove the global copy so a second user
    // on the same machine does not inherit it.
    const legacyRaw = localStorage.getItem(legacyKeyFor(chartKey));
    if (legacyRaw) {
      try {
        const parsed = JSON.parse(legacyRaw) as { state: unknown };
        localStorage.setItem(keyFor(chartKey, scope), JSON.stringify(parsed));
      } catch {
        // Corrupt legacy payload: fall through to null.
      }
      try {
        localStorage.removeItem(legacyKeyFor(chartKey));
      } catch {
        /* ignore */
      }
      return readKey(keyFor(chartKey, scope));
    }
    return null;
  }
  return readKey(legacyKeyFor(chartKey));
}

export function exportDrawings(chartKey: string, scope?: DrawingsScope): string {
  return localStorage.getItem(keyFor(chartKey, scope)) ?? "";
}

export function importDrawings(chartKey: string, json: string, scope?: DrawingsScope): void {
  let parsed: unknown;
  try {
    parsed = JSON.parse(json);
  } catch {
    throw new Error("bad drawings json");
  }
  if (typeof parsed !== "object" || parsed === null || !("state" in parsed))
    throw new Error("bad drawings json");
  localStorage.setItem(keyFor(chartKey, scope), JSON.stringify(parsed));
}
