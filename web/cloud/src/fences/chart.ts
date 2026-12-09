import { parse } from "yaml";

/** Series drawn; the rest fold into "N more series" (the palette has 8 slots). */
export const MAX_SERIES = 8;
/** Values in one series: about two per pixel on a wide pane. */
export const MAX_VALUES = 1500;
/** Categories or bins on a band axis: past this a bar is thinner than its 2 px gap on a narrow pane. */
export const MAX_CATEGORIES = 100;
/** Threshold lines: more turn the plot into a grid. */
export const MAX_THRESHOLDS = 4;
/** The fence body in bytes, so a document stays readable as text. */
export const MAX_BODY = 256 * 1024;

const KINDS = ["timeseries", "bar", "line", "histogram", "stat"] as const;
export type ChartKind = (typeof KINDS)[number];

export type Unit =
  | { kind: "none" }
  | { kind: "custom"; text: string }
  | { kind: "percent" }
  | { kind: "ms" }
  | { kind: "s" }
  | { kind: "bytes" };

export interface ChartSeries {
  name: string;
  /** null is a gap. */
  values: (number | null)[];
  /** A stat tile's own unit, over the chart's. */
  unit?: Unit;
}

export interface ChartThreshold {
  value: number;
  label?: string;
}

export interface ChartLink {
  label: string;
  url: string;
}

export interface ChartData {
  title: string;
  kind: ChartKind;
  /** Bars: categories down the side instead of along the bottom. */
  horizontal: boolean;
  /** Bars: series stacked in one bar per category. */
  stacked: boolean;
  unit: Unit;
  /** The header's "As of" text, ready to show. */
  asOf?: string;
  area: boolean;
  /** One unix second per value, ascending. Empty unless the kind is timeseries. */
  times: number[];
  /** One label per value: a bar or line chart's categories, a histogram's bins. Empty otherwise. */
  categories: string[];
  /** A histogram's bin edges, one more than its values. Empty otherwise. */
  edges: number[];
  thresholds: ChartThreshold[];
  /** The first MAX_SERIES series: a series' colour is its position. */
  series: ChartSeries[];
  /** Series past MAX_SERIES that are not drawn. */
  moreSeries: number;
  links: ChartLink[];
}

