import { parse } from "yaml";

/** Series drawn; the rest fold into "N more series" (the palette has 8 slots). */
export const MAX_SERIES = 8;
/** Values in one series: about two per pixel on a wide pane. */
export const MAX_VALUES = 1500;
/** The fence body in bytes, so a document stays readable as text. */
export const MAX_BODY = 256 * 1024;

const KINDS = ["timeseries"];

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
}

export interface ChartLink {
  label: string;
  url: string;
}

export interface ChartData {
  title: string;
  unit: Unit;
  /** The header's "As of" text, ready to show. */
  asOf?: string;
  area: boolean;
  /** One unix second per value, ascending. */
  times: number[];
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
  if (raw.kind !== undefined && raw.kind !== null && !KINDS.includes(String(raw.kind))) {
    bad(`kind \`${String(raw.kind)}\` is not supported; use ${KINDS.join(", ")}`);
  }
  let area = false;
  if (raw.fill !== undefined && raw.fill !== null && raw.fill !== "none") {
    if (raw.fill !== "area") bad(`fill \`${String(raw.fill)}\` is not supported; use area`);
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
    return { name: entry.name, values };
  });

  const count = rawSeries[0]!.values.length;
  if (count === 0) bad(`series \`${rawSeries[0]!.name}\` has no values`);
  for (const s of rawSeries) {
    if (s.values.length > MAX_VALUES) {
      bad(
        `series \`${s.name}\` has ${s.values.length} values; the limit is ${MAX_VALUES}, so widen the step`,
      );
    }
  }

  const hasStart = raw.start !== undefined && raw.start !== null;
  const hasStep = raw.step !== undefined && raw.step !== null;
  const hasTimes = raw.times !== undefined && raw.times !== null;
  let times: number[];
  if (hasStart && hasStep && !hasTimes) {
    const { start, step } = raw;
    if (!finite(step) || step <= 0) bad("step must be above 0");
    if (!finite(start)) bad("start must be a number of unix seconds");
    times = Array.from({ length: count }, (_, i) => start + step * i);
  } else if (!hasStart && !hasStep && hasTimes) {
    const given = raw.times;
    if (!Array.isArray(given)) bad("times must be a list of unix seconds");
    if (!given.every(finite) || given.some((t, i) => i > 0 && t <= given[i - 1]!)) {
      bad("times must be unix seconds in ascending order");
    }
    if (given.length !== count) {
      bad(
        `times has ${given.length} entries but series \`${rawSeries[0]!.name}\` has ${count} values`,
      );
    }
    times = given;
  } else if (hasTimes && (hasStart || hasStep)) {
    bad("give either start and step, or times, not both");
  } else {
    bad("give start and step, or times, so the values have a time");
  }

  for (const s of rawSeries) {
    if (s.values.length !== count) {
      bad(`series \`${s.name}\` has ${s.values.length} values but the time axis has ${count}`);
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

  const asOf = raw.as_of === undefined || raw.as_of === null ? undefined : String(raw.as_of);
  return {
    title,
    unit: parseUnit(typeof raw.unit === "string" ? raw.unit : ""),
    asOf: asOf === undefined ? undefined : asOfLabel(asOf),
    area,
    times,
    series: rawSeries.slice(0, MAX_SERIES),
    moreSeries: Math.max(0, rawSeries.length - MAX_SERIES),
    links,
  };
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
