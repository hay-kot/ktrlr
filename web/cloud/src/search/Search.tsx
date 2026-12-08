import { For, Match, Show, Switch, createEffect, createSignal, onSettled } from "solid-js";
import { type SearchHit, type TextPart, api } from "../api";
import { documentHref } from "../pages/Documents";
import { follow, location, navigate } from "../router";

/** Hive's search waited this long after the last key, so a fast typist sends one request, not one per letter. */
const DEBOUNCE_MS = 200;

const [isOpen, setOpen] = createSignal(false);

export const openSearch = () => setOpen(true);

const isMac = /Mac|iPhone|iPad/.test(navigator.platform);

function inField(target: EventTarget | null) {
  return (
    target instanceof HTMLElement &&
    (target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName))
  );
}

function openOnKey(event: KeyboardEvent) {
  const modK =
    event.key.toLowerCase() === "k" &&
    (isMac ? event.metaKey : event.ctrlKey) &&
    !event.altKey &&
    !event.shiftKey;
  const slash = event.key === "/" && !event.metaKey && !event.ctrlKey && !inField(event.target);
  if (!modK && !slash) return;
  event.preventDefault();
  setOpen(true);
}

/** The search pill in the bar and the keys that open it: ⌘K (Ctrl K off a Mac) anywhere, `/` outside a field. */
export function SearchButton() {
  onSettled(() => {
    window.addEventListener("keydown", openOnKey);
    return () => window.removeEventListener("keydown", openOnKey);
  });

  return (
    <>
      <button
        type="button"
        class="search-pill"
        aria-label="Search"
        aria-haspopup="dialog"
        aria-keyshortcuts={isMac ? "Meta+K /" : "Control+K /"}
        onClick={openSearch}
      >
        <span class="search-pill-icon" aria-hidden="true" />
        <span class="search-pill-words">Search</span>
        <kbd>{isMac ? "⌘K" : "Ctrl K"}</kbd>
      </button>
      <Show when={isOpen()}>
        <Palette onClose={() => setOpen(false)} />
      </Show>
    </>
  );
}

function Marked(props: { parts: TextPart[] }) {
  return (
    <For each={props.parts}>{(part) => (part.hit ? <mark>{part.text}</mark> : part.text)}</For>
  );
}

/** The open document's view, so a result opens in the list the person was looking at. */
function hrefFor(hit: SearchHit) {
  return documentHref(hit.document.id, location().query.get("view") ?? "");
}

function Palette(props: { onClose: () => void }) {
  const [query, setQuery] = createSignal("");
  const [hits, setHits] = createSignal<SearchHit[]>([]);
  const [status, setStatus] = createSignal<"idle" | "loading" | "done" | "error">("idle");
  const [error, setError] = createSignal("");
  const [active, setActive] = createSignal(0);
  let dialog!: HTMLDialogElement;
  let list!: HTMLUListElement;
  let sent = 0;

  createEffect(
    () => query(),
    (text) => {
      const asked = ++sent;
      if (!text.trim()) {
        setHits([]);
        setStatus("idle");
        return;
      }
      // The last answer stays on screen until the next one lands, so the list never blinks empty.
      setStatus("loading");
      const timer = setTimeout(() => {
        api.search(text).then(
          (found) => {
            if (asked !== sent) return;
            setHits(found);
            setActive(0);
            setStatus("done");
          },
          (e: unknown) => {
            if (asked !== sent) return;
            setError((e as Error).message);
            setStatus("error");
          },
        );
      }, DEBOUNCE_MS);
      return () => clearTimeout(timer);
    },
  );

  createEffect(
    () => active(),
    (at) => {
      list?.querySelector(`#search-hit-${at}`)?.scrollIntoView({ block: "nearest" });
    },
  );

  onSettled(() => {
    dialog.showModal();
  });

  const open = (hit: SearchHit) => {
    dialog.close();
    navigate(hrefFor(hit));
  };

  const onKey = (event: KeyboardEvent) => {
    const count = hits().length;
    if (event.key === "ArrowDown" && count) {
      event.preventDefault();
      setActive((at) => (at + 1) % count);
    } else if (event.key === "ArrowUp" && count) {
      event.preventDefault();
      setActive((at) => (at - 1 + count) % count);
    } else if (event.key === "Enter" && !event.isComposing) {
      const hit = hits()[active()];
      if (hit) {
        event.preventDefault();
        open(hit);
      }
    }
  };

  return (
    <dialog
      class="search-dialog"
      aria-label="Search documents"
      ref={(el) => (dialog = el)}
      onClose={props.onClose}
      onClick={(e) => {
        // The dialog's own box is the backdrop around the panel.
        if (e.target === dialog) dialog.close();
      }}
    >
      <div class="search-panel">
        <div class="search-field">
          <span class="search-pill-icon" aria-hidden="true" />
          <input
            type="search"
            name="q"
            placeholder="Search titles, paths and text"
            autocomplete="off"
            spellcheck={false}
            role="combobox"
            aria-expanded={hits().length > 0 ? "true" : "false"}
            aria-controls="search-hits"
            aria-activedescendant={hits().length ? `search-hit-${active()}` : undefined}
            value={query()}
            onInput={(e) => setQuery(e.currentTarget.value)}
            onKeyDown={onKey}
            ref={(el) => queueMicrotask(() => el.focus())}
          />
          <button type="button" class="quiet search-close" onClick={() => dialog.close()}>
            esc
          </button>
        </div>
        <ul
          class={{ "search-hits": true, "is-stale": status() === "loading" }}
          id="search-hits"
          role="listbox"
          aria-label="Results"
          ref={(el) => (list = el)}
        >
          <For each={hits()}>
            {(hit, at) => (
              <li
                id={`search-hit-${at()}`}
                role="option"
                aria-selected={active() === at() ? "true" : "false"}
                onMouseMove={() => setActive(at())}
              >
                <a
                  class="search-hit"
                  href={hrefFor(hit)}
                  tabindex="-1"
                  onClick={(e) => {
                    follow(e, hrefFor(hit));
                    if (e.defaultPrevented) dialog.close();
                  }}
                >
                  <span class="search-hit-title">
                    <Marked parts={hit.title} />
                  </span>
                  <span class="search-hit-path">
                    <span class="search-hit-source">
                      {hit.document.machine} / {hit.document.project} /{" "}
                    </span>
                    <Marked parts={hit.path} />
                  </span>
                  <Show when={hit.snippet.length}>
                    <span class="search-hit-snippet">
                      <Marked parts={hit.snippet} />
                    </span>
                  </Show>
                </a>
              </li>
            )}
          </For>
        </ul>
        <div class="search-foot" role="status">
          <Switch>
            <Match when={status() === "error"}>
              <span class="error">{error()}</span>
            </Match>
            <Match when={status() === "idle"}>
              <span>Type to search your documents.</span>
            </Match>
            <Match when={status() === "done" && !hits().length}>
              <span>Nothing matches “{query().trim()}”.</span>
            </Match>
            <Match when={true}>
              <span>
                {status() === "loading"
                  ? "Searching…"
                  : `${hits().length} ${hits().length === 1 ? "document" : "documents"}`}
              </span>
            </Match>
          </Switch>
          <span class="search-keys" aria-hidden="true">
            <kbd>↑</kbd>
            <kbd>↓</kbd> move <kbd>↵</kbd> open
          </span>
        </div>
      </div>
    </dialog>
  );
}
