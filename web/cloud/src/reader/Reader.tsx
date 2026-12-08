import type { JSX } from "@solidjs/web";
import { For, Match, Show, Switch, createMemo, createSignal } from "solid-js";
import type { DocumentKind } from "../api";
import { FRAME_NAVIGATED, frameOrigin, frameSeen, nothingSeen } from "../comments/frame";
import { splitFrontMatter } from "../markdown/frontmatter";
import { highlight } from "../markdown/highlight";
import type { Siblings } from "../markdown/links";
import { COPY_BUTTON_CLASS, renderMarkdown } from "../markdown/render";
import { navigate } from "../router";
import { Fence, type LinkFor, isFence } from "./Fence";
import { FrontMatter } from "./FrontMatter";

export function when(at: string) {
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

/**
 * A document's text, rendered. `head` is the caller's header: the owner sees where the document came from and a
 * Share control, an anonymous reader sees only its name. `path` resolves the document's relative links.
 */
export function Reader(props: {
  kind: DocumentKind;
  content: string;
  /** An HTML document's frame URL from the server; absent when the server has no usercontent origin. */
  frameUrl?: string;
  /** Whose HTML page this is, for the line above its frame: "Your page", "Ada's page". */
  whose: string;
  path: string;
  siblings: Siblings;
  head: JSX.Element;
}) {
  const split = createMemo(() => splitFrontMatter(props.content));
  const parts = createMemo(() =>
    renderMarkdown(split().body, {
      highlight,
      lineOffset: split().lineOffset,
      isFence,
      links: { from: props.path, siblings: props.siblings },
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

  // The frame's loads since its URL was set; a second one at the same URL, or Comments seeing a second `ready`, is
  // the page navigating away.
  let loads = nothingSeen;
  const [navigated, setNavigated] = createSignal(false);
  const onFrameLoad = (event: Event) => {
    loads = frameSeen(loads, (event.currentTarget as HTMLIFrameElement).getAttribute("src") ?? "");
    if (loads.navigated) setNavigated(true);
  };
  const watchFrame = (iframe: HTMLIFrameElement) =>
    iframe.addEventListener(FRAME_NAVIGATED, () => setNavigated(true));
  const showAgain = () => {
    loads = nothingSeen;
    setNavigated(false);
  };

  return (
    <article class="reader" aria-labelledby="reader-path">
      {props.head}
      <Switch>
        <Match when={props.kind === "html" && props.frameUrl}>
          {(url) => (
            <>
              <p class="frame-origin" role="note">
                {frameOrigin(url(), props.whose)}
              </p>
              <Show
                when={!navigated()}
                fallback={
                  <div class="empty frame-stopped" role="alert">
                    <p>This page tried to open another address, so it was closed.</p>
                    <p class="fine">
                      Whatever it opened is not part of Ktrlr Cloud. Show the page again only if you
                      trust it.
                    </p>
                    <button type="button" class="quiet" onClick={showAgain}>
                      Show the page again
                    </button>
                  </div>
                }
              >
                {/* The page comes from the usercontent origin, and without allow-same-origin it runs with an opaque
                    origin: its scripts cannot reach this app, its cookies or its storage. A new version is a new URL,
                    so a push reloads the frame. */}
                <iframe
                  class="html-frame"
                  src={url()}
                  sandbox="allow-scripts"
                  allow=""
                  referrerpolicy="no-referrer"
                  title={`HTML document ${props.path}`}
                  onLoad={onFrameLoad}
                  ref={watchFrame}
                />
              </Show>
            </>
          )}
        </Match>
        <Match when={props.kind === "html"}>
          <div class="empty">
            <p>This is an HTML document.</p>
            <p class="fine">
              HTML documents open in a sandboxed frame on a second domain, and this server has none
              set up. Its operator sets <code>usercontent_url</code> in cloud.json.
            </p>
          </div>
        </Match>
        <Match when={props.kind === "markdown"}>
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
