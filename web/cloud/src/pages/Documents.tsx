import { For, Match, Show, Switch, createEffect, createMemo, createSignal } from "solid-js";
import { type Document, type DocumentBody, api } from "../api";
import type { Siblings } from "../markdown/links";
import { Commented } from "../comments/Comments";
import { Reader, when } from "../reader/Reader";
import { ShareControl } from "./Share";
import { follow } from "../router";

export const documentHref = (id: string) => `/documents/${encodeURIComponent(id)}`;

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

export function DocumentsPage(props: { openId?: string }) {
  const [documents, setDocuments] = createSignal<Document[] | undefined>(undefined);
  const [listError, setListError] = createSignal("");
  const [opened, setOpened] = createSignal<{
    id: string;
    body?: DocumentBody;
    error?: string;
  } | null>(null);

  void api.documents().then(
    (list) => setDocuments(list),
    (e: unknown) => setListError((e as Error).message),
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
      <div class={{ wrap: true, panes: true, "is-reading": !!props.openId }}>
        <nav class="pane list-pane" aria-label="Documents">
          <p class="label">documents</p>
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
                        <For each={group.documents}>
                          {(doc) => (
                            <li>
                              <a
                                class="doc-row"
                                href={documentHref(doc.id)}
                                aria-current={props.openId === doc.id ? "page" : undefined}
                                onClick={(e) => follow(e, documentHref(doc.id))}
                              >
                                <span class="doc-title">{doc.title || fileName(doc.path)}</span>
                                <span class="doc-path">{doc.path}</span>
                              </a>
                            </li>
                          )}
                        </For>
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
                <a class="back-link" href="/" onClick={(e) => follow(e, "/")}>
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
                        <Reader
                          kind={body().document.kind}
                          content={body().content}
                          path={body().document.path}
                          siblings={siblings()}
                          head={<OwnerHead document={body().document} />}
                        />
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
      </div>
    </main>
  );
}

function OwnerHead(props: { document: Document }) {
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
        <ShareControl document={props.document} />
      </div>
    </header>
  );
}
