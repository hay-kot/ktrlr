import { For, Match, Show, Switch, createEffect, createMemo, createSignal } from "solid-js";
import { type SearchHit, type TextPart, api } from "../api";
import { follow, navigate } from "../router";
import { DocumentIcon } from "./icons";
import { type Source, hitKey, searchable } from "./model";

/**
 * How long the field waits after the last key. Longer than the bar's palette (200 ms): every request spends the
 * account's search budget of 60 a minute, which the bar's search shares.
 */
const DEBOUNCE_MS = 300;

/** The search's state: `hits` is undefined until the first answer for this project lands. */
export type ProjectSearch = ReturnType<typeof createProjectSearch>;

/**
 * The tree's project search, as the desktop Drive's: it searches the shown source only. While it has a query its
 * hits take the place of Shared links, Recent and Files; Esc or an empty field brings them back. A new source drops
 * the old source's hits at once and searches the new one for the same words.
 */
export function createProjectSearch(source: () => Source | undefined) {
  const [text, setText] = createSignal("");
  const [hits, setHits] = createSignal<SearchHit[] | undefined>(undefined);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal("");
  const [active, setActive] = createSignal(-1);

  const query = createMemo(() => searchable(text()));
  const sourceKey = createMemo(() => {
    const at = source();
    return at ? JSON.stringify([at.machine, at.project]) : "";
  });

  let shownFor = "";
  let sent = 0;
  createEffect(
    () => [query(), sourceKey()] as const,
    ([q, key]) => {
      const asked = ++sent;
      // Another source's hits would open documents from the project the person left.
      if (key !== shownFor) {
        shownFor = key;
        setHits(undefined);
        setActive(-1);
      }
      const from = source();
      if (!q || !from) {
        setHits(undefined);
        setLoading(false);
        setError("");
        return;
      }
      // The last hits stay until the next answer lands, so the list never blinks empty while typing.
      setLoading(true);
      const timer = setTimeout(() => {
        api.search(q, from).then(
          (found) => {
            if (asked !== sent) return;
            setHits(found);
            setActive(found.length ? 0 : -1);
            setError("");
            setLoading(false);
          },
          (e: unknown) => {
            if (asked !== sent) return;
            setError((e as Error).message);
            setLoading(false);
          },
        );
      }, DEBOUNCE_MS);
      return () => clearTimeout(timer);
    },
  );

  return {
    text,
    setText,
    hits,
    loading,
    error,
    active,
    setActive,
    /** Whether the hits show instead of the tree's sections. */
    searching: () => !!query() && !!source(),
    clear: () => setText(""),
  };
}

/** The field over the tree. Up and Down move through the hits, Enter opens one, Esc ends the search. */
export function SearchField(props: {
  search: ProjectSearch;
  disabled: boolean;
  documentHref: (id: string) => string;
  onOpened: () => void;
}) {
  const s = props.search;
  const onKey = (e: KeyboardEvent) => {
    if (e.isComposing || e.metaKey || e.ctrlKey || e.altKey) return;
    const move = hitKey(s.hits()?.length ?? 0, s.active(), e.key);
    if (!move || (!s.searching() && !("clear" in move))) return;
    if ("clear" in move) {
      if (!s.text()) return;
      e.preventDefault();
      // This Esc ends the search only: the narrow drawer around the tree closes on the next one.
      e.stopPropagation();
      s.clear();
      return;
    }
    e.preventDefault();
    if ("active" in move) {
      s.setActive(move.active);
      document.getElementById(`tree-hit-${move.active}`)?.scrollIntoView({ block: "nearest" });
    } else {
      const hit = s.hits()?.[move.open];
      if (!hit) return;
      navigate(props.documentHref(hit.document.id));
      props.onOpened();
    }
  };
  return (
    <div class="tree-search">
      <span class="search-pill-icon" aria-hidden="true" />
      <input
        type="search"
        name="project-search"
        placeholder="Search documents"
        aria-label="Search documents in this project"
        autocomplete="off"
        spellcheck={false}
        role="combobox"
        aria-expanded={s.searching() ? "true" : "false"}
        aria-controls="tree-hits"
        aria-activedescendant={
          s.searching() && s.active() >= 0 ? `tree-hit-${s.active()}` : undefined
        }
        disabled={props.disabled}
        title={props.disabled ? "No project to search" : undefined}
        value={s.text()}
        onInput={(e) => s.setText(e.currentTarget.value)}
        onKeyDown={onKey}
      />
    </div>
  );
}

function Marked(props: { parts: TextPart[] }) {
  return (
    <For each={props.parts}>{(part) => (part.hit ? <mark>{part.text}</mark> : part.text)}</For>
  );
}

/** The hits in the sections' place: title, path and the matching text, best first. */
export function SearchHits(props: {
  search: ProjectSearch;
  openId?: string;
  documentHref: (id: string) => string;
  onOpened: () => void;
}) {
  const s = props.search;
  return (
    <Switch>
      <Match when={s.error() && !s.hits()}>
        <p class="tree-hint tree-hint-error" role="alert" title={s.error()}>
          Couldn't search
        </p>
      </Match>
      <Match when={s.hits() === undefined}>
        <p class="tree-hint">Searching...</p>
      </Match>
      <Match when={!s.hits()!.length}>
        <p class="tree-hint">No documents match</p>
      </Match>
      <Match when={true}>
        <ul
          class={{ "tree-list": true, "tree-hits": true, "is-stale": s.loading() }}
          id="tree-hits"
          role="listbox"
          aria-label="Search results"
        >
          <For each={s.hits()!}>
            {(hit, at) => {
              const href = () => props.documentHref(hit.document.id);
              return (
                <li
                  id={`tree-hit-${at()}`}
                  role="option"
                  aria-selected={s.active() === at() ? "true" : "false"}
                >
                  <a
                    class={{ "tree-hit": true, "is-active": s.active() === at() }}
                    href={href()}
                    tabindex="-1"
                    aria-current={props.openId === hit.document.id ? "page" : undefined}
                    onPointerMove={() => s.setActive(at())}
                    onClick={(e) => {
                      follow(e, href());
                      if (e.defaultPrevented) props.onOpened();
                    }}
                  >
                    <span class="tree-hit-title">
                      <DocumentIcon html={hit.document.kind === "html"} />
                      <span class="tree-label">
                        <Marked parts={hit.title} />
                      </span>
                    </span>
                    <span class="tree-hit-path">
                      <Marked parts={hit.path} />
                    </span>
                    <Show when={hit.snippet.length}>
                      <span class="tree-hit-snippet">
                        <Marked parts={hit.snippet} />
                      </span>
                    </Show>
                  </a>
                </li>
              );
            }}
          </For>
        </ul>
        <Show when={s.error()}>
          <p class="tree-hint tree-hint-error" role="alert" title={s.error()}>
            Couldn't search
          </p>
        </Show>
      </Match>
    </Switch>
  );
}
