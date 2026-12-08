import { For, Show, createMemo } from "solid-js";
import type { JSX } from "@solidjs/web";
import type { ForgeData, ForgeItem } from "./data";

const DEFAULT_HOST = "github.com";

function defaultUrl(item: ForgeItem, host: string): string | undefined {
  const match = /^(.+)#(\d+)$/.exec(item.ref);
  if (!match) return undefined;
  return `https://${host}/${match[1]}/${item.kind === "pr" ? "pull" : "issues"}/${match[2]}`;
}

// An item url comes from a document author, so only web links become hrefs.
function webUrl(url: string | undefined): string | undefined {
  if (!url) return undefined;
  try {
    const { protocol } = new URL(url);
    return protocol === "https:" || protocol === "http:" ? url : undefined;
  } catch {
    return undefined;
  }
}

function hostOf(item: ForgeItem, fallback: string): string {
  if (!item.url) return fallback;
  try {
    return new URL(item.url).host;
  } catch {
    return fallback;
  }
}

function checksTone(checks: string): string {
  const match = /^(\d+)\/(\d+)$/.exec(checks.trim());
  if (match && match[1] === match[2]) return "is-ok";
  return /running|pending/i.test(checks) ? "is-running" : "";
}

function diffParts(diff: string) {
  return diff
    .split(/\s+/)
    .filter(Boolean)
    .map((text) => ({
      text,
      tone: text.startsWith("+") ? "is-added" : text.startsWith("-") ? "is-removed" : "",
    }));
}

function StateIcon(props: { item: ForgeItem }) {
  return (
    <span class={`forge-icon is-${props.item.state}`} aria-hidden="true">
      <Show
        when={props.item.kind === "pr"}
        fallback={
          <svg viewBox="0 0 16 16">
            <circle cx="8" cy="8" r="6" />
            <circle cx="8" cy="8" r="1.5" class="is-fill" />
          </svg>
        }
      >
        <svg viewBox="0 0 16 16">
          <circle cx="4" cy="3.5" r="1.5" />
          <circle cx="4" cy="12.5" r="1.5" />
          <circle cx="12" cy="12.5" r="1.5" />
          <path d="M4 5v6M12 11V6.5a2 2 0 0 0-2-2H8.5" />
        </svg>
      </Show>
    </span>
  );
}

export function ForgeFence(props: { data: ForgeData }) {
  const host = () => props.data.host ?? DEFAULT_HOST;

  const cards = createMemo(() =>
    props.data.items.map((item) => {
      const itemHost = hostOf(item, host());
      return {
        item,
        url: webUrl(item.url ?? defaultUrl(item, host())),
        host: itemHost === host() ? undefined : itemHost,
      };
    }),
  );

  const title = () => {
    const n = props.data.items.length;
    return `${n} ${n === 1 ? "item" : "items"}`;
  };

  const body = (card: ReturnType<typeof cards>[number]): JSX.Element => (
    <>
      <StateIcon item={card.item} />
      <span class="forge-title">{card.item.title}</span>
      <span class={`forge-state is-${card.item.state}`}>{card.item.state}</span>
      <span class="forge-sub">
        <span>{card.item.ref}</span>
        <Show when={card.host}>
          <span>{card.host}</span>
        </Show>
        <Show when={card.item.author}>
          <span>{card.item.author}</span>
        </Show>
        <Show when={card.item.checks}>
          {(checks) => <span class={checksTone(checks())}>checks {checks()}</span>}
        </Show>
        <Show when={card.item.diff}>
          {(diff) => (
            <span>
              <For each={diffParts(diff())}>
                {(part) => <span class={part.tone}>{part.text} </span>}
              </For>
            </span>
          )}
        </Show>
        <Show when={card.item.comments !== undefined}>
          <span class="forge-comments">
            <svg viewBox="0 0 16 16" aria-hidden="true">
              <path d="M2.5 3h11v7.5h-6L4 13.5v-3H2.5z" />
            </svg>
            {card.item.comments}
          </span>
        </Show>
        <For each={card.item.labels}>{(label) => <span class="forge-label">{label}</span>}</For>
        <Show when={card.item.updated}>
          <span class="forge-updated">{card.item.updated}</span>
        </Show>
      </span>
    </>
  );

  return (
    <section class="fence fence-forge">
      <header class="fence-head">
        <span class="fence-kind">Forge</span>
        <span class="fence-title">{title()}</span>
        <Show when={props.data.snapshot}>
          <span class="fence-meta">snapshot {props.data.snapshot}</span>
        </Show>
      </header>
      <ul class="forge-list">
        <For each={cards()}>
          {(card) => (
            <li class="forge-row">
              <Show when={card.url} fallback={<div class="forge-item">{body(card)}</div>}>
                <a
                  class="forge-item is-link"
                  href={card.url}
                  target="_blank"
                  rel="noopener noreferrer"
                >
                  {body(card)}
                </a>
              </Show>
            </li>
          )}
        </For>
      </ul>
    </section>
  );
}
