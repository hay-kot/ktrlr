import { describe, expect, test } from "bun:test";
import {
  MAX_BODY,
  MAX_CATEGORIES,
  axisLabels,
  bandAt,
  bandStarts,
  edgeLabels,
  thresholdHeadroom,
  thresholdLabelY,
  bandRange,
  currentValue,
  formatAxis,
  labelEvery,
  slots,
  valueAxis,
  valueUnit,
  MAX_VALUES,
  formatNumber,
  formatValue,
  isWebUrl,
  nearestIndex,
  niceStep,
  parseChart,
  parseUnit,
  runs,
  stepIndex,
  timeAt,
  timeInterval,
  timeLabel,
  timeTicks,
  toggleHidden,
  valueRange,
  yAxis,
  zoomRange,
} from "./chart";

/** A value's pixel down a 200 px plot of 0 to 100. */
const plotY = (value: number) => 200 - value * 2;

const STEPPED =
  "title: Request rate\nunit: req/s\nstart: 1796744400\nstep: 60\nseries:\n  - name: checkout\n    values: [42.1, 43.0, null, 44.2]\n  - name: search\n    values: [28.3, 27.9, 29.1, 28.8]\nlinks:\n  - label: Grafana\n    url: https://example.grafana.net/d/abc\n";
const SERIES = "series:\n  - name: a\n    values: [1, 2, 3]\n";

function longBody(n: number): string {
  return `title: T\nstart: 0\nstep: 1\nseries:\n  - name: a\n    values: [${Array(n).fill("1").join(", ")}]\n`;
}

function error(body: string): string {
  try {
    parseChart(body);
  } catch (e) {
    return (e as Error).message;
  }
  throw new Error("the body parsed");
}

