import "@testing-library/jest-dom/vitest";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, fireEvent, cleanup, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { apiFetch, fetchMe } from "../lib/api";
import { AuthProvider } from "../context/AuthContext";
import { ThemeProvider } from "../context/ThemeContext";
import { QFChart } from "@qfo/qfchart";
import Dashboard from "./Dashboard";
import { toMsBars } from "./Dashboard";

vi.mock("../lib/api", () => ({ apiFetch: vi.fn(), fetchMe: vi.fn() }));

vi.mock("@qfo/qfchart", () => {
  const mockPlugin = () => ({ activate: vi.fn(), deactivate: vi.fn() });
  // Mirror the real drawing contract (qfchart.min.es.js): addDrawing pushes
  // the full element, removeDrawing splices by id — so snapshot/restore and
  // Clear/Undo run the real code path, not the empty-array guard.
  const mockChart = () => {
    const drawings: unknown[] = [];
    return {
      drawings,
      registerPlugin: vi.fn(),
      registerDrawingRenderer: vi.fn(),
      setMarketData: vi.fn(),
      addIndicator: vi.fn(),
      updateData: vi.fn(),
      destroy: vi.fn(),
      disableTools: vi.fn(),
      events: { on: vi.fn(), off: vi.fn(), emit: vi.fn() },
      addDrawing: vi.fn((d: unknown) => {
        drawings.push(d);
      }),
      removeDrawing: vi.fn((id: string) => {
        const i = drawings.findIndex(
          (d) => (d as { id: string }).id === id,
        );
        if (i !== -1) drawings.splice(i, 1);
      }),
      getDrawing: vi.fn(),
      updateDrawing: vi.fn(),
    };
  };
  return {
    QFChart: vi.fn().mockImplementation(mockChart),
    LineTool: vi.fn().mockImplementation(mockPlugin),
    RayTool: vi.fn().mockImplementation(mockPlugin),
    HorizontalLineTool: vi.fn().mockImplementation(mockPlugin),
    FibonacciTool: vi.fn().mockImplementation(mockPlugin),
    MeasureTool: vi.fn().mockImplementation(mockPlugin),
  };
});

const mockedFetch = vi.mocked(apiFetch);

function mockApi() {
  // Default: anonymous session (user unresolved, token kept). The rejection
  // must not match AuthContext's 401 cleanup regex, or the token would be
  // cleared and every query disabled.
  vi.mocked(fetchMe).mockRejectedValue(new Error("unexpected path /api/v1/auth/me"));
  mockedFetch.mockImplementation((path: string) => {
    if (path === "/api/v1/metrics")
      return Promise.resolve([
        { id: "price_ohlc_daily", title: "BTC/USDT / Day", category: "price" },
        { id: "mvrv_daily", title: "MVRV / Day", category: "valuation" },
      ]);
    if (path === "/api/v1/metrics/coverage")
      return Promise.resolve({ min_day: "2024-01-01", max_day: "2024-02-01" });
    if (path.includes("/series"))
      return Promise.resolve({
        points: [{ t: "2024-01-15T00:00:00Z", v: 1.5 }],
        unit: "",
      });
    if (path.includes("/ohlc"))
      return Promise.resolve({
        bars: [
          { time: 1704067200000, open: 1, high: 2, low: 0.5, close: 1.5, volume: 10 },
        ],
      });
    return Promise.reject(new Error(`unexpected path ${path}`));
  });
}

function renderDashboard() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <ThemeProvider>
        <AuthProvider>
          <Dashboard />
        </AuthProvider>
      </ThemeProvider>
    </QueryClientProvider>,
  );
}

describe("toMsBars", () => {
  it("keeps backend ms for QFChart (ms x labels), upgrades stray seconds", () => {
    expect(
      toMsBars([
        { time: 1704067200000, open: 1, high: 2, low: 0.5, close: 1.5, volume: 10 },
      ]),
    ).toEqual([
      { time: 1704067200000, open: 1, high: 2, low: 0.5, close: 1.5, volume: 10 },
    ]);
    expect(
      toMsBars([
        { time: 1704067200, open: 1, high: 2, low: 0.5, close: 1.5, volume: 10 },
      ]),
    ).toEqual([
      { time: 1704067200000, open: 1, high: 2, low: 0.5, close: 1.5, volume: 10 },
    ]);
    expect(toMsBars([])).toEqual([]);
  });
});

