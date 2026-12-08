import { For, Match, Show, Switch, createMemo } from "solid-js";
import type { DocumentBody } from "../api";
import { splitFrontMatter } from "../markdown/frontmatter";
import { highlight } from "../markdown/highlight";
import type { Siblings } from "../markdown/links";
import { COPY_BUTTON_CLASS, renderMarkdown } from "../markdown/render";
import { navigate } from "../router";
import { Fence, type LinkFor, isFence } from "./Fence";
import { FrontMatter } from "./FrontMatter";

function when(at: string) {
  return new Date(at).toLocaleString(undefined, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

async function copyCode(button: HTMLElement) {
  const code = button.closest(".code-block")?.querySelector("pre")?.textContent ?? "";
  try {
    await navigator.clipboard.writeText(code);
    button.textContent = "copied";
  } catch {
    button.textContent = "failed";
  }
  setTimeout(() => (button.textContent = "copy"), 1500);
}

// The body arrives as innerHTML, so its links and copy buttons are handled here, by delegation.
function onBodyClick(event: MouseEvent) {
  const target = event.target as HTMLElement;
  const copy = target.closest<HTMLElement>(`.${COPY_BUTTON_CLASS}`);
  if (copy) {
    void copyCode(copy);
    return;
  }
  const link = target.closest<HTMLAnchorElement>("a[href]");
  if (!link) return;
  const href = link.getAttribute("href") ?? "";
  if (!href.startsWith("/documents/")) return;
  if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)
    return;
  event.preventDefault();
  navigate(href);
}

export function Reader(props: { body: DocumentBody; siblings: Siblings }) {
  const doc = () => props.body.document;
  const split = createMemo(() => splitFrontMatter(props.body.content));
  const parts = createMemo(() =>
    renderMarkdown(split().body, {
      highlight,
      lineOffset: split().lineOffset,
      isFence,
      links: { from: doc().path, siblings: props.siblings },
    }).map((part, index) =>
      part.kind === "html"
        ? { key: `${index}:html`, html: part.html }
        : { key: `${index}:${part.lang}`, html: "", fence: part },
    ),
  );
  const linkFor: LinkFor = (path, root) => {
    const full = root ? `${root.replace(/\/+$/, "")}/${path}` : path;
    return props.siblings.get(full) ?? props.siblings.get(path);
  };

  return (
    <article class="reader" aria-labelledby="reader-path">
      <header class="reader-head">
        <p class="label">
          {doc().machine} · {doc().project}
        </p>
        <p class="reader-path" id="reader-path">
          {doc().path}
        </p>
        <p class="reader-meta">
          <span>v{doc().version}</span>
          <span>updated {when(doc().updated_at)}</span>
        </p>
      </header>
      <Switch>
        <Match when={doc().kind === "html"}>
          <div class="empty">
            <p>This is an HTML document.</p>
            <p class="fine">
              HTML documents open in a sandboxed frame, which this reader does not have yet.
            </p>
          </div>
        </Match>
        <Match when={doc().kind === "markdown"}>
          <Show when={split().error}>
            <p class="fence-error" role="note">
              The front matter did not parse, so it shows as text: {split().error}
            </p>
          </Show>
          <Show when={split().properties}>
            {(properties) => <FrontMatter properties={properties()} />}
          </Show>
          <div class="markdown" onClick={onBodyClick}>
            {/* Keyed by position and kind: a highlighting pass rebuilds every part, and a fence must not remount. */}
            <For each={parts()} keyed={(part) => part.key}>
              {(part) => (
                <Show
                  when={part().fence}
                  fallback={<div class="markdown-part" innerHTML={part().html} />}
                >
                  {(fence) => <Fence part={fence()} linkFor={linkFor} />}
                </Show>
              )}
            </For>
            <Show when={!parts().length}>
              <p class="fine">This document is empty.</p>
            </Show>
          </div>
        </Match>
      </Switch>
    </article>
  );
}
