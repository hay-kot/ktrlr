import { For, Show } from "solid-js";
import { type ChartData, toggleHidden, unitLabel } from "./chart";

/** The card's header: the title, unit and "As of", then the link buttons and, when given, the Table switch. */
export function ChartHead(props: { data: ChartData; table?: boolean; onTable?: () => void }) {
  return (
    <header class="fence-head">
      <span class="fence-kind">Chart</span>
      <span class="fence-title">{props.data.title}</span>
      <Show when={props.data.kind !== "stat" && unitLabel(props.data.unit)}>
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
        <Show when={props.onTable}>
          <button
            type="button"
            class="chart-button"
            aria-pressed={props.table ? "true" : "false"}
            onClick={() => props.onTable!()}
          >
            Table
          </button>
        </Show>
      </span>
    </header>
  );
}

/** The legend: a click hides or shows a series, Alt-click shows only it. A hidden series keeps its colour. */
export function ChartLegend(props: {
  data: ChartData;
  hidden: ReadonlySet<number>;
  setHidden: (next: Set<number>) => void;
}) {
  const visible = (i: number) => !props.hidden.has(i);
  return (
    <ul class="chart-legend">
      <For each={props.data.series}>
        {(series, i) => (
          <li>
            <button
              type="button"
              class={`chart-legend-item chart-c${i() + 1}${visible(i()) ? "" : " is-hidden"}`}
              aria-pressed={visible(i()) ? "true" : "false"}
              title="Click to hide or show, Alt-click to show only this series"
              onClick={(event) =>
                props.setHidden(
                  toggleHidden(props.hidden, i(), props.data.series.length, event.altKey),
                )
              }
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
  );
}