describe("Dashboard QFChart integration", () => {
  beforeEach(() => {
    localStorage.clear();
    localStorage.setItem("cypherglass_token", "test-token");
    mockApi();
  });
  afterEach(() => cleanup());

  it("renders a single card: price hero for price metrics, onchain card otherwise", async () => {
    renderDashboard();
    expect(await screen.findByTestId("price-chart")).toBeInTheDocument();
    expect(screen.queryByTestId("onchain-chart")).not.toBeInTheDocument();

    let panels = document.querySelectorAll('aside[aria-label="Drawing tools"]');
    expect(panels).toHaveLength(1);

    expect(
      screen.getAllByRole("button", { name: /export drawings/i }),
    ).toHaveLength(1);
    expect(
      screen.getAllByRole("button", { name: /import drawings/i }),
    ).toHaveLength(1);

    const ohlcCalls = mockedFetch.mock.calls.filter(([p]) =>
      (p as string).includes("price_ohlc_daily/ohlc"),
    );
    expect(ohlcCalls.length).toBeGreaterThan(0);

    // Switch to an onchain metric: hero unmounts, onchain card mounts.
    fireEvent.click(screen.getByRole("button", { name: /MVRV/ }));
    expect(await screen.findByTestId("onchain-chart")).toBeInTheDocument();
    expect(screen.queryByTestId("price-chart")).not.toBeInTheDocument();
    panels = document.querySelectorAll('aside[aria-label="Drawing tools"]');
    expect(panels).toHaveLength(1);
  });

  it("range buttons are mutually exclusive and refetch the series", async () => {
    renderDashboard();
    fireEvent.click(await screen.findByRole("button", { name: /MVRV/ }));
    await screen.findByTestId("onchain-chart");
    const group = screen.getByRole("group", { name: /range/i });
    const b7 = screen.getByRole("button", { name: "1 week" });
    const b30 = screen.getByRole("button", { name: "1 month" });
    expect(group).toContainElement(b7);
    expect(b7).toHaveAttribute("aria-pressed", "true");
    expect(b30).toHaveAttribute("aria-pressed", "false");
    fireEvent.click(b30);
    expect(b30).toHaveAttribute("aria-pressed", "true");
    expect(b7).toHaveAttribute("aria-pressed", "false");
    const calls = mockedFetch.mock.calls.filter(([p]) => (p as string).includes("/series"));
    const last = calls[calls.length - 1][0] as string;
    expect(last).toContain("to=");
  });

  it("range offers 1D/1W/1M/3M/6M/1Y", async () => {
    renderDashboard();
    fireEvent.click(await screen.findByRole("button", { name: /MVRV/ }));
    await screen.findByTestId("onchain-chart");
    for (const name of ["1 day", "1 week", "1 month", "3 months", "6 months", "1 year"]) {
      expect(screen.getByRole("button", { name })).toBeInTheDocument();
    }
  });

  it("grain buttons are mutually exclusive and switch the series", async () => {
    mockedFetch.mockImplementation((path: string) => {
      if (path === "/api/v1/metrics")
        return Promise.resolve([
          { id: "price_ohlc_daily", title: "BTC/USDT / Day", category: "price" },
          { id: "mvrv_daily", title: "MVRV / Day", category: "valuation" },
          { id: "mvrv_hourly", title: "MVRV / Hour", category: "valuation" },
        ]);
      if (path === "/api/v1/metrics/coverage")
        return Promise.resolve({ min_day: "2024-01-01", max_day: "2024-02-01" });
      if (path.includes("/series")) return Promise.resolve({ points: [{ t: "2024-01-15T00:00:00Z", v: 1.5 }], unit: "" });
      if (path.includes("/ohlc"))
        return Promise.resolve({ bars: [{ time: 1704067200000, open: 1, high: 2, low: 0.5, close: 1.5, volume: 10 }] });
      return Promise.reject(new Error(`unexpected path ${path}`));
    });
    renderDashboard();
    fireEvent.click(await screen.findByRole("button", { name: /MVRV/ }));
    await screen.findByTestId("onchain-chart");
    const group = screen.getByRole("group", { name: /grain/i });
    const day = screen.getByRole("button", { name: "Day" });
    const hour = screen.getByRole("button", { name: "Hour" });
    expect(group).toContainElement(day);
    expect(day).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(hour);
    expect(hour).toHaveAttribute("aria-pressed", "true");
    expect(day).toHaveAttribute("aria-pressed", "false");
    expect(mockedFetch.mock.calls.some(([p]) => (p as string).includes("mvrv_hourly/series"))).toBe(true);
  });

  it("overlay selector toggles price overlay without unmounting card", async () => {
    renderDashboard();
    fireEvent.click(await screen.findByRole("button", { name: /MVRV/ }));
    await screen.findByTestId("onchain-chart");
    const overlay = screen.getByLabelText(/overlay/i);
    fireEvent.change(overlay, { target: { value: "none" } });
    const chart = await screen.findByTestId("onchain-chart");
    expect(chart.closest("section")).not.toBeNull();
  });

  it("price hero defaults to candles with a line-chart toggle", async () => {
    const start = vi.mocked(QFChart).mock.results.length;
    const mine = () => vi.mocked(QFChart).mock.results.slice(start).map((r) => r.value as { addIndicator: ReturnType<typeof vi.fn> });
    renderDashboard();
    await screen.findByTestId("price-chart");
    const toggle = screen.getByRole("button", { name: "Switch to line chart" });
    expect(toggle).toHaveAttribute("aria-pressed", "true");
    // Default candles mode: no close-price line indicator.
    expect(mine().some((i) => i.addIndicator.mock.calls.some(([n]) => n === "price"))).toBe(false);
    const before = vi.mocked(QFChart).mock.results.length;
    fireEvent.click(toggle);
    expect(screen.getByRole("button", { name: "Switch to candlestick chart" })).toBeInTheDocument();
    const added = vi.mocked(QFChart).mock.results.slice(before).map((r) => r.value as { addIndicator: ReturnType<typeof vi.fn> });
    expect(added.length).toBeGreaterThan(0);
    expect(added.some((i) => i.addIndicator.mock.calls.some(([n]) => n === "price"))).toBe(true);
  });

  it("onchain candle toggle needs the price overlay; candles use real OHLC", async () => {
    renderDashboard();
    fireEvent.click(await screen.findByRole("button", { name: /MVRV/ }));
    await screen.findByTestId("onchain-chart");
    expect(screen.getByRole("button", { name: "Switch to candlestick chart" })).toBeInTheDocument();
    const overlay = screen.getByLabelText(/overlay/i);
    fireEvent.change(overlay, { target: { value: "none" } });
    expect(screen.queryByRole("button", { name: /candlestick chart|line chart/ })).not.toBeInTheDocument();
    fireEvent.change(overlay, { target: { value: "price" } });
    fireEvent.click(screen.getByRole("button", { name: "Switch to candlestick chart" }));
    const before = vi.mocked(QFChart).mock.results.length;
    // Re-click after recording: the toggle rebuild already happened above, so
    // toggle back to line and to candles again to capture a fresh instance.
    fireEvent.click(screen.getByRole("button", { name: "Switch to line chart" }));
    fireEvent.click(screen.getByRole("button", { name: "Switch to candlestick chart" }));
    const added = vi.mocked(QFChart).mock.results.slice(before).map(
      (r) => r.value as { setMarketData: ReturnType<typeof vi.fn> },
    );
    expect(added.length).toBeGreaterThan(0);
    expect(
      added.some((i) =>
        i.setMarketData.mock.calls.some(([bars]) =>
          Array.isArray(bars) && bars.length > 0 && bars[0].time === 1704067200000 && bars[0].open === 1,
        ),
      ),
    ).toBe(true);
  });

  it("restores saved drawings on reload; Undo/Clear act on real drawings", async () => {
    const saved = [
      {
        id: "line-1",
        type: "line",
        points: [
          { timeIndex: 0, value: 1 },
          { timeIndex: 1, value: 2 },
        ],
      },
      {
        id: "fib-2",
        type: "fibonacci",
        points: [
          { timeIndex: 0, value: 1 },
          { timeIndex: 5, value: 3 },
        ],
      },
    ];
    localStorage.setItem(
      "cg-drawings:price-daily:v1",
      JSON.stringify({ version: 1, state: saved }),
    );
    renderDashboard();
    await screen.findByTestId("price-chart");

    // The hero and onchain charts mount in query-resolution order, so
    // locate the hero by its restore calls rather than instance index.
    const instances = vi.mocked(QFChart).mock.results.map((r) => r.value as {
      addDrawing: ReturnType<typeof vi.fn>;
      removeDrawing: ReturnType<typeof vi.fn>;
    });
    const hero = instances.find((i) => i.addDrawing.mock.calls.length > 0);
    expect(hero).toBeDefined();
    expect(hero!.addDrawing).toHaveBeenCalledTimes(2);

    const undo = screen.getAllByRole("button", { name: /undo/i })[0];
    fireEvent.click(undo);
    expect(hero!.removeDrawing).toHaveBeenCalledTimes(1);
    expect(hero!.removeDrawing).toHaveBeenCalledWith("fib-2");
    expect(JSON.parse(
      localStorage.getItem("cg-drawings:price-daily:v1")!,
    ).state).toHaveLength(1);

    const clear = screen.getAllByRole("button", { name: /clear/i })[0];
    fireEvent.click(clear);
    expect(JSON.parse(
      localStorage.getItem("cg-drawings:price-daily:v1")!,
    ).state).toHaveLength(0);
  });

  it("rectangle/text tools are enabled (ported QFDraw registry)", async () => {
    renderDashboard();
    await screen.findByTestId("price-chart");
    fireEvent.click(screen.getByRole("button", { name: /shapes tools/i }));
    const rect = screen.getAllByRole("menuitem", { name: /^rectangle$/i })[0];
    fireEvent.click(screen.getByRole("button", { name: /annotations tools/i }));
    const text = screen.getAllByRole("menuitem", { name: /^text$/i })[0];
    expect(rect).not.toBeDisabled();
    expect(text).not.toBeDisabled();
  });

  it("isolates drawings per user: user-a never sees user-b's drawings", async () => {
    const one = [
      { id: "line-a", type: "line", points: [{ timeIndex: 0, value: 1 }, { timeIndex: 1, value: 2 }] },
    ];
    const two = [
      { id: "line-b1", type: "line", points: [{ timeIndex: 0, value: 1 }, { timeIndex: 1, value: 2 }] },
      { id: "line-b2", type: "line", points: [{ timeIndex: 0, value: 1 }, { timeIndex: 5, value: 3 }] },
    ];
    localStorage.setItem("cg-drawings:user-a:price-daily:v1", JSON.stringify({ version: 1, state: one }));
    localStorage.setItem("cg-drawings:user-b:price-daily:v1", JSON.stringify({ version: 1, state: two }));
    const start = vi.mocked(QFChart).mock.results.length;
    vi.mocked(fetchMe).mockResolvedValue({ id: "user-a", username: "a", email: null, display_name: null, npub: null, avatar_url: null, is_admin: false, providers: [] });
    mockedFetch.mockImplementation((path: string) => {
      if (path === "/api/v1/metrics")
        return Promise.resolve([
          { id: "price_ohlc_daily", title: "BTC/USDT / Day", category: "price" },
          { id: "mvrv_daily", title: "MVRV / Day", category: "valuation" },
        ]);
      if (path === "/api/v1/metrics/coverage")
        return Promise.resolve({ min_day: "2024-01-01", max_day: "2024-02-01" });
      if (path.includes("/series"))
        return Promise.resolve({ points: [{ t: "2024-01-15T00:00:00Z", v: 1.5 }], unit: "" });
      if (path.includes("/ohlc"))
        return Promise.resolve({ bars: [{ time: 1704067200000, open: 1, high: 2, low: 0.5, close: 1.5, volume: 10 }] });
      return Promise.reject(new Error(`unexpected path ${path}`));
    });
    renderDashboard();
    await screen.findByTestId("price-chart");
    // The signed-in user resolves async (anon mount, then scope swap to
    // user-a). Poll until user-a's drawing lands on the live chart.
    // (QFChart mocks accumulate across tests in this file, so only inspect
    // instances created by this render.)
    const mine = () => vi.mocked(QFChart).mock.results.slice(start).map((r) => r.value as {
      addDrawing: ReturnType<typeof vi.fn>;
    });
    await waitFor(() => {
      const calls = mine().flatMap((i) => i.addDrawing.mock.calls);
      expect(calls.length).toBeGreaterThan(0);
    });
    // Every restored drawing must be user-a's own: never user-b's.
    const calls = mine().flatMap((i) => i.addDrawing.mock.calls);
    expect(calls.length).toBeGreaterThan(0);
    for (const [d] of calls) {
      expect((d as { id: string }).id).toBe("line-a");
    }
    // user-b's copy is untouched.
    expect(JSON.parse(localStorage.getItem("cg-drawings:user-b:price-daily:v1")!).state).toHaveLength(2);
  });

  it("isolates pinned lists per user", async () => {
    localStorage.setItem("cg-pinned:user-a:v1", JSON.stringify(["price"]));
    localStorage.setItem("cg-pinned:user-b:v1", JSON.stringify(["other"]));
    vi.mocked(fetchMe).mockResolvedValue({ id: "user-a", username: "a", email: null, display_name: null, npub: null, avatar_url: null, is_admin: false, providers: [] });
    mockedFetch.mockImplementation((path: string) => {
      if (path === "/api/v1/metrics")
        return Promise.resolve([
          { id: "price_ohlc_daily", title: "BTC/USDT / Day", category: "price" },
          { id: "mvrv_daily", title: "MVRV / Day", category: "valuation" },
        ]);
      if (path === "/api/v1/metrics/coverage")
        return Promise.resolve({ min_day: "2024-01-01", max_day: "2024-02-01" });
      if (path.includes("/series"))
        return Promise.resolve({ points: [{ t: "2024-01-15T00:00:00Z", v: 1.5 }], unit: "" });
      if (path.includes("/ohlc"))
        return Promise.resolve({ bars: [{ time: 1704067200000, open: 1, high: 2, low: 0.5, close: 1.5, volume: 10 }] });
      return Promise.reject(new Error(`unexpected path ${path}`));
    });
    renderDashboard();
    await screen.findByTestId("price-chart");
    expect(await screen.findByText("Pinned: price")).toBeInTheDocument();
    expect(screen.queryByText("Pinned: other")).not.toBeInTheDocument();
  });
});
