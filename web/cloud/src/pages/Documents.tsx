import type { JSX } from "@solidjs/web";
import { For, Match, Show, Switch, createEffect, createMemo, createSignal } from "solid-js";
import { type Document, type DocumentBody, type Share, api } from "../api";
import type { Siblings } from "../markdown/links";
import { Commented } from "../comments/Comments";
import { Reader, when } from "../reader/Reader";
import { ShareControl } from "./Share";
import { follow } from "../router";
import { createSideWidth } from "../ui/SideEdge";

/** The list beside the reader: every document by source, the latest pushes, or the documents with a live link. */
export type View = "" | "recent" | "shared";

const VIEWS: [View, string][] = [
  ["", "All"],
  ["recent", "Recent"],
  ["shared", "Shared links"],
];

/** How many pushes the Recent view lists. */
const RECENT = 20;

export function viewFrom(text: string | null): View {
  return text === "recent" || text === "shared" ? text : "";
}

const viewQuery = (view: string) => (viewFrom(view) ? `?view=${viewFrom(view)}` : "");

export const documentHref = (id: string, view = "") =>
  `/documents/${encodeURIComponent(id)}${viewQuery(view)}`;

/** "just now", "5 min ago", "3 h ago", "2 d ago", then the date. */
export function ago(at: string, now = Date.now()) {
  const minutes = Math.round((now - Date.parse(at)) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `${hours} h ago`;
  const days = Math.round(hours / 24);
  if (days < 7) return `${days} d ago`;
  return new Date(at).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

function shortDate(at: string) {
  return new Date(at).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

function fileName(path: string) {
  return path.split("/").pop() ?? path;
}

/** Sources (machine and project) in name order, each with its documents by path. */
function groups(documents: Document[]) {
  const bySource = new Map<string, { machine: string; project: string; documents: Document[] }>();
  for (const doc of documents) {
    const key = `${doc.machine}\0${doc.project}`;
    let group = bySource.get(key);
    if (!group)
      bySource.set(key, (group = { machine: doc.machine, project: doc.project, documents: [] }));
    group.documents.push(doc);
  }
  const sorted = [...bySource.values()].toSorted(
    (a, b) => a.machine.localeCompare(b.machine) || a.project.localeCompare(b.project),
  );
  for (const group of sorted) group.documents.sort((a, b) => a.path.localeCompare(b.path));
  return sorted;
}

export function DocumentsPage(props: { openId?: string; view: View }) {
  const listWidth = createSideWidth({
    key: "tree",
    side: "left",
    default: 280,
    min: 200,
    maxShare: 0.5,
  });
  const [documents, setDocuments] = createSignal<Document[] | undefined>(undefined);
  const [listError, setListError] = createSignal("");
  const [opened, setOpened] = createSignal<{
    id: string;
    body?: DocumentBody;
    error?: string;
  } | null>(null);

  const [shares, setShares] = createSignal<Share[] | undefined>(undefined);
  const [sharesError, setSharesError] = createSignal("");

  void api.documents().then(
    (list) => setDocuments(list),
    (e: unknown) => setListError((e as Error).message),
  );

  // Links change from the reader's Share panel and from ktrl, so the view reads them each time it opens.
  createEffect(
    () => props.view,
    (view) => {
      if (view !== "shared") return;
      let current = true;
      setSharesError("");
      api.shares().then(
        (list) => {
          if (current) setShares(list);
        },
        (e: unknown) => {
          if (current) setSharesError((e as Error).message);
        },
      );
      return () => {
        current = false;
      };
    },
  );

  const recent = createMemo(() =>
    (documents() ?? [])
      .toSorted((a, b) => b.updated_at.localeCompare(a.updated_at))
      .slice(0, RECENT),
  );

  const row = (doc: Document, meta?: string) => (
    <li>
      <a
        class="doc-row"
        href={documentHref(doc.id, props.view)}
        aria-current={props.openId === doc.id ? "page" : undefined}
        onClick={(e) => follow(e, documentHref(doc.id, props.view))}
      >
        <span class="doc-title">{doc.title || fileName(doc.path)}</span>
        <span class="doc-path">
          {meta === undefined ? doc.path : `${doc.machine} / ${doc.project} / ${doc.path}`}
        </span>
        <Show when={meta}>
          <span class="doc-meta">{meta}</span>
        </Show>
      </a>
    </li>
  );

  createEffect(
    () => props.openId,
    (id) => {
      if (!id) {
        setOpened(null);
        return;
      }
      setOpened({ id });
      return load(id);
    },
  );

  /** Reads the open document; a push while it is open reads it again, keeping the old text until the new arrives. */
  function load(id: string) {
    let current = true;
    api.document(id).then(
      (body) => {
        if (current && opened()?.id === id) setOpened({ id, body });
      },
      (e: unknown) => {
        if (current && opened()?.id === id) setOpened({ id, error: (e as Error).message });
      },
    );
    return () => {
      current = false;
    };
  }

  const siblings = createMemo<Siblings>(() => {
    const doc = opened()?.body?.document;
    const map = new Map<string, string>();
    if (!doc) return map;
    for (const other of documents() ?? []) {
      if (other.machine === doc.machine && other.project === doc.project)
        map.set(other.path, documentHref(other.id));
    }
    return map;
  });

  return (
    <main class="band body-band">
      <div
        class={{ wrap: true, panes: true, "is-reading": !!props.openId }}
        style={{ "--list-width": `${listWidth.width()}px` }}
      >
        <nav class="pane list-pane" aria-label="Documents">
          <p class="label">documents</p>
          <nav class="view-tabs" aria-label="Lists">
            <For each={VIEWS}>
              {([view, words]) => {
                const href = () =>
                  props.openId ? documentHref(props.openId, view) : `/${viewQuery(view)}`;
                return (
                  <a
                    class="view-tab"
                    href={href()}
                    aria-current={props.view === view ? "page" : undefined}
                    onClick={(e) => follow(e, href())}
                  >
                    {words}
                  </a>
                );
              }}
            </For>
          </nav>
          <Switch>
            <Match when={listError()}>
              <p class="error" role="alert">
                {listError()}
              </p>
            </Match>
            <Match when={documents() === undefined}>
              <p class="fine">Loading…</p>
            </Match>
            <Match when={!documents()?.length}>
              <div class="empty">
                <p>No documents yet.</p>
                <p class="fine">
                  Documents you share from ktrlr show up here. Run <code>ktrl cloud push</code> to
                  send one.
                </p>
              </div>
            </Match>
            <Match when={props.view === "recent"}>
              <ul class="doc-list">
                <For each={recent()}>{(doc) => row(doc, `pushed ${ago(doc.updated_at)}`)}</For>
              </ul>
            </Match>
            <Match when={props.view === "shared" && sharesError()}>
              <p class="error" role="alert">
                {sharesError()}
              </p>
            </Match>
            <Match when={props.view === "shared" && shares() === undefined}>
              <p class="fine">Loading…</p>
            </Match>
            <Match when={props.view === "shared" && !shares()?.length}>
              <div class="empty">
                <p>No live links.</p>
                <p class="fine">
                  Open a document and press Share, or run <code>ktrl cloud share</code>, to make a
                  link anyone can read.
                </p>
              </div>
            </Match>
            <Match when={props.view === "shared" && shares()}>
              {(list) => (
                <ul class="doc-list">
                  <For each={list()}>
                    {(link) =>
                      row(
                        link.document,
                        link.expires_at ? `expires ${shortDate(link.expires_at)}` : "never expires",
                      )
                    }
                  </For>
                </ul>
              )}
            </Match>
            <Match when={documents()}>
              {(list) => (
                <For each={groups(list())}>
                  {(group) => (
                    <section class="doc-group">
                      <h2 class="doc-source">
                        <span>{group.machine}</span>
                        <span class="doc-source-sep">/</span>
                        <span>{group.project}</span>
                      </h2>
                      <ul class="doc-list">
                        <For each={group.documents}>{(doc) => row(doc)}</For>
                      </ul>
                    </section>
                  )}
                </For>
              )}
            </Match>
          </Switch>
        </nav>
        <section class="pane reader-pane" aria-label="Reader">
          <Show
            when={opened()}
            fallback={
              <div class="reader-empty">
                <p class="label">reader</p>
                <h1>Nothing open</h1>
                <p class="lede">Pick a document to read it here.</p>
              </div>
            }
          >
            {(open) => (
              <div class="reader-column has-rail">
                <a
                  class="back-link"
                  href={`/${viewQuery(props.view)}`}
                  onClick={(e) => follow(e, `/${viewQuery(props.view)}`)}
                >
                  ← documents
                </a>
                <Switch>
                  <Match when={open().error}>
                    <div class="empty">
                      <p>This document did not open.</p>
                      <p class="fine">{open().error}</p>
                    </div>
                  </Match>
                  <Match when={open().body}>
                    {(body) => (
                      <Commented
                        at={{ owner: body().document.id }}
                        sha256={body().document.sha256}
                        onDocumentChanged={() => void load(body().document.id)}
                      >
                        {(comment) => (
                          <Reader
                            kind={body().document.kind}
                            content={body().content}
                            frameUrl={body().frame_url}
                            whose="Your page"
                            path={body().document.path}
                            siblings={siblings()}
                            head={<OwnerHead document={body().document} comment={comment} />}
                          />
                        )}
                      </Commented>
                    )}
                  </Match>
                  <Match when={true}>
                    <p class="fine">Loading…</p>
                  </Match>
                </Switch>
              </div>
            )}
          </Show>
        </section>
        <listWidth.Edge label="Resize the documents list" />
      </div>
    </main>
  );
}

function OwnerHead(props: { document: Document; comment: () => JSX.Element }) {
  return (
    <header class="reader-head">
      <div class="reader-head-row">
        <div class="reader-head-text">
          <p class="label">
            {props.document.machine} · {props.document.project}
          </p>
          <p class="reader-path" id="reader-path">
            {props.document.path}
          </p>
          <p class="reader-meta">
            <span>v{props.document.version}</span>
            <span>updated {when(props.document.updated_at)}</span>
          </p>
        </div>
        {props.comment()}
        <ShareControl document={props.document} />
      </div>
    </header>
  );
}