describe("parseChart", () => {
  test("a start and step body builds the times", () => {
    const chart = parseChart(STEPPED);
    expect(chart.title).toBe("Request rate");
    expect(chart.times).toEqual([1796744400, 1796744460, 1796744520, 1796744580]);
    expect(chart.series[0]!.values).toEqual([42.1, 43, null, 44.2]);
    expect(chart.unit).toEqual({ kind: "custom", text: "req/s" });
    expect(chart.links).toEqual([{ label: "Grafana", url: "https://example.grafana.net/d/abc" }]);
    expect(chart.area).toBe(false);
    expect(chart.moreSeries).toBe(0);
  });

  test("a times body keeps uneven times and ignores unknown keys", () => {
    const chart = parseChart(
      "title: T\nkind: timeseries\nfill: area\nextra: 1\ntimes: [100, 160, 400]\n" + SERIES,
    );
    expect(chart.times).toEqual([100, 160, 400]);
    expect(chart.area).toBe(true);
  });

  test("a bad body says what to fix", () => {
    expect(error(`start: 0\nstep: 1\n${SERIES}`)).toContain("title");
    expect(error("title: T\nstart: 0\nstep: 1\n")).toContain("series");
    expect(error("title: T\nstart: 0\nstep: 1\nseries: []\n")).toContain("series");
    expect(error(`title: T\n${SERIES}`)).toContain("start and step");
    expect(error(`title: T\nstart: 0\n${SERIES}`)).toContain("start and step");
    expect(error(`title: T\nstart: 0\nstep: 1\ntimes: [0, 1, 2]\n${SERIES}`)).toContain("not both");
    expect(error(`title: T\nstart: 0\nstep: 0\n${SERIES}`)).toContain("step");
    expect(error(`title: T\nstart: 0\nstep: -5\n${SERIES}`)).toContain("step");
    expect(error(`title: T\ntimes: [0, 2, 1]\n${SERIES}`)).toContain("ascending");
    expect(error(`title: T\ntimes: [0, 1, 1]\n${SERIES}`)).toContain("ascending");
    expect(error(`title: T\ntimes: [0, 1]\n${SERIES}`)).toContain("2 entries");
    const uneven = "series:\n  - name: a\n    values: [1, 2, 3]\n  - name: b\n    values: [1, 2]\n";
    expect(error(`title: T\nstart: 0\nstep: 1\n${uneven}`)).toContain("`b` has 2 values");
    expect(error(`title: T\nkind: pie\nstart: 0\nstep: 1\n${SERIES}`)).toContain(
      "timeseries, bar, line, histogram, stat",
    );
    expect(error(`title: T\nfill: stack\nstart: 0\nstep: 1\n${SERIES}`)).toContain("area");
    expect(error("title: [unclosed")).toContain("Invalid YAML");
  });

  test("a series past the value limit says to widen the step", () => {
    const message = error(longBody(MAX_VALUES + 1));
    expect(message).toContain("1501");
    expect(message).toContain("widen the step");
    expect(parseChart(longBody(MAX_VALUES)).times).toHaveLength(MAX_VALUES);
  });

  test("a body over 256 KiB is refused", () => {
    expect(error(`title: T\n# ${"x".repeat(MAX_BODY)}\n`)).toContain("256 KiB");
  });

  test("more than eight series draw eight and count the rest", () => {
    const series = Array.from({ length: 11 }, (_, i) => `  - name: s${i}\n    values: [1, 2]\n`);
    const chart = parseChart(`title: T\nstart: 0\nstep: 1\nseries:\n${series.join("")}`);
    expect(chart.series).toHaveLength(8);
    expect(chart.moreSeries).toBe(3);
    expect(chart.series[7]!.name).toBe("s7");
  });

  test("only web links are accepted", () => {
    for (const url of ["https://a.example/d?x=1", "http://a.example", "HTTPS://A.example"]) {
      expect(isWebUrl(url)).toBe(true);
    }
    for (const url of [
      "javascript:alert(1)",
      "file:///etc/passwd",
      "ftp://a.example",
      "https://",
      "https://a b",
      "//a.example",
    ]) {
      expect(isWebUrl(url)).toBe(false);
    }
    const body = `title: T\nstart: 0\nstep: 1\nseries:\n  - name: a\n    values: [1]\nlinks:\n  - label: Bad\n    url: file:///etc/passwd\n`;
    expect(error(body)).toContain("http or https");
  });

  test("as_of with a zone shows the clock as written", () => {
    const chart = parseChart(`as_of: 2026-12-08T21:40:05+01:00\n${STEPPED}`);
    expect(chart.asOf).toBe("As of 21:40");
    expect(parseChart(`as_of: yesterday\n${STEPPED}`).asOf).toBe("As of yesterday");
  });

  test("a gap breaks a line into runs and the range skips gaps and non-numbers", () => {
    expect(runs([1, 2, null, 3, null, null, 1, 1])).toEqual([[0, 1], [3], [6, 7]]);
    expect(runs([null, null])).toEqual([]);
    const chart = parseChart(
      "title: T\nstart: 0\nstep: 1\nseries:\n  - name: a\n    values: [3, null, .nan, -1]\n  - name: b\n    values: [10, 2, 2, 2]\n",
    );
    expect(valueRange(chart.series)).toEqual([-1, 10]);
  });

  test("the value range leaves out hidden series and values outside the zoom", () => {
    const chart = parseChart(
      "title: T\nstart: 0\nstep: 1\nseries:\n  - name: a\n    values: [3, null, 7, -1]\n  - name: b\n    values: [10, 2, 2, 2]\n",
    );
    expect(valueRange(chart.series, new Set([1]))).toEqual([-1, 7]);
    expect(valueRange(chart.series, new Set(), 1, 2)).toEqual([2, 7]);
    expect(valueRange(chart.series, new Set([0]), 1, 3)).toEqual([2, 2]);
    expect(valueRange(chart.series, new Set([0, 1]))).toBeUndefined();
    expect(valueRange(chart.series, new Set([1]), 1, 1)).toBeUndefined();
  });
});