function bad(message: string): never {
  throw new Error(message);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function finite(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

/** Only web pages open from a chart: a link comes from an agent's text. */
export function isWebUrl(url: string): boolean {
  const lower = url.toLowerCase();
  const rest = lower.startsWith("https://")
    ? lower.slice(8)
    : lower.startsWith("http://")
      ? lower.slice(7)
      : "";
  return rest.length > 0 && !/\s/.test(url);
}

/** "As of 21:40": a UTC stamp on the viewer's clock, one with its own zone as written, anything else as written. */
export function asOfLabel(raw: string): string {
  const text = raw.trim();
  const utc = text.length === 17 && text.endsWith("Z") ? `${text.slice(0, 16)}:00Z` : text;
  if (utc.endsWith("Z")) {
    const ms = Date.parse(utc);
    if (Number.isFinite(ms)) {
      const date = new Date(ms);
      return `As of ${twoDigits(date.getHours())}:${twoDigits(date.getMinutes())}`;
    }
  }
  const clock = text.split("T", 2)[1]?.slice(0, 5);
  const valid = clock && /^\d\d:\d\d$/.test(clock);
  return `As of ${valid ? clock : text}`;
}

function twoDigits(n: number): string {
  return String(n).padStart(2, "0");
}

/** The chart a fence body describes. Throws the reason when it is not one. */
export function parseChart(source: string): ChartData {
  const bytes = new TextEncoder().encode(source).length;
  if (bytes > MAX_BODY) {
    bad(`the body is ${Math.ceil(bytes / 1024)} KiB; the limit is ${MAX_BODY / 1024} KiB`);
  }
  let raw: unknown;
  try {
    raw = parse(source, { schema: "core", version: "1.2", prettyErrors: false });
  } catch (cause) {
    const message = cause instanceof Error ? cause.message : String(cause);
    throw new Error(`Invalid YAML: ${message.split("\n", 1)[0]}`, { cause });
  }
  if (!isRecord(raw)) bad("expected a map with title, start, step and series");

  const title = typeof raw.title === "string" ? raw.title.trim() : "";
  if (!title) bad("title is required");
  const kind = parseKind(raw.kind);
  const choice = (key: string, value: unknown, options: [string, string]): boolean => {
    if (value === undefined || value === null || value === options[0]) return false;
    if (value === options[1]) return true;
    bad(`${key} \`${String(value)}\` is not supported; use ${options[0]} or ${options[1]}`);
  };
  const horizontal =
    kind === "bar" && choice("orientation", raw.orientation, ["vertical", "horizontal"]);
  const stacked = kind === "bar" && choice("layout", raw.layout, ["grouped", "stacked"]);
  let area = false;
  if (raw.fill !== undefined && raw.fill !== null && raw.fill !== "none") {
    if (raw.fill !== "area") bad(`fill \`${String(raw.fill)}\` is not supported; use area`);
    if (kind !== "timeseries" && kind !== "line")
      bad("fill: area is for timeseries and line charts");
    area = true;
  }

  if (!Array.isArray(raw.series) || raw.series.length === 0) {
    bad("series is required: give at least one series with a name and values");
  }
  const rawSeries = raw.series.map((entry, index): ChartSeries => {
    if (!isRecord(entry) || typeof entry.name !== "string") {
      bad(`series[${index}] must be a map with a name and values`);
    }
    if (!Array.isArray(entry.values)) bad(`series \`${entry.name}\` needs a list of values`);
    const values = entry.values.map((value, at) => {
      if (value === null) return null;
      if (typeof value !== "number") {
        bad(`series \`${entry.name}\` value ${at + 1} must be a number or null`);
      }
      return Number.isFinite(value) ? value : null;
    });
    const unit =
      kind === "stat" && typeof entry.unit === "string" ? parseUnit(entry.unit) : undefined;
    return unit ? { name: entry.name, values, unit } : { name: entry.name, values };
  });

  for (const s of rawSeries) {
    if (s.values.length === 0 && (kind === "stat" || s.name === rawSeries[0]!.name)) {
      bad(`series \`${s.name}\` has no values`);
    }
    if (s.values.length > MAX_VALUES) {
      bad(
        `series \`${s.name}\` has ${s.values.length} values; the limit is ${MAX_VALUES}, so widen the step`,
      );
    }
  }
  const count = rawSeries[0]!.values.length;

  let times: number[] = [];
  let categories: string[] = [];
  let edges: number[] = [];
  let axis: string | undefined;
  if (kind === "timeseries") {
    times = timeAxis(raw, count, rawSeries[0]!.name);
    axis = "the time axis";
  } else if (kind === "bar" || kind === "line") {
    if (raw.categories === undefined || raw.categories === null) {
      bad(`categories is required for a ${kind} chart: one label per value`);
    }
    if (!Array.isArray(raw.categories)) bad("categories must be a list of labels");
    categories = raw.categories.map((value) => {
      if (typeof value === "string") return value;
      if (typeof value === "number" || typeof value === "boolean") return String(value);
      bad("each category must be a label: text or a number");
    });
    if (categories.length !== count) {
      bad(
        `categories has ${categories.length} entries but series \`${rawSeries[0]!.name}\` has ${count} values`,
      );
    }
    axis = "categories";
  } else if (kind === "histogram") {
    if (rawSeries.length > 1) bad("a histogram draws one series; put another in its own chart");
    if (raw.edges === undefined || raw.edges === null) {
      bad("edges is required for a histogram: the bin edges, one more than the values");
    }
    const given = raw.edges;
    if (
      !Array.isArray(given) ||
      !given.every(finite) ||
      given.some((e, i) => i > 0 && e <= given[i - 1]!)
    ) {
      bad("edges must be numbers in ascending order");
    }
    if (given.length !== count + 1) {
      bad(
        `edges has ${given.length} entries but series \`${rawSeries[0]!.name}\` has ${count} values; give one more edge than values`,
      );
    }
    edges = given;
  }
  if (kind === "bar" || kind === "line" || kind === "histogram") {
    if (count > MAX_CATEGORIES)
      bad(`the chart has ${count} categories; the limit is ${MAX_CATEGORIES}`);
  }
  if (axis !== undefined) {
    for (const s of rawSeries) {
      if (s.values.length !== count) {
        bad(`series \`${s.name}\` has ${s.values.length} values but ${axis} has ${count}`);
      }
    }
  }
  if (stacked) {
    for (const s of rawSeries) {
      const negative = s.values.find((v) => v !== null && v < 0);
      if (negative !== undefined) {
        bad(`stacked bars need values of 0 or more; series \`${s.name}\` has ${negative}`);
      }
    }
  }

  const thresholds: ChartThreshold[] = [];
  if (raw.thresholds !== undefined && raw.thresholds !== null) {
    if (!Array.isArray(raw.thresholds)) bad("thresholds must be a list of values and labels");
    if (raw.thresholds.length > 0 && kind !== "timeseries" && kind !== "line" && kind !== "bar") {
      bad("thresholds are for timeseries, line and bar charts");
    }
    if (raw.thresholds.length > MAX_THRESHOLDS) {
      bad(`${raw.thresholds.length} thresholds; the limit is ${MAX_THRESHOLDS}`);
    }
    for (const entry of raw.thresholds) {
      if (!isRecord(entry) || !finite(entry.value)) bad("a threshold's value must be a number");
      thresholds.push(
        typeof entry.label === "string"
          ? { value: entry.value, label: entry.label }
          : { value: entry.value },
      );
    }
  }

  const links: ChartLink[] = [];
  if (raw.links !== undefined && raw.links !== null) {
    if (!Array.isArray(raw.links)) bad("links must be a list of labels and urls");
    for (const entry of raw.links) {
      if (!isRecord(entry) || typeof entry.label !== "string" || typeof entry.url !== "string") {
        bad("each link needs a label and a url");
      }
      if (!isWebUrl(entry.url)) bad(`link \`${entry.label}\` must be an http or https URL`);
      links.push({ label: entry.label, url: entry.url });
    }
  }

  const unit = parseUnit(typeof raw.unit === "string" ? raw.unit : "");
  if (kind === "histogram") categories = binLabels(edges, unit);
  const asOf = raw.as_of === undefined || raw.as_of === null ? undefined : String(raw.as_of);
  return {
    title,
    kind,
    horizontal,
    stacked,
    unit,
    asOf: asOf === undefined ? undefined : asOfLabel(asOf),
    area,
    times,
    categories,
    edges,
    thresholds,
    series: rawSeries.slice(0, MAX_SERIES),
    moreSeries: Math.max(0, rawSeries.length - MAX_SERIES),
    links,
  };
}

function parseKind(value: unknown): ChartKind {
  if (value === undefined || value === null) return "timeseries";
  const kind = KINDS.find((k) => k === value);
  if (!kind) bad(`kind \`${String(value)}\` is not supported; use ${KINDS.join(", ")}`);
  return kind;
}

function timeAxis(raw: Record<string, unknown>, count: number, first: string): number[] {
  const hasStart = raw.start !== undefined && raw.start !== null;
  const hasStep = raw.step !== undefined && raw.step !== null;
  const hasTimes = raw.times !== undefined && raw.times !== null;
  if (hasStart && hasStep && !hasTimes) {
    const { start, step } = raw;
    if (!finite(step) || step <= 0) bad("step must be above 0");
    if (!finite(start)) bad("start must be a number of unix seconds");
    return Array.from({ length: count }, (_, i) => start + step * i);
  }
  if (!hasStart && !hasStep && hasTimes) {
    const given = raw.times;
    if (!Array.isArray(given)) bad("times must be a list of unix seconds");
    if (!given.every(finite) || given.some((t, i) => i > 0 && t <= given[i - 1]!)) {
      bad("times must be unix seconds in ascending order");
    }
    if (given.length !== count) {
      bad(`times has ${given.length} entries but series \`${first}\` has ${count} values`);
    }
    return given;
  }
  if (hasTimes && (hasStart || hasStep)) bad("give either start and step, or times, not both");
  bad("give start and step, or times, so the values have a time");
}

/** "0 ms to 50 ms" per bin, at the decimals the narrowest bin needs. */
function binLabels(edges: number[], unit: Unit): string[] {
  let step = Number.POSITIVE_INFINITY;
  for (let i = 1; i < edges.length; i++) step = Math.min(step, edges[i]! - edges[i - 1]!);
  return edges
    .slice(1)
    .map((edge, i) => `${formatValue(unit, edges[i]!, step)} to ${formatValue(unit, edge, step)}`);
}

/** The unit of the values: a histogram's unit is its edges', and its values are counts. */
export function valueUnit(chart: ChartData): Unit {
  return chart.kind === "histogram" ? { kind: "none" } : chart.unit;
}

/** The value range widened to every threshold, so a limit the data has not reached stays in view. */
export function withThresholds(
  range: [number, number],
  thresholds: ChartThreshold[],
): [number, number] {
  return thresholds.reduce<[number, number]>(
    ([lo, hi], t) => [Math.min(lo, t.value), Math.max(hi, t.value)],
    range,
  );
}

/** The index runs of values between gaps: a line breaks at each gap. */
export function runs(values: (number | null)[]): number[][] {
  const out: number[][] = [];
  let open = false;
  values.forEach((value, i) => {
    if (value === null) {
      open = false;
    } else if (open) {
      out[out.length - 1]!.push(i);
    } else {
      out.push([i]);
      open = true;
    }
  });
  return out;
}

/**
 * The smallest and largest value of the series not in hidden, at indices from to to inclusive, or
 * undefined when every such value is a gap.
 */
export function valueRange(
  series: ChartSeries[],
  hidden: ReadonlySet<number> = new Set(),
  from = 0,
  to = Number.POSITIVE_INFINITY,
): [number, number] | undefined {
  let range: [number, number] | undefined;
  for (const [index, s] of series.entries()) {
    if (hidden.has(index)) continue;
    for (const v of s.values.slice(from, to + 1)) {
      if (v === null) continue;
      range = range ? [Math.min(range[0], v), Math.max(range[1], v)] : [v, v];
    }
  }
  return range;
}

// Units

export function parseUnit(text: string): Unit {
  const t = text.trim();
  switch (t) {
    case "":
      return { kind: "none" };
    case "reqps":
      return { kind: "custom", text: "req/s" };
    case "percent":
    case "%":
      return { kind: "percent" };
    case "ms":
      return { kind: "ms" };
    case "s":
      return { kind: "s" };
    case "bytes":
      return { kind: "bytes" };
    default:
      return { kind: "custom", text: t };
  }
}

/** The header's unit text. */
export function unitLabel(unit: Unit): string | undefined {
  switch (unit.kind) {
    case "none":
      return undefined;
    case "custom":
      return unit.text;
    case "percent":
      return "%";
    case "ms":
      return "ms";
    case "s":
      return "s";
    case "bytes":
      return "bytes";
  }
}

/** value with as many decimals as step needs, trailing zeros dropped. */
export function formatNumber(value: number, step: number): string {
  let decimals = 0;
  if (Number.isFinite(step) && step > 0) {
    for (let d = 0; d <= 6; d++) {
      const scaled = step * 10 ** d;
      const fract = scaled - Math.floor(scaled);
      if (Math.min(fract, 1 - fract) < 1e-6) {
        decimals = d;
        break;
      }
    }
  }
  let text = value.toFixed(decimals);
  if (text.includes(".")) text = text.replace(/0+$/, "").replace(/\.$/, "");
  return text === "-0" ? "0" : text;
}

function compact(value: number, step: number): string {
  for (const [size, suffix] of [
    [1e9, "G"],
    [1e6, "M"],
    [1e3, "k"],
  ] as const) {
    if (Math.abs(value) >= size) return `${formatNumber(value / size, step / size)}${suffix}`;
  }
  return formatNumber(value, step);
}

/** value as an axis label. step is the gap between ticks: it sets how many decimals a label needs. */
export function formatValue(unit: Unit, value: number, step: number): string {
  switch (unit.kind) {
    case "none":
      return compact(value, step);
    case "custom":
      return `${compact(value, step)} ${unit.text}`;
    case "percent":
      return `${formatNumber(value, step)}%`;
    case "ms":
      return Math.abs(value) >= 1000
        ? `${formatNumber(value / 1000, step / 1000)} s`
        : `${formatNumber(value, step)} ms`;
    case "s": {
      for (const [size, name] of [
        [86400, "d"],
        [3600, "h"],
        [60, "min"],
        [1, "s"],
      ] as const) {
        if (Math.abs(value) >= size) return `${formatNumber(value / size, step / size)} ${name}`;
      }
      return `${formatNumber(value * 1000, step * 1000)} ms`;
    }
    case "bytes": {
      const names = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
      let size = 1;
      let index = 0;
      while (index + 1 < names.length && Math.abs(value) >= size * 1024) {
        size *= 1024;
        index += 1;
      }
      return `${formatNumber(value / size, step / size)} ${names[index]}`;
    }
  }
}

// Axes

export interface YAxis {
  ticks: number[];
  step: number;
}

/** The nearest 1, 2, 5 or 10 times a power of ten that is not below raw. */
export function niceStep(raw: number): number {
  if (!(Number.isFinite(raw) && raw > 0)) return 1;
  const base = 10 ** Math.floor(Math.log10(raw));
  const fraction = raw / base;
  const nice = fraction <= 1 ? 1 : fraction <= 2 ? 2 : fraction <= 5 ? 5 : 10;
  return nice * base;
}

/** Ticks for values from lo to hi, about target of them. An area, or data near zero, starts at zero. */
export function yAxis(lowest: number, highest: number, area: boolean, target: number): YAxis {
  let lo = Math.min(lowest, highest);
  let hi = Math.max(lowest, highest);
  if (lo >= 0 && (area || lo <= hi / 2)) lo = 0;
  if (hi <= 0 && area) hi = 0;
  if (hi <= lo) {
    const pad = lo === 0 ? 1 : Math.abs(lo) * 0.1;
    hi = lo + pad;
    if (lo !== 0) lo -= pad;
  }
  const step = niceStep((hi - lo) / Math.max(target, 1));
  const first = Math.floor(lo / step);
  const last = Math.ceil(hi / step);
  // A span too wide for a double makes the step 1, and the ticks between would never end: show the two ends.
  if (!(last - first <= 10 * Math.max(target, 1))) return { ticks: [lo, hi], step: hi - lo };
  const ticks: number[] = [];
  for (let k = first; k <= last; k++) ticks.push(k * step);
  return { ticks, step };
}

/** Tick spacings in seconds: 1, 5, 15 and 30 minutes, 1, 3, 6 and 12 hours, 1, 2 and 7 days. Past those, a nice number of weeks. */
const INTERVALS = [60, 300, 900, 1800, 3600, 10800, 21600, 43200, 86400, 172800, 604800];

/** The smallest spacing that gives at most target ticks over span seconds. */
export function timeInterval(span: number, target: number): number {
  const t = Math.max(target, 1);
  const week = INTERVALS[INTERVALS.length - 1]!;
  return INTERVALS.find((interval) => span / interval <= t) ?? week * niceStep(span / t / week);
}

/** Ticks at multiples of the spacing on the clock offset seconds ahead of UTC. */
export function timeTicks(
  start: number,
  end: number,
  target: number,
  offset: number,
): { ticks: number[]; interval: number } {
  const interval = timeInterval(end - start, target);
  const first = Math.ceil((start + offset) / interval);
  const last = Math.floor((end + offset) / interval);
  const ticks: number[] = [];
  for (let k = first; k <= last; k++) ticks.push(k * interval - offset);
  return { ticks, interval };
}

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** An x tick's label on the clock offset seconds ahead of UTC: "MMM D" for whole-day spacing and at midnight, else "HH:MM". */
export function timeLabel(seconds: number, interval: number, offset: number): string {
  const shifted = seconds + offset;
  const intoDay = ((shifted % 86400) + 86400) % 86400;
  if (interval >= 86400 || intoDay === 0) {
    const date = new Date(shifted * 1000);
    return `${MONTHS[date.getUTCMonth()]} ${date.getUTCDate()}`;
  }
  return `${twoDigits(Math.floor(intoDay / 3600))}:${twoDigits(Math.floor((intoDay % 3600) / 60))}`;
}

/** Seconds the viewer's clock is ahead of UTC at a unix time. */
export function localOffset(seconds: number): number {
  return -new Date(seconds * 1000).getTimezoneOffset() * 60;
}

/** A tooltip or table time: date and clock on the viewer's clock. */
export function fullTimeLabel(seconds: number): string {
  const date = new Date(seconds * 1000);
  return `${MONTHS[date.getMonth()]} ${date.getDate()} ${twoDigits(date.getHours())}:${twoDigits(date.getMinutes())}`;
}

// Interaction math

/** The index in times nearest to a time, within [from, to] inclusive. */
export function nearestIndex(
  times: number[],
  time: number,
  from = 0,
  to = times.length - 1,
): number {
  let best = from;
  for (let i = from; i <= to; i++) {
    if (Math.abs(times[i]! - time) < Math.abs(times[best]! - time)) best = i;
  }
  return best;
}

/** The time at an x pixel in a plot that spans [t0, t1] over width pixels, clamped to the plot. */
export function timeAt(x: number, width: number, t0: number, t1: number): number {
  if (width <= 0) return t0;
  const fraction = Math.min(1, Math.max(0, x / width));
  return t0 + (t1 - t0) * fraction;
}

/**
 * The index range a drag from x0 to x1 selects, or undefined when it holds fewer than two values
 * (a click, or a drag too small to zoom into).
 */
export function zoomRange(
  times: number[],
  view: [number, number],
  width: number,
  x0: number,
  x1: number,
): [number, number] | undefined {
  const [from, to] = view;
  const a = timeAt(Math.min(x0, x1), width, times[from]!, times[to]!);
  const b = timeAt(Math.max(x0, x1), width, times[from]!, times[to]!);
  const lo = nearestIndex(times, a, from, to);
  const hi = nearestIndex(times, b, from, to);
  return hi - lo >= 1 ? [lo, hi] : undefined;
}

/** Keyboard crosshair moves, within the viewed range. */
export function stepIndex(
  current: number | undefined,
  key: string,
  view: [number, number],
): number | undefined {
  const [from, to] = view;
  switch (key) {
    case "ArrowLeft":
      return current === undefined ? to : Math.max(from, current - 1);
    case "ArrowRight":
      return current === undefined ? from : Math.min(to, current + 1);
    case "Home":
      return from;
    case "End":
      return to;
    default:
      return undefined;
  }
}

/** Visible series after a legend click: a plain click toggles one, Alt solos it, Alt again shows all. */
export function toggleHidden(
  hidden: ReadonlySet<number>,
  index: number,
  count: number,
  solo: boolean,
): Set<number> {
  if (!solo) {
    const next = new Set(hidden);
    if (!next.delete(index)) next.add(index);
    return next;
  }
  const alone = hidden.size === count - 1 && !hidden.has(index);
  if (alone) return new Set();
  return new Set(Array.from({ length: count }, (_, i) => i).filter((i) => i !== index));
}

// Axes in a stepping unit

/**
 * The size of the unit top reads in, and its name, for units that step up (bytes to KiB, seconds to
 * minutes). An axis writes every tick in its top tick's unit, so "50 s" never sits beside "2 min".
 */
function unitStep(unit: Unit, top: number): [number, string] | undefined {
  const t = Math.abs(top);
  switch (unit.kind) {
    case "ms":
      return t >= 1000 ? [1000, "s"] : [1, "ms"];
    case "s": {
      const steps: [number, string][] = [
        [86400, "d"],
        [3600, "h"],
        [60, "min"],
        [1, "s"],
      ];
      return steps.find(([size]) => t >= size) ?? [0.001, "ms"];
    }
    case "bytes": {
      const names = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
      let index = names.length - 1;
      while (index > 0 && t < 1024 ** index) index -= 1;
      return [1024 ** index, names[index]!];
    }
    default:
      return undefined;
  }
}

/** The step size an axis reaching top counts in: nice steps are nice in this size (1 KiB, 1 min). */
export function axisSize(unit: Unit, top: number): number {
  return unitStep(unit, top)?.[0] ?? 1;
}

/** value as an axis label on an axis whose largest tick is top, in that tick's unit. */
export function formatAxis(unit: Unit, value: number, step: number, top: number): string {
  const scale = unitStep(unit, top);
  if (!scale) return formatValue(unit, value, step);
  return `${formatNumber(value / scale[0], step / scale[0])} ${scale[1]}`;
}

/** yAxis with steps nice in the unit the range reads in: whole KiB or minutes, not 97.65625 KiB. */
export function valueAxis(
  lo: number,
  hi: number,
  area: boolean,
  target: number,
  unit: Unit,
): YAxis {
  const size = axisSize(unit, Math.max(Math.abs(lo), Math.abs(hi)));
  const axis = yAxis(lo / size, hi / size, area, target);
  return { ticks: axis.ticks.map((t) => t * size), step: axis.step * size };
}

/** Each tick's label in unit, all in the top tick's unit. */
export function axisLabels(axis: YAxis, unit: Unit): string[] {
  const top = axis.ticks.reduce((max, t) => Math.max(max, Math.abs(t)), 0);
  return axis.ticks.map((t) => formatAxis(unit, t, axis.step, top));
}

/** A threshold label's baseline for a line at y: always above it, so it never sits on the data under it. */
export function thresholdLabelY(y: number): number {
  return y - 4;
}

/** The caption's cap height over its baseline plus air, which the label over a threshold needs. */
const THRESHOLD_LABEL_ROOM = 17;

/**
 * The plot's top margin, grown from top so the label over each labelled threshold fits in the SVG.
 * y gives a value's pixel down a plot that does not change height with the margin.
 */
export function thresholdHeadroom(
  top: number,
  thresholds: ChartThreshold[],
  y: (value: number) => number,
): number {
  return thresholds.reduce(
    (room, t) => (t.label ? Math.max(room, THRESHOLD_LABEL_ROOM - y(t.value)) : room),
    top,
  );
}

// Band axes: bars, a line over categories, histogram bins

/** The thickest a bar draws; the rest of its band is air. */
export const MAX_BAR = 24;
/** The surface gap between touching bars, segments and bins. */
export const GAP = 2;
/** The share of a band a group of bars may fill. */
const GROUP_SHARE = 0.8;
/** A horizontal bar chart's row per category, so long lists grow the card instead of thinning the bars. */
export const BAND_ROW = 26;

/** The band under a point at pixels along an axis length long cut into count bands, or undefined off it. */
export function bandAt(starts: number[], length: number, at: number): number | undefined {
  const count = starts.length - 1;
  if (count <= 0 || length <= 0 || at < 0 || at >= length) return undefined;
  const share = at / length;
  const index = starts.slice(1).findIndex((end) => share < end);
  return index === -1 ? count - 1 : index;
}

/**
 * Where each band starts along the band axis as a share of its length, then 1 for the end.
 * Categories share the axis equally; a histogram's bins are as wide as their edges are apart, so
 * the axis reads as a linear scale of the measure.
 */
export function bandStarts(chart: ChartData): number[] {
  const edges = chart.edges;
  const first = edges[0];
  const last = edges[edges.length - 1];
  if (chart.kind === "histogram" && first !== undefined && last !== undefined && last > first) {
    return edges.map((e) => (e - first) / (last - first));
  }
  const count = Math.max(1, chart.categories.length);
  return Array.from({ length: chart.categories.length + 1 }, (_, i) => i / count);
}

/**
 * Which edge labels to draw, centred at at with widths widths, so none overlaps the one before.
 * The last edge wins over a neighbour that would crowd it, so the axis always shows where it ends.
 */
export function edgeLabels(at: number[], widths: number[], gap: number): number[] {
  const fits = (a: number, b: number) => at[b]! - widths[b]! / 2 >= at[a]! + widths[a]! / 2 + gap;
  const shown: number[] = [];
  for (let i = 0; i < at.length; i++) {
    const prev = shown[shown.length - 1];
    if (prev === undefined || fits(prev, i)) shown.push(i);
  }
  const last = at.length - 1;
  if (at.length > 1 && shown[shown.length - 1] !== last) {
    while (shown.length > 1 && !fits(shown[shown.length - 1]!, last)) shown.pop();
    shown.push(last);
  }
  return shown;
}

/**
 * Where bars bars side by side sit in a band band px long: the first bar's offset from the band's
 * start and each bar's thickness. Bins fill their band less the gap; bars cap at MAX_BAR.
 */
export function slots(band: number, bars: number, bins: boolean): [number, number] {
  const n = Math.max(1, bars);
  if (bins) return [GAP / 2, Math.max(1, band - GAP)];
  const room = band * GROUP_SHARE - GAP * (n - 1);
  const width = Math.min(MAX_BAR, Math.max(1, room / n));
  const group = width * n + GAP * (n - 1);
  return [(band - group) / 2, width];
}

/** Show every nth label so labels widest px wide stay apart on bands band px long. */
export function labelEvery(band: number, widest: number, gap: number): number {
  if (band <= 0) return 1;
  return Math.max(1, Math.ceil((widest + gap) / band));
}

/**
 * The value range a band plot spans for the shown series: stacks to their tallest total, bars from
 * zero, and every threshold in view.
 */
export function bandRange(
  chart: ChartData,
  hidden: ReadonlySet<number> = new Set(),
): [number, number] | undefined {
  let range: [number, number] | undefined;
  if (chart.stacked) {
    const shown = chart.series.filter((_, i) => !hidden.has(i));
    if (!shown.some((s) => s.values.some((v) => v !== null))) return undefined;
    let top = 0;
    for (let at = 0; at < chart.categories.length; at++) {
      top = Math.max(
        top,
        shown.reduce((sum, s) => sum + (s.values[at] ?? 0), 0),
      );
    }
    range = [0, top];
  } else {
    range = valueRange(chart.series, hidden);
  }
  if (!range) return undefined;
  if (chart.kind !== "line" || chart.area) range = [Math.min(range[0], 0), Math.max(range[1], 0)];
  return withThresholds(range, chart.thresholds);
}

/** The table's first column: what each row is. */
export function axisName(chart: ChartData): string {
  if (chart.kind === "timeseries") return "Time";
  return chart.kind === "histogram" ? "Bin" : "Category";
}

/** A stat tile's figure: the last value that is not a gap. */
export function currentValue(series: ChartSeries): number | null {
  for (let i = series.values.length - 1; i >= 0; i--) {
    if (series.values[i] !== null) return series.values[i]!;
  }
  return null;
}
