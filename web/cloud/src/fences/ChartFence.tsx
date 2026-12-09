import { For, Show, createMemo, createSignal, onSettled } from "solid-js";
import {
  type ChartData,
  formatValue,
  fullTimeLabel,
  localOffset,
  nearestIndex,
  runs,
  stepIndex,
  timeAt,
  timeLabel,
  timeTicks,
  toggleHidden,
  unitLabel,
  valueRange,
  yAxis,
  zoomRange,
} from "./chart";

const PLOT_HEIGHT = 220;
const MARGIN = { left: 56, right: 14, top: 8, bottom: 24 };
const Y_TICK_SPACING = 44;
const X_TICK_SPACING = 84;
/** A drag shorter than this many pixels is a click, not a zoom. */
const DRAG_THRESHOLD = 4;

export function ChartFence(props: { data: ChartData }) {
  const last = () => props.data.times.length - 1;
  const [width, setWidth] = createSignal(640);
  const [view, setView] = createSignal<[number, number]>([0, last()]);
  const [hover, setHover] = createSignal<number>();
  const [hidden, setHidden] = createSignal<ReadonlySet<number>>(new Set());
  const [table, setTable] = createSignal(false);
  const [drag, setDrag] = createSignal<{ from: number; to: number }>();
  let card!: HTMLElement;

  onSettled(() => {
    const measure = new ResizeObserver(() => setWidth(card.clientWidth));
    measure.observe(card);
    setWidth(card.clientWidth);
    return () => measure.disconnect();
  });

  const plotWidth = () => Math.max(40, width() - MARGIN.left - MARGIN.right);
  const t0 = () => props.data.times[view()[0]]!;
  const t1 = () => props.data.times[view()[1]]!;
  const zoomed = () => view()[0] !== 0 || view()[1] !== last();
  const isVisible = (index: number) => !hidden().has(index);

  const x = (index: number) => {
    const span = t1() - t0();
    return span === 0 ? plotWidth() / 2 : ((props.data.times[index]! - t0()) / span) * plotWidth();
  };

  // Like the app, the y range fits the shown series over the zoomed span. With every series hidden
  // it keeps the last range, so the empty plot does not jump.
  let lastRange: [number, number] | undefined;
  const axis = createMemo(() => {
    const [from, to] = view();
    const range = valueRange(props.data.series, hidden(), from, to) ?? lastRange ?? [0, 1];
    lastRange = range;
    const target = Math.max(2, Math.round(PLOT_HEIGHT / Y_TICK_SPACING));
    return yAxis(range[0], range[1], props.data.area, target);
  });
  const yMin = () => axis().ticks[0]!;
  const yMax = () => axis().ticks[axis().ticks.length - 1]!;
  const y = (value: number) => PLOT_HEIGHT - ((value - yMin()) / (yMax() - yMin())) * PLOT_HEIGHT;
  const baseline = () => y(Math.min(Math.max(0, yMin()), yMax()));

  const xTicks = createMemo(() => {
    const target = Math.max(1, Math.floor(plotWidth() / X_TICK_SPACING));
    const { ticks, interval } = timeTicks(t0(), t1(), target, localOffset(t0()));
    const offset = localOffset(t0());
    return ticks.map((t) => ({
      at: ((t - t0()) / (t1() - t0() || 1)) * plotWidth(),
      label: timeLabel(t, interval, offset),
    }));
  });

  const paths = createMemo(() =>
    props.data.series.map((series) => {
      const [from, to] = view();
      const inView = series.values.slice(from, to + 1);
      return runs(inView).map((run) => {
        const points = run.map((i) => ({ x: x(i + from), y: y(series.values[i + from]!) }));
        const line = points.map((p, i) => `${i ? "L" : "M"}${p.x.toFixed(1)} ${p.y.toFixed(1)}`);
        const first = points[0]!;
        const lastPoint = points[points.length - 1]!;
        return {
          single: points.length === 1 ? first : undefined,
          line: line.join(""),
          area: `${line.join("")}L${lastPoint.x.toFixed(1)} ${baseline().toFixed(1)}L${first.x.toFixed(1)} ${baseline().toFixed(1)}Z`,
        };
      });
    }),
  );

  const readout = createMemo(() => {
    const index = hover();
    if (index === undefined) return undefined;
    const at = x(index);
    return {
      index,
      at,
      onLeft: at > plotWidth() / 2,
      rows: props.data.series.flatMap((series, i) =>
        isVisible(i)
          ? [
              {
                i,
                name: series.name,
                value: series.values[index] ?? null,
              },
            ]
          : [],
      ),
    };
  });

  const format = (value: number | null) =>
    value === null ? "no data" : formatValue(props.data.unit, value, axis().step / 10);

  const plotX = (event: PointerEvent) => {
    const rect = (event.currentTarget as Element).getBoundingClientRect();
    return Math.min(plotWidth(), Math.max(0, event.clientX - rect.left));
  };

  const hoverAt = (px: number) =>
    setHover(nearestIndex(props.data.times, timeAt(px, plotWidth(), t0(), t1()), ...view()));

  const onPointerDown = (event: PointerEvent) => {
    if (event.button !== 0 || view()[1] - view()[0] < 1) return;
    (event.currentTarget as Element).setPointerCapture(event.pointerId);
    const px = plotX(event);
    setDrag({ from: px, to: px });
  };
  const onPointerMove = (event: PointerEvent) => {
    const px = plotX(event);
    hoverAt(px);
    if (drag()) setDrag({ from: drag()!.from, to: px });
  };
  const onPointerUp = (event: PointerEvent) => {
    const current = drag();
    setDrag(undefined);
    if (!current || Math.abs(current.to - current.from) < DRAG_THRESHOLD) return;
    const range = zoomRange(props.data.times, view(), plotWidth(), current.from, plotX(event));
    if (range) setView(range);
  };

  const resetZoom = () => setView([0, last()]);

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Escape") {
      setDrag(undefined);
      setHover(undefined);
      resetZoom();
      return;
    }
    const next = stepIndex(hover(), event.key, view());
    if (next === undefined) return;
    event.preventDefault();
    setHover(next);
  };

  const toggle = (index: number, event: MouseEvent) =>
    setHidden(toggleHidden(hidden(), index, props.data.series.length, event.altKey));

  const visibleRows = () => {
    const [from, to] = view();
    return Array.from({ length: to - from + 1 }, (_, i) => from + i);
  };

  return (
    <section
      class="fence fence-chart"
      ref={(el) => (card = el)}
      tabindex="0"
      aria-label={`Chart: ${props.data.title}`}
      onKeyDown={onKeyDown}
    >
      <header class="fence-head">
        <span class="fence-kind">Chart</span>
        <span class="fence-title">{props.data.title}</span>
        <Show when={unitLabel(props.data.unit)}>
          {(unit) => <span class="chart-unit">{unit()}</span>}
        </Show>
        <Show when={props.data.asOf}>{(asOf) => <span class="chart-asof">{asOf()}</span>}</Show>
        <span class="fence-meta chart-actions">
          <For each={props.data.links}>
            {(link) => (
              <a
                class="chart-button"
                href={link.url}
                target="_blank"
                rel="noopener noreferrer"
                title={link.url}
              >
                {link.label}
              </a>
            )}
          </For>
          <button
            type="button"
            class="chart-button"
            aria-pressed={table() ? "true" : "false"}
            onClick={() => setTable(!table())}
          >
            Table
          </button>
        </span>
      </header>
      <Show
        when={!table()}
        fallback={
          <div class="chart-table-wrap">
            <table class="chart-table">
              <thead>
                <tr>
                  <th>Time</th>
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
                <For each={visibleRows()}>
                  {(row) => (
                    <tr>
                      <td>{fullTimeLabel(props.data.times[row]!)}</td>
                      <For each={props.data.series}>
                        {(series) => (
                          <td>{series.values[row] === null ? "" : format(series.values[row]!)}</td>
                        )}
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
            height={PLOT_HEIGHT + MARGIN.top + MARGIN.bottom}
            role="img"
            aria-label={props.data.title}
          >
            <g transform={`translate(${MARGIN.left} ${MARGIN.top})`}>
              <For each={axis().ticks}>
                {(tick) => (
                  <>
                    <line class="chart-grid" x1="0" x2={plotWidth()} y1={y(tick)} y2={y(tick)} />
                    <text class="chart-tick" x="-8" y={y(tick)} text-anchor="end" dy="0.32em">
                      {formatValue(props.data.unit, tick, axis().step)}
                    </text>
                  </>
                )}
              </For>
              <For each={xTicks()}>
                {(tick) => (
                  <text class="chart-tick" x={tick.at} y={PLOT_HEIGHT + 16} text-anchor="middle">
                    {tick.label}
                  </text>
                )}
              </For>
              <For each={props.data.series}>
                {(_, i) => (
                  <Show when={isVisible(i())}>
                    <g class={`chart-c${i() + 1}`}>
                      <For each={paths()[i()]}>
                        {(run) => (
                          <>
                            <Show when={props.data.area && !run.single}>
                              <path class="chart-area" d={run.area} />
                            </Show>
                            <path class="chart-line" d={run.line} />
                            <Show when={run.single}>
                              {(point) => (
                                <circle class="chart-dot" cx={point().x} cy={point().y} r="2.5" />
                              )}
                            </Show>
                          </>
                        )}
                      </For>
                    </g>
                  </Show>
                )}
              </For>
              <Show when={readout()}>
                {(r) => (
                  <>
                    <line class="chart-crosshair" x1={r().at} x2={r().at} y1="0" y2={PLOT_HEIGHT} />
                    <For each={r().rows}>
                      {(row) => (
                        <Show when={row.value !== null}>
                          <circle
                            class={`chart-dot chart-c${row.i + 1}`}
                            cx={r().at}
                            cy={y(row.value!)}
                            r="3.5"
                          />
                        </Show>
                      )}
                    </For>
                  </>
                )}
              </Show>
              <Show when={drag()}>
                {(d) => (
                  <rect
                    class="chart-selection"
                    x={Math.min(d().from, d().to)}
                    y="0"
                    width={Math.abs(d().to - d().from)}
                    height={PLOT_HEIGHT}
                  />
                )}
              </Show>
              <rect
                class="chart-hit"
                width={plotWidth()}
                height={PLOT_HEIGHT}
                onPointerDown={onPointerDown}
                onPointerMove={onPointerMove}
                onPointerUp={onPointerUp}
                onPointerCancel={() => setDrag(undefined)}
                onPointerLeave={() => !drag() && setHover(undefined)}
                onDblClick={resetZoom}
              />
            </g>
          </svg>
          <Show when={readout()}>
            {(r) => (
              <div
                class="chart-tooltip"
                style={{
                  top: `${MARGIN.top + 4}px`,
                  ...(r().onLeft
                    ? { right: `${width() - MARGIN.left - r().at + 12}px` }
                    : { left: `${MARGIN.left + r().at + 12}px` }),
                }}
              >
                <div class="chart-tooltip-time">{fullTimeLabel(props.data.times[r().index]!)}</div>
                <For each={r().rows}>
                  {(row) => (
                    <div class="chart-tooltip-row">
                      <span class={`chart-key chart-c${row.i + 1}`} />
                      <span class="chart-tooltip-value">{format(row.value)}</span>
                      <span class="chart-tooltip-name">{row.name}</span>
                    </div>
                  )}
                </For>
              </div>
            )}
          </Show>
          <Show when={zoomed()}>
            <button type="button" class="chart-button chart-reset" onClick={resetZoom}>
              Reset zoom
            </button>
          </Show>
        </div>
      </Show>
      <ul class="chart-legend">
        <For each={props.data.series}>
          {(series, i) => (
            <li>
              <button
                type="button"
                class={`chart-legend-item chart-c${i() + 1}${isVisible(i()) ? "" : " is-hidden"}`}
                aria-pressed={isVisible(i()) ? "true" : "false"}
                title="Click to hide or show, Alt-click to show only this series"
                onClick={(event) => toggle(i(), event)}
              >
                <span class="chart-key" />
                {series.name}
              </button>
            </li>
          )}
        </For>
        <Show when={props.data.moreSeries > 0}>
          <li class="chart-more">{props.data.moreSeries} more series</li>
        </Show>
      </ul>
    </section>
  );
}