describe("axes", () => {
  test("a nice step is one, two, five or ten times a power of ten", () => {
    expect(niceStep(0.8)).toBe(1);
    expect(niceStep(1.4)).toBe(2);
    expect(niceStep(3)).toBe(5);
    expect(niceStep(7)).toBe(10);
    expect(niceStep(0.03)).toBe(0.05);
    expect(niceStep(250)).toBe(500);
    expect(niceStep(0)).toBe(1);
  });

  test("y ticks cover the data at a nice step", () => {
    const far = yAxis(27.9, 44.2, false, 5);
    expect([far.ticks[0], far.ticks.at(-1), far.step]).toEqual([25, 45, 5]);
    expect(yAxis(3, 44.2, false, 5).ticks).toEqual([0, 10, 20, 30, 40, 50]);
    const high = yAxis(98, 100, false, 5);
    expect(high.ticks[0]!).toBeGreaterThan(90);
    expect(high.ticks.at(-1)!).toBeGreaterThanOrEqual(100);
    const signed = yAxis(-3, 4, false, 5);
    expect(signed.ticks[0]!).toBeLessThanOrEqual(-3);
    expect(signed.ticks.at(-1)!).toBeGreaterThanOrEqual(4);
    expect(signed.ticks).toContain(0);
    expect(yAxis(7, 9, true, 4).ticks[0]).toBe(0);
  });

  test("a flat series still gets a range", () => {
    const zero = yAxis(0, 0, false, 5);
    expect(zero.ticks.at(-1)!).toBeGreaterThan(zero.ticks[0]!);
    const flat = yAxis(5, 5, false, 5);
    expect(flat.ticks[0]!).toBeLessThan(5);
    expect(flat.ticks.at(-1)!).toBeGreaterThan(5);
  });

  test("the time spacing follows the span", () => {
    expect(timeInterval(3 * 3600, 6)).toBe(1800);
    expect(timeInterval(6 * 3600, 6)).toBe(3600);
    expect(timeInterval(24 * 3600, 6)).toBe(21600);
    expect(timeInterval(10 * 60, 6)).toBe(300);
    expect(timeInterval(3 * 86400, 6)).toBe(43200);
    expect(timeInterval(400 * 86400, 6)).toBe(10 * 604800);
  });

  test("a wide span keeps its ticks near the target", () => {
    const wide = timeTicks(0, 5.4e9, 5, 0);
    expect(wide.ticks.length).toBeLessThanOrEqual(6);
    expect(wide.interval % 604800).toBe(0);
    const y = yAxis(-1e308, 1e308, false, 5);
    expect(y.ticks.length).toBeLessThanOrEqual(50);
    expect([y.ticks[0], y.ticks[y.ticks.length - 1]]).toEqual([-1e308, 1e308]);
  });

  test("time ticks sit on multiples of the spacing on the local clock", () => {
    const start = 1_796_744_400 + 7 * 60;
    const plain = timeTicks(start, start + 3 * 3600, 6, 0);
    expect(plain.interval).toBe(1800);
    expect(plain.ticks.every((t) => t % 1800 === 0 && t >= start)).toBe(true);
    expect(plain.ticks).toHaveLength(6);
    const ahead = 5.5 * 3600;
    const shifted = timeTicks(1_796_744_400, 1_796_744_400 + 6 * 3600, 6, ahead);
    expect(shifted.ticks.every((t) => (t + ahead) % 3600 === 0)).toBe(true);
  });

  test("labels are HH:MM, or MMM D for whole days and midnight", () => {
    expect(timeLabel(1_796_744_400 + 40 * 60, 900, 0)).toBe("16:20");
    expect(timeLabel(1_796_774_400, 3600, 0)).toBe("Dec 9");
    expect(timeLabel(1_796_744_400, 86400, 0)).toBe("Dec 8");
    expect(timeLabel(1_796_744_400, 3600, 5.5 * 3600)).toBe("21:10");
    expect(timeLabel(1_796_774_400 - 5.5 * 3600, 3600, 5.5 * 3600)).toBe("Dec 9");
  });
});

const f = (unit: string, value: number, step: number) => formatValue(parseUnit(unit), value, step);

