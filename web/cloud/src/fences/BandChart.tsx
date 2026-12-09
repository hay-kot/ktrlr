import { For, Show, createMemo, createSignal, onSettled } from "solid-js";
import {
  BAND_ROW,
  type ChartData,
  axisLabels,
  axisName,
  bandAt,
  bandStarts,
  edgeLabels,
  bandRange,
  formatValue,
  labelEvery,
  runs,
  slots,
  thresholdHeadroom,
  thresholdLabelY,
  valueAxis,
  valueUnit,
} from "./chart";
import { ChartHead, ChartLegend } from "./ChartParts";

const PLOT_HEIGHT = 220;
const MARGIN = { left: 56, right: 14, top: 8, bottom: 24 };
const Y_TICK_SPACING = 44;
const X_TICK_SPACING = 84;
const BAR_RADIUS = 4;
/** Approximate tick-text width per character, for thinning labels without measuring the DOM. */
const CHAR_WIDTH = 6.5;
/** The widest a horizontal chart's category labels take, as a share of the card. */
const LABEL_SHARE = 0.4;

/** A bar chart (either way up, grouped or stacked), a line over categories, or a histogram. */
export function BandChart(props: { data: ChartData }) {
  const count = () => props.data.categories.length;
  const horizontal = () => props.data.horizontal;
  const [width, setWidth] = createSignal(640);
  const [hover, setHover] = createSignal<number>();
  const [hidden, setHidden] = createSignal<ReadonlySet<number>>(new Set());
  const [table, setTable] = createSignal(false);
  let card!: HTMLElement;

  onSettled(() => {
    const measure = new ResizeObserver(() => setWidth(card.clientWidth));
    measure.observe(card);
    setWidth(card.clientWidth);
    return () => measure.disconnect();
  });

  const height = () =>
    horizontal() ? Math.max(PLOT_HEIGHT, count() * BAND_ROW + 24) : PLOT_HEIGHT;
  const labelled = () => props.data.thresholds.some((t) => t.label);
  const margin = () => {
    if (!horizontal()) return MARGIN;
    const widest = Math.max(...props.data.categories.map((c) => c.length * CHAR_WIDTH));
    return {
      left: Math.min(widest, width() * LABEL_SHARE) + 12,
      right: 24,
      top: labelled() ? 18 : 4,
      bottom: 24,
    };
  };
  const plotWidth = () => Math.max(40, width() - margin().left - margin().right);
  const plotHeight = () => height() - (horizontal() ? margin().top : 0);
  const bandLength = () => (horizontal() ? plotHeight() : plotWidth());
  const band = () => bandLength() / Math.max(1, count());
  const starts = createMemo(() => bandStarts(props.data));
  /** Band index's start and length in pixels. */
  const bandSpan = (index: number): [number, number] => {
    const s = starts();
    return [s[index]! * bandLength(), (s[index + 1]! - s[index]!) * bandLength()];
  };
  const bandCentre = (index: number) => {
    const [start, length] = bandSpan(index);
    return start + length / 2;
  };
  const shown = () => props.data.series.flatMap((_, i) => (hidden().has(i) ? [] : [i]));
  const unit = () => valueUnit(props.data);

  let lastRange: [number, number] | undefined;
  const axis = createMemo(() => {
    const range = bandRange(props.data, hidden()) ?? lastRange ?? [0, 1];
    lastRange = range;
    const span = horizontal() ? plotWidth() : plotHeight();
    const target = Math.max(2, Math.round(span / (horizontal() ? X_TICK_SPACING : Y_TICK_SPACING)));
    return valueAxis(
      range[0],
      range[1],
      props.data.kind !== "line" || props.data.area,
      target,
      unit(),
    );
  });
  const labels = createMemo(() => axisLabels(axis(), unit()));
  const lo = () => axis().ticks[0]!;
  const hi = () => axis().ticks[axis().ticks.length - 1]!;
  /** A value's pixel on the value axis: up a vertical plot, right along a horizontal one. */
  const v = (value: number) => {
    const share = (value - lo()) / (hi() - lo());
    return horizontal() ? share * plotWidth() : plotHeight() - share * plotHeight();
  };
  /** A rectangle from b0 along the band axis, thick px thick, between two value pixels. */
  const rect = (b0: number, thick: number, v0: number, v1: number) =>
    horizontal()
      ? { x: Math.min(v0, v1), y: b0, width: Math.abs(v1 - v0), height: thick }
      : { x: b0, y: Math.min(v0, v1), width: thick, height: Math.abs(v1 - v0) };

  const bars = createMemo(() => {
    const out: { x: number; y: number; width: number; height: number; i: number; d: string }[] = [];
    if (props.data.kind === "line") return out;
    const zero = v(0);
    for (let at = 0; at < count(); at++) {
      const [start, length] = bandSpan(at);
      const [offset, thick] = slots(
        length,
        props.data.stacked ? 1 : shown().length,
        props.data.kind === "histogram",
      );
      const b0 = start + offset;
      if (props.data.stacked) {
        const parts = shown().flatMap((i) => {
          const value = props.data.series[i]!.values[at];
          return value !== null && value !== undefined && value > 0 ? [[i, value] as const] : [];
        });
        let sum = 0;
        parts.forEach(([i, value], n) => {
          const from = v(sum);
          sum += value;
          let to = v(sum);
          to = horizontal() ? Math.max(from, to - 2) : Math.min(from, to + 2);
          const r = rect(b0, thick, from, to);
          out.push({ ...r, i, d: barPath(r, n === parts.length - 1 ? BAR_RADIUS : 0, true) });
        });
        continue;
      }
      shown().forEach((i, slot) => {
        const value = props.data.series[i]!.values[at];
        if (value === null || value === undefined) return;
        const end = v(value);
        const r = rect(b0 + slot * (thick + 2), thick, zero, end);
        out.push({ ...r, i, d: barPath(r, BAR_RADIUS, value >= 0) });
      });
    }
    return out;
  });

  /** A bar with its data end rounded: away from the baseline. */
  const barPath = (
    r: { x: number; y: number; width: number; height: number },
    radius: number,
    up: boolean,
  ) => {
    const rad = Math.min(radius, r.width / 2, r.height / 2);
    const { x, y, width: w, height: h } = r;
    if (rad <= 0) return `M${x} ${y}h${w}v${h}h${-w}Z`;
    if (!horizontal() && up)
      return `M${x} ${y + h}V${y + rad}Q${x} ${y} ${x + rad} ${y}H${x + w - rad}Q${x + w} ${y} ${x + w} ${y + rad}V${y + h}Z`;
    if (!horizontal())
      return `M${x} ${y}V${y + h - rad}Q${x} ${y + h} ${x + rad} ${y + h}H${x + w - rad}Q${x + w} ${y + h} ${x + w} ${y + h - rad}V${y}Z`;
    if (up)
      return `M${x} ${y}H${x + w - rad}Q${x + w} ${y} ${x + w} ${y + rad}V${y + h - rad}Q${x + w} ${y + h} ${x + w - rad} ${y + h}H${x}Z`;
    return `M${x + w} ${y}H${x + rad}Q${x} ${y} ${x} ${y + rad}V${y + h - rad}Q${x} ${y + h} ${x + rad} ${y + h}H${x + w}Z`;
  };

  const lines = createMemo(() => {
    if (props.data.kind !== "line") return [];
    return shown().map((i) => {
      const values = props.data.series[i]!.values;
      return {
        i,
        runs: runs(values).map((run) => {
          const points = run.map((at) => ({ x: bandCentre(at), y: v(values[at]!) }));
          const line = points
            .map((p, n) => `${n ? "L" : "M"}${p.x.toFixed(1)} ${p.y.toFixed(1)}`)
            .join("");
          const first = points[0]!;
          const last = points[points.length - 1]!;
          return {
            points,
            line,
            area: `${line}L${last.x.toFixed(1)} ${plotHeight()}L${first.x.toFixed(1)} ${plotHeight()}Z`,
          };
        }),
      };
    });
  });

  /** Category names along the band axis, thinned so they stay apart; a histogram labels its edges. */
  const bandLabels = createMemo(() => {
    if (props.data.kind === "histogram") {
      let step = Number.POSITIVE_INFINITY;
      const edges = props.data.edges;
      for (let i = 1; i < edges.length; i++) step = Math.min(step, edges[i]! - edges[i - 1]!);
      const texts = edges.map((e) => formatValue(props.data.unit, e, step));
      const at = starts().map((s) => s * bandLength());
      const kept = edgeLabels(
        at,
        texts.map((t) => t.length * CHAR_WIDTH),
        8,
      );
      return kept.map((i) => ({ at: at[i]!, text: texts[i]! }));
    }
    if (horizontal()) {
      const room = Math.max(1, Math.floor((margin().left - 12) / CHAR_WIDTH));
      return props.data.categories.map((text, i) => ({
        at: bandCentre(i),
        text: text.length > room ? `${text.slice(0, Math.max(1, room - 1))}…` : text,
      }));
    }
    const widest = Math.min(
      120,
      Math.max(...props.data.categories.map((c) => c.length * CHAR_WIDTH)),
    );
    const every = labelEvery(band(), widest, 8);
    return props.data.categories.flatMap((text, i) =>
      i % every === 0 ? [{ at: bandCentre(i), text }] : [],
    );
  });

  const format = (value: number | null | undefined) =>
    value === null || value === undefined ? "-" : formatValue(unit(), value, axis().step / 10);

  const readout = createMemo(() => {
    const index = hover();
    if (index === undefined) return undefined;
    const rows = shown().map((i) => ({
      i,
      name: props.data.series[i]!.name,
      value: props.data.series[i]!.values[index] ?? null,
    }));
    const total =
      props.data.stacked && rows.length > 1
        ? rows.reduce((sum, r) => sum + (r.value ?? 0), 0)
        : undefined;
    const [start, length] = bandSpan(index);
    return { index, at: start + length / 2, rows, total };
  });

  const onPointerMove = (event: PointerEvent) => {
    const box = (event.currentTarget as Element).getBoundingClientRect();
    const at = horizontal() ? event.clientY - box.top : event.clientX - box.left;
    setHover(bandAt(starts(), bandLength(), at));
  };

  const onKeyDown = (event: KeyboardEvent) => {
    const last = count() - 1;
    const current = hover();
    const back = event.key === "ArrowLeft" || (horizontal() && event.key === "ArrowUp");
    const forward = event.key === "ArrowRight" || (horizontal() && event.key === "ArrowDown");
    let next: number | undefined;
    if (event.key === "Escape") return setHover(undefined);
    if (back) next = current === undefined ? last : Math.max(0, current - 1);
    else if (forward) next = current === undefined ? 0 : Math.min(last, current + 1);
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = last;
    else return;
    event.preventDefault();
    setHover(next);
  };

  const top = () =>
    horizontal() ? margin().top : thresholdHeadroom(MARGIN.top, props.data.thresholds, v);
  const svgHeight = () => height() + (horizontal() ? 0 : top()) + margin().bottom;
  const showLegend = () => props.data.series.length > 1 || props.data.moreSeries > 0;

  return (
    <section
      class="fence fence-chart"
      ref={(el) => (card = el)}
      tabindex="0"
      aria-label={`Chart: ${props.data.title}`}
      onKeyDown={onKeyDown}
    >
      <ChartHead data={props.data} table={table()} onTable={() => setTable(!table())} />
      <Show
        when={!table()}
        fallback={
          <div class="chart-table-wrap" style={{ height: `${svgHeight()}px` }}>
            <table class="chart-table">
              <thead>
                <tr>
                  <th>{axisName(props.data)}</th>
                  <For each={props.data.series}>
                    {(series, i) => (
                      <th class={`chart-c${i() + 1}`}>
                        <span class="chart-key" />
                        {series.name}
                      </th>
                    )}
                  </For>
                </tr>
              </thead>
              <tbody>
                <For each={props.data.categories}>
                  {(category, row) => (
                    <tr>
                      <td>{category}</td>
                      <For each={props.data.series}>
                        {(series) => <td>{format(series.values[row()])}</td>}
                      </For>
                    </tr>
                  )}
                </For>
              </tbody>
            </table>
          </div>
        }
      >
        <div class="chart-box">
          <svg
            class="chart-svg"
            width={width()}
            height={svgHeight()}
            role="img"
            aria-label={props.data.title}
          >
            <g transform={`translate(${margin().left} ${top()})`}>
              <For each={axis().ticks}>
                {(tick, n) =>
                  horizontal() ? (
                    <>
                      <line class="chart-grid" x1={v(tick)} x2={v(tick)} y1="0" y2={plotHeight()} />
                      <text
                        class="chart-tick"
                        x={v(tick)}
                        y={plotHeight() + 16}
                        text-anchor="middle"
                      >
                        {labels()[n()]}
                      </text>
                    </>
                  ) : (
                    <>
                      <line class="chart-grid" x1="0" x2={plotWidth()} y1={v(tick)} y2={v(tick)} />
                      <text class="chart-tick" x="-8" y={v(tick)} text-anchor="end" dy="0.32em">
                        {labels()[n()]}
                      </text>
                    </>
                  )
                }
              </For>
              <For each={bandLabels()}>
                {(label) =>
                  horizontal() ? (
                    <text
                      class="chart-tick chart-category"
                      x="-8"
                      y={label.at}
                      text-anchor="end"
                      dy="0.32em"
                    >
                      {label.text}
                    </text>
                  ) : (
                    <text
                      class="chart-tick"
                      x={label.at}
                      y={plotHeight() + 16}
                      text-anchor="middle"
                    >
                      {label.text}
                    </text>
                  )
                }
              </For>
              <Show when={readout()}>
                {(r) =>
                  props.data.kind === "line" ? (
                    <line
                      class="chart-crosshair"
                      x1={r().at}
                      x2={r().at}
                      y1="0"
                      y2={plotHeight()}
                    />
                  ) : (
                    <rect
                      class="chart-selection"
                      {...rect(
                        ...bandSpan(r().index),
                        0,
                        horizontal() ? plotWidth() : plotHeight(),
                      )}
                    />
                  )
                }
              </Show>
              <For each={bars()}>
                {(bar) => <path class={`chart-bar chart-c${bar.i + 1}`} d={bar.d} />}
              </For>
              <For each={lines()}>
                {(series) => (
                  <g class={`chart-c${series.i + 1}`}>
                    <For each={series.runs}>
                      {(run) => (
                        <>
                          <Show when={props.data.area && run.points.length > 1}>
                            <path class="chart-area" d={run.area} />
                          </Show>
                          <path class="chart-line" d={run.line} />
                          <Show when={run.points.length === 1 || band() >= 14}>
                            <For each={run.points}>
                              {(p) => <circle class="chart-dot" cx={p.x} cy={p.y} r="2" />}
                            </For>
                          </Show>
                        </>
                      )}
                    </For>
                  </g>
                )}
              </For>
              <For each={props.data.thresholds}>
                {(t) =>
                  horizontal() ? (
                    <>
                      <line
                        class="chart-threshold"
                        x1={v(t.value)}
                        x2={v(t.value)}
                        y1="0"
                        y2={plotHeight()}
                      />
                      <Show when={t.label}>
                        <text class="chart-tick" x={v(t.value)} y="-6" text-anchor="middle">
                          {t.label}
                        </text>
                      </Show>
                    </>
                  ) : (
                    <>
                      <line
                        class="chart-threshold"
                        x1="0"
                        x2={plotWidth()}
                        y1={v(t.value)}
                        y2={v(t.value)}
                      />
                      <Show when={t.label}>
                        <text
                          class="chart-tick"
                          x={plotWidth() - 2}
                          y={thresholdLabelY(v(t.value))}
                          text-anchor="end"
                        >
                          {t.label}
                        </text>
                      </Show>
                    </>
                  )
                }
              </For>
              <rect
                class="chart-hit"
                width={plotWidth()}
                height={plotHeight()}
                onPointerMove={onPointerMove}
                onPointerLeave={() => setHover(undefined)}
              />
            </g>
          </svg>
          <Show when={readout()}>
            {(r) => (
              <div
                class="chart-tooltip"
                style={
                  horizontal()
                    ? {
                        top: `${margin().top + bandSpan(r().index)[0] + bandSpan(r().index)[1] + 2}px`,
                        right: "4px",
                      }
                    : {
                        top: `${top() + 4}px`,
                        ...(r().at > plotWidth() / 2
                          ? { right: `${width() - MARGIN.left - r().at + 12}px` }
                          : { left: `${MARGIN.left + r().at + 12}px` }),
                      }
                }
              >
                <div class="chart-tooltip-time">{props.data.categories[r().index]}</div>
                <For each={r().rows}>
                  {(row) => (
                    <div class="chart-tooltip-row">
                      <span class={`chart-key chart-c${row.i + 1}`} />
                      <span class="chart-tooltip-value">{format(row.value)}</span>
                      <span class="chart-tooltip-name">{row.name}</span>
                    </div>
                  )}
                </For>
                <Show when={r().total !== undefined}>
                  <div class="chart-tooltip-row">
                    <span class="chart-key chart-key-none" />
                    <span class="chart-tooltip-value">{format(r().total)}</span>
                    <span class="chart-tooltip-name">Total</span>
                  </div>
                </Show>
              </div>
            )}
          </Show>
        </div>
      </Show>
      <Show when={showLegend()}>
        <ChartLegend data={props.data} hidden={hidden()} setHidden={setHidden} />
      </Show>
    </section>
  );
}
