import { For, Show } from "solid-js";
import { type ChartData, type ChartSeries, currentValue, formatValue } from "./chart";
import { ChartHead } from "./ChartParts";

const SPARK_WIDTH = 120;
const SPARK_HEIGHT = 26;
const PAD = 3.5;

/** One tile per series: its name, its last value and a sparkline. Tiles share the one card, split by a hairline. */
export function StatTiles(props: { data: ChartData }) {
  return (
    <section class="fence fence-chart" aria-label={`Chart: ${props.data.title}`}>
      <ChartHead data={props.data} />
      <div class="chart-stats">
        <For each={props.data.series}>{(series) => <Tile series={series} data={props.data} />}</For>
      </div>
      <Show when={props.data.moreSeries > 0}>
        <p class="chart-more">{props.data.moreSeries} more series</p>
      </Show>
    </section>
  );
}

function Tile(props: { series: ChartSeries; data: ChartData }) {
  const value = () => {
    const v = currentValue(props.series);
    if (v === null) return "-";
    const magnitude = v === 0 ? 0 : Math.floor(Math.log10(Math.abs(v)));
    return formatValue(
      props.series.unit ?? props.data.unit,
      v,
      Math.max(1e-6, 10 ** (magnitude - 2)),
    );
  };
  const spark = () => sparkPath(props.series.values);
  return (
    <div class="chart-stat">
      <div class="chart-stat-name">{props.series.name}</div>
      <div class="chart-stat-value">{value()}</div>
      <Show when={spark()}>
        {(s) => (
          <svg
            class="chart-spark"
            width={SPARK_WIDTH}
            height={SPARK_HEIGHT}
            viewBox={`0 0 ${SPARK_WIDTH} ${SPARK_HEIGHT}`}
            aria-hidden="true"
          >
            <path d={s().line} />
            <circle cx={s().last[0]} cy={s().last[1]} r="2.5" />
          </svg>
        )}
      </Show>
    </div>
  );
}

/** The sparkline through every value that is not a gap, or undefined with fewer than two. */
export function sparkPath(values: (number | null)[]) {
  const shown = values.flatMap((v, i) => (v === null ? [] : [[i, v] as const]));
  if (shown.length < 2) return undefined;
  let lo = Math.min(...shown.map(([, v]) => v));
  let hi = Math.max(...shown.map(([, v]) => v));
  if (hi <= lo) [lo, hi] = [lo - 1, hi + 1];
  const span = Math.max(1, values.length - 1);
  const points = shown.map(([i, v]) => [
    PAD + (i / span) * (SPARK_WIDTH - PAD * 2),
    PAD + (1 - (v - lo) / (hi - lo)) * (SPARK_HEIGHT - PAD * 2),
  ]);
  return {
    line: points.map(([x, y], i) => `${i ? "L" : "M"}${x!.toFixed(1)} ${y!.toFixed(1)}`).join(""),
    last: points[points.length - 1]!,
  };
}