describe("units", () => {
  test("Grafana ids and free text parse", () => {
    expect(parseUnit("reqps")).toEqual({ kind: "custom", text: "req/s" });
    expect(parseUnit("req/s")).toEqual({ kind: "custom", text: "req/s" });
    expect(parseUnit("percent")).toEqual({ kind: "percent" });
    expect(parseUnit("ms")).toEqual({ kind: "ms" });
    expect(parseUnit("s")).toEqual({ kind: "s" });
    expect(parseUnit("bytes")).toEqual({ kind: "bytes" });
    expect(parseUnit("  ")).toEqual({ kind: "none" });
  });

  test("numbers take the decimals the step needs", () => {
    expect(formatNumber(1.5, 0.5)).toBe("1.5");
    expect(formatNumber(2, 0.5)).toBe("2");
    expect(formatNumber(0.25, 0.05)).toBe("0.25");
    expect(formatNumber(40, 10)).toBe("40");
    expect(formatNumber(-0, 1)).toBe("0");
    expect(formatNumber(12.5, 2.5)).toBe("12.5");
  });

  test("units format their values", () => {
    expect(f("", 1500, 500)).toBe("1.5k");
    expect(f("", 2_000_000, 1e6)).toBe("2M");
    expect(f("req/s", 40, 10)).toBe("40 req/s");
    expect(f("percent", 12.5, 2.5)).toBe("12.5%");
    expect(f("ms", 250, 50)).toBe("250 ms");
    expect(f("ms", 1500, 500)).toBe("1.5 s");
    expect(f("s", 0.25, 0.05)).toBe("250 ms");
    expect(f("s", 90, 30)).toBe("1.5 min");
    expect(f("s", 7200, 3600)).toBe("2 h");
    expect(f("bytes", 0, 512)).toBe("0 B");
    expect(f("bytes", 1536, 512)).toBe("1.5 KiB");
    expect(f("bytes", 3 * 1024 * 1024, 1024 * 1024)).toBe("3 MiB");
  });
});

describe("interaction math", () => {
  const times = [0, 60, 120, 180, 240, 300];

  test("the nearest index follows the pointer time, within the range", () => {
    expect(nearestIndex(times, 70)).toBe(1);
    expect(nearestIndex(times, 100)).toBe(2);
    expect(nearestIndex(times, 1000)).toBe(5);
    expect(nearestIndex(times, 0, 2, 4)).toBe(2);
  });

  test("pixels map to time and clamp to the plot", () => {
    expect(timeAt(50, 100, 0, 300)).toBe(150);
    expect(timeAt(-10, 100, 0, 300)).toBe(0);
    expect(timeAt(500, 100, 0, 300)).toBe(300);
  });

  test("a drag zooms to the indices it covers, and a tiny drag does not", () => {
    expect(zoomRange(times, [0, 5], 500, 100, 300)).toEqual([1, 3]);
    expect(zoomRange(times, [0, 5], 500, 300, 100)).toEqual([1, 3]);
    expect(zoomRange(times, [0, 5], 500, 100, 101)).toBeUndefined();
    expect(zoomRange(times, [1, 3], 200, 0, 200)).toEqual([1, 3]);
  });

  test("keys move the crosshair inside the view", () => {
    expect(stepIndex(undefined, "ArrowRight", [1, 4])).toBe(1);
    expect(stepIndex(undefined, "ArrowLeft", [1, 4])).toBe(4);
    expect(stepIndex(2, "ArrowRight", [1, 4])).toBe(3);
    expect(stepIndex(4, "ArrowRight", [1, 4])).toBe(4);
    expect(stepIndex(1, "ArrowLeft", [1, 4])).toBe(1);
    expect(stepIndex(3, "Home", [1, 4])).toBe(1);
    expect(stepIndex(3, "End", [1, 4])).toBe(4);
    expect(stepIndex(3, "a", [1, 4])).toBeUndefined();
  });

  test("a click toggles a series and Alt solos it, then shows all", () => {
    const none = new Set<number>();
    expect([...toggleHidden(none, 1, 3, false)]).toEqual([1]);
    expect([...toggleHidden(new Set([1]), 1, 3, false)]).toEqual([]);
    const solo = toggleHidden(none, 1, 3, true);
    expect([...solo].toSorted()).toEqual([0, 2]);
    expect(toggleHidden(solo, 1, 3, true).size).toBe(0);
  });
});

