import { For, Show } from "solid-js";
import type { FrontMatterValue } from "../markdown/frontmatter";

function label(key: string): string {
  const words = key.replace(/[._-]+/g, " ");
  return words.charAt(0).toUpperCase() + words.slice(1);
}

function scalar(value: FrontMatterValue): string {
  if (value === null) return "None";
  if (typeof value === "boolean") return value ? "Yes" : "No";
  if (typeof value === "object") return JSON.stringify(value);
  return String(value);
}

// Tags first, then the rest by name, as Hive showed them.
function entries(properties: Record<string, FrontMatterValue>) {
  return Object.entries(properties).toSorted(([a], [b]) => {
    if (a === "tags") return -1;
    if (b === "tags") return 1;
    return a.localeCompare(b);
  });
}

/** The document's YAML front matter as a collapsible properties panel, closed by default. */
export function FrontMatter(props: { properties: Record<string, FrontMatterValue> }) {
  return (
    <details class="properties">
      <summary>
        <span class="properties-label">properties</span>
        <span class="properties-count">{Object.keys(props.properties).length}</span>
      </summary>
      <Show
        when={entries(props.properties).length}
        fallback={<p class="fine properties-empty">The front matter is empty.</p>}
      >
        <dl>
          <For each={entries(props.properties)}>
            {([key, value]) => (
              <div class="property">
                <dt>{label(key)}</dt>
                <dd>
                  <Show when={Array.isArray(value)} fallback={scalar(value)}>
                    <span class="chips">
                      <For each={value as FrontMatterValue[]}>
                        {(item) => <span class="chip">{scalar(item)}</span>}
                      </For>
                    </span>
                  </Show>
                </dd>
              </div>
            )}
          </For>
        </dl>
      </Show>
    </details>
  );
}