describe("chart kinds", () => {
  test("a bar chart takes categories and reads numbers as their labels", () => {
    const chart = parseChart(
      "title: T\nkind: bar\norientation: horizontal\nlayout: stacked\ncategories: [2024, 1.10, api]\nseries:\n  - name: a\n    values: [1, null, 3]\nthresholds:\n  - value: 2\n    label: SLO\n",
    );
    expect([chart.kind, chart.horizontal, chart.stacked]).toEqual(["bar", true, true]);
    expect(chart.categories).toEqual(["2024", "1.1", "api"]);
    expect(chart.times).toEqual([]);
    expect(chart.thresholds).toEqual([{ value: 2, label: "SLO" }]);
    const plain = parseChart(
      "title: T\nkind: bar\ncategories: [a]\nseries:\n  - name: a\n    values: [1]\n",
    );
    expect([plain.horizontal, plain.stacked]).toEqual([false, false]);
  });

  test("a histogram labels its bins from the edges and counts its values", () => {
    const chart = parseChart(
      "title: T\nkind: histogram\nunit: ms\nedges: [0, 50, 100, 250]\nseries:\n  - name: latency\n    values: [12, 30, 4]\n",
    );
    expect(chart.categories).toEqual(["0 ms to 50 ms", "50 ms to 100 ms", "100 ms to 250 ms"]);
    expect(valueUnit(chart)).toEqual({ kind: "none" });
  });

  test("stat series may differ in length and give their own unit", () => {
    const chart = parseChart(
      "title: T\nkind: stat\nunit: ms\nseries:\n  - name: a\n    values: [1, 2, null]\n    unit: percent\n  - name: b\n    values: [9]\n",
    );
    expect(chart.series[0]!.unit).toEqual({ kind: "percent" });
    expect(chart.series[1]!.unit).toBeUndefined();
    expect(currentValue(chart.series[0]!)).toBe(2);
  });

  test("every bad kind body says what to fix", () => {
    const one = "series:\n  - name: a\n    values: [1, 2]\n";
    expect(error(`title: T\nkind: bar\n${one}`)).toContain(
      "categories is required for a bar chart",
    );
    expect(error(`title: T\nkind: line\n${one}`)).toContain(
      "categories is required for a line chart",
    );
    expect(error(`title: T\nkind: bar\ncategories: [a]\n${one}`)).toContain(
      "categories has 1 entries",
    );
    expect(error(`title: T\nkind: bar\ncategories: [a, {b: 1}]\n${one}`)).toContain(
      "must be a label",
    );
    expect(
      error(`title: T\nkind: bar\norientation: sideways\ncategories: [a, b]\n${one}`),
    ).toContain("vertical or horizontal");
    expect(error(`title: T\nkind: bar\nlayout: pile\ncategories: [a, b]\n${one}`)).toContain(
      "grouped or stacked",
    );
    expect(
      error(
        "title: T\nkind: bar\nlayout: stacked\ncategories: [a]\nseries:\n  - name: a\n    values: [-1]\n",
      ),
    ).toContain("0 or more");
    expect(error(`title: T\nkind: bar\nfill: area\ncategories: [a, b]\n${one}`)).toContain(
      "timeseries and line",
    );
    expect(error(`title: T\nkind: histogram\n${one}`)).toContain("edges is required");
    expect(error(`title: T\nkind: histogram\nedges: [0, 1]\n${one}`)).toContain("one more edge");
    expect(error(`title: T\nkind: histogram\nedges: [0, 2, 1]\n${one}`)).toContain("ascending");
    expect(
      error(`title: T\nkind: histogram\nedges: [0, 1, 2]\n${one}  - name: b\n    values: [1, 2]\n`),
    ).toContain("one series");
    expect(error(`title: T\nkind: stat\n${one}thresholds:\n  - value: 1\n`)).toContain(
      "timeseries, line and bar",
    );
    expect(
      error(
        "title: T\nkind: stat\nseries:\n  - name: a\n    values: [1]\n  - name: b\n    values: []\n",
      ),
    ).toContain("`b` has no values");
    const five = Array.from({ length: 5 }, (_, i) => `  - value: ${i}\n`).join("");
    expect(error(`title: T\nkind: bar\ncategories: [a, b]\n${one}thresholds:\n${five}`)).toContain(
      "limit is 4",
    );
    const n = MAX_CATEGORIES + 1;
    const labels = Array.from({ length: n }, (_, i) => i).join(", ");
    const values = Array(n).fill("1").join(", ");
    expect(
      error(
        `title: T\nkind: bar\ncategories: [${labels}]\nseries:\n  - name: a\n    values: [${values}]\n`,
      ),
    ).toContain("101 categories");
  });

  test("bands: a point falls in its band, bars cap at 24 px, labels thin out", () => {
    const four = [0, 0.25, 0.5, 0.75, 1];
    expect([
      bandAt(four, 400, 0),
      bandAt(four, 400, 100),
      bandAt(four, 400, 399),
      bandAt(four, 400, 400),
    ]).toEqual([0, 1, 3, undefined]);
    expect(slots(200, 1, false)).toEqual([(200 - 24) / 2, 24]);
    expect(slots(30, 1, true)).toEqual([1, 28]);
    expect([labelEvery(80, 40, 6), labelEvery(20, 40, 6)]).toEqual([1, 3]);
  });

  test("histogram bins are as wide as their edges are apart, as in the app", () => {
    const h = parseChart(
      "title: T\nkind: histogram\nedges: [0, 25, 50, 500, 1000]\nseries:\n  - name: n\n    values: [1, 2, 3, 4]\n",
    );
    const starts = bandStarts(h);
    expect(starts).toEqual([0, 0.025, 0.05, 0.5, 1]);
    expect([bandAt(starts, 1000, 30), bandAt(starts, 1000, 600)]).toEqual([1, 3]);
    const bars = parseChart(
      "title: T\nkind: bar\ncategories: [a, b]\nseries:\n  - name: n\n    values: [1, 2]\n",
    );
    expect(bandStarts(bars)).toEqual([0, 0.5, 1]);
  });

  test("edge labels skip crowded edges and always show the last", () => {
    expect(edgeLabels([0, 100, 200], [40, 40, 40], 6)).toEqual([0, 1, 2]);
    expect(edgeLabels([0, 10, 20, 500, 1000], [40, 40, 40, 40, 40], 6)).toEqual([0, 3, 4]);
    expect(edgeLabels([0, 500, 980, 1000], [40, 40, 40, 40], 6)).toEqual([0, 1, 3]);
  });

  test("a labelled threshold at the top gets room for its label above it", () => {
    expect(thresholdHeadroom(8, [{ value: 50, label: "mid" }], plotY)).toBe(8);
    expect(thresholdHeadroom(8, [{ value: 100, label: "top" }], plotY)).toBe(17);
    expect(thresholdHeadroom(8, [{ value: 100 }], plotY)).toBe(8);
    expect(thresholdLabelY(0)).toBe(-4);
  });

  test("bars range from zero, stacks to their tallest total, and thresholds stay in view", () => {
    const stacked = parseChart(
      "title: T\nkind: bar\nlayout: stacked\ncategories: [a, b]\nseries:\n  - name: x\n    values: [3, 5]\n  - name: y\n    values: [4, null]\nthresholds:\n  - value: 9\n",
    );
    expect(bandRange(stacked)).toEqual([0, 9]);
    expect(bandRange(stacked, new Set([0, 1]))).toBeUndefined();
    const line = parseChart(
      "title: T\nkind: line\ncategories: [a, b]\nseries:\n  - name: x\n    values: [40, 50]\n",
    );
    expect(bandRange(line)).toEqual([40, 50]);
  });

  test("an axis steps in whole units of its top tick", () => {
    expect(formatAxis({ kind: "s" }, 0, 60, 360)).toBe("0 min");
    expect(formatAxis({ kind: "s" }, 120, 60, 360)).toBe("2 min");
    const bytes = valueAxis(0, 1_000_000, true, 5, { kind: "bytes" });
    expect(axisLabels(bytes, { kind: "bytes" })).toEqual([
      "0 KiB",
      "200 KiB",
      "400 KiB",
      "600 KiB",
      "800 KiB",
      "1000 KiB",
    ]);
  });
});

describe("the fence gallery", () => {
  test("every chart in docs/fences-demo.md parses in Cloud as in the app", async () => {
    const gallery = await Bun.file(
      new URL("../../../../docs/fences-demo.md", import.meta.url),
    ).text();
    const bodies = [...gallery.matchAll(/^```ktrlr-chart\n([\s\S]*?)^```$/gm)].map((m) => m[1]!);
    expect(bodies.length).toBeGreaterThan(10);
    const kinds = new Set(bodies.map((body) => parseChart(body).kind));
    expect([...kinds].toSorted()).toEqual(["bar", "histogram", "line", "stat", "timeseries"]);
  });
});
