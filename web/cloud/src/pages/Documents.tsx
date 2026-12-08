import type { JSX } from "@solidjs/web";
import {
  For,
  Match,
  Show,
  Switch,
  createEffect,
  createMemo,
  createSignal,
  onSettled,
} from "solid-js";
import {
  type Document,
  type DocumentBody,
  type ListedDocument,
  type ProjectSummary,
  type Share,
  api,
} from "../api";
import type { Siblings } from "../markdown/links";
import { Commented } from "../comments/Comments";
import { Reader, when } from "../reader/Reader";
import { ShareControl } from "./Share";
import { follow } from "../router";
import { createSideWidth } from "../ui/SideEdge";
import { keepSource, keptSource } from "../tree/kept";
import { type Source, chooseSource, sameSource } from "../tree/model";
import { TreePane } from "../tree/TreePane";

/** The main pane's list when no document is open: none, or the account's live links. */
export type View = "" | "shared";

export function viewFrom(text: string | null): View {
  return text === "shared" ? text : "";
}

const viewQuery = (view: string) => (viewFrom(view) ? `?view=${viewFrom(view)}` : "");

export const documentHref = (id: string, view = "") =>
  `/documents/${encodeURIComponent(id)}${viewQuery(view)}`;

const SHARED_HREF = "/?view=shared";

/** How often a failed list read tries again, besides when the window gets focus. */
const RETRY_MS = 30_000;

function shortDate(at: string) {
  return new Date(at).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

export function DocumentsPage(props: { openId?: string; view: View }) {
  const listWidth = createSideWidth({
    key: "tree",
    side: "left",
    default: 280,
    min: 200,
    maxShare: 0.5,
  });
  const [projects, setProjects] = createSignal<ProjectSummary[] | undefined>(undefined);
  const [picked, setPicked] = createSignal<Source | undefined>(undefined);
  // A string memo changes only when the source does: each read makes new project objects, and an effect keyed on
  // the object itself would read again after every read.
  const sourceKey = createMemo(() => {
    const chosen = chooseSource(projects() ?? [], picked(), keptSource());
    return chosen ? JSON.stringify([chosen.machine, chosen.project]) : "";
  });
  const source = createMemo((): Source | undefined => {
    if (!sourceKey()) return undefined;
    const [machine, project] = JSON.parse(sourceKey()) as [string, string];
    return { machine, project };
  });
  const [loaded, setLoaded] = createSignal<{ source: Source; list: ListedDocument[] } | undefined>(
    undefined,
  );
  const shown = () => {
    const at = loaded();
    return at && sameSource(at.source, source()) ? at.list : undefined;
  };
  const [readError, setReadError] = createSignal("");
  const [drawer, setDrawer] = createSignal(false);
  const [opened, setOpened] = createSignal<{
    id: string;
    body?: DocumentBody;
    error?: string;
  } | null>(null);

  const [shares, setShares] = createSignal<Share[] | undefined>(undefined);
  const [sharesError, setSharesError] = createSignal("");

  /** Reads the projects and the shown project's documents. A failure keeps the last good lists and says so. */
  let reading = 0;
  async function read() {
    const mine = ++reading;
    try {
      const list = await api.projects();
      if (mine !== reading) return;
      setProjects(list);
      const from = source();
      if (from) {
        const documents = await api.documentsIn(from);
        if (mine !== reading || !sameSource(from, source())) return;
        setLoaded({ source: from, list: documents });
      }
      setReadError("");
    } catch (e) {
      if (mine === reading) setReadError((e as Error).message);
    }
  }

  // Runs once at the start too, with no source yet: that read brings the projects that choose one.
  createEffect(
    () => sourceKey(),
    () => {
      const from = source();
      if (from) keepSource(from);
      void read();
    },
  );
  const onFocus = () => void read();
  onSettled(() => {
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  });
  createEffect(
    () => !!readError(),
    (failing) => {
      if (!failing) return;
      const timer = setInterval(() => void read(), RETRY_MS);
      return () => clearInterval(timer);
    },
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

  // Opening a document shows its project in the tree, once per document: the picker can still move away after.
  createEffect(
    () => opened()?.body?.document.id,
    () => {
      const doc = opened()?.body?.document;
      if (doc && !sameSource(doc, source()))
        setPicked({ machine: doc.machine, project: doc.project });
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

  /** The open document when it belongs to the project the tree shows. */
  const openHere = () => {
    const doc = opened()?.body?.document;
    return doc && sameSource(doc, source()) ? doc : undefined;
  };

  const siblings = createMemo<Siblings>(() => {
    const map = new Map<string, string>();
    if (!openHere()) return map;
    for (const other of shown() ?? []) map.set(other.path, documentHref(other.id));
    return map;
  });

  const sharedCount = () => projects()?.reduce((n, p) => n + p.links, 0);

  return (
    <main class="band body-band">
      <div
        class={{ wrap: true, panes: true, "is-reading": !!props.openId, "has-drawer": drawer() }}
        style={{ "--list-width": `${listWidth.width()}px` }}
        onKeyDown={(e) => {
          if (e.key === "Escape" && drawer()) setDrawer(false);
        }}
      >
        <nav class="list-pane" aria-label="Documents">
          <TreePane
            projects={projects()}
            source={source()}
            onPick={setPicked}
            documents={shown()}
            openId={props.openId}
            openPath={openHere()?.path}
            sharedHref={SHARED_HREF}
            sharedCount={sharedCount()}
            sharedOpen={props.view === "shared" && !props.openId}
            readError={readError()}
            documentHref={(id) => documentHref(id, props.view)}
            onOpened={() => setDrawer(false)}
          />
        </nav>
        <div class="drawer-scrim" aria-hidden="true" onClick={() => setDrawer(false)} />
        <section class="pane reader-pane" aria-label="Reader">
          <button
            type="button"
            class="quiet files-button"
            aria-expanded={drawer() ? "true" : "false"}
            onClick={() => setDrawer(true)}
          >
            Files
          </button>
          <Show
            when={opened()}
            fallback={
              <MainList
                view={props.view}
                empty={projects()?.length === 0}
                shares={shares()}
                sharesError={sharesError()}
              />
            }
          >
            {(open) => (
              <div class="reader-column has-rail">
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
                    <p class="fine">Loading...</p>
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

/** The main pane with no document open: the live links, or a note that says what to do. */
function MainList(props: {
  view: View;
  empty: boolean;
  shares: Share[] | undefined;
  sharesError: string;
}) {
  return (
    <Switch>
      <Match when={props.view === "shared" && props.sharesError}>
        <p class="error" role="alert">
          {props.sharesError}
        </p>
      </Match>
      <Match when={props.view === "shared" && props.shares === undefined}>
        <p class="fine">Loading...</p>
      </Match>
      <Match when={props.view === "shared" && !props.shares?.length}>
        <div class="empty">
          <p>No live links.</p>
          <p class="fine">
            Open a document and press Share, or run <code>ktrl cloud share</code>, to make a link
            anyone can read.
          </p>
        </div>
      </Match>
      <Match when={props.view === "shared" && props.shares}>
        {(list) => (
          <div class="main-list">
            <p class="label">shared links</p>
            <ul class="doc-list">
              <For each={list()}>
                {(link) => (
                  <li>
                    <a
                      class="doc-row"
                      href={documentHref(link.document.id, "shared")}
                      onClick={(e) => follow(e, documentHref(link.document.id, "shared"))}
                    >
                      <span class="doc-title">
                        {link.document.title || link.document.path.split("/").pop()}
                      </span>
                      <span class="doc-path">
                        {link.document.machine} / {link.document.project} / {link.document.path}
                      </span>
                      <span class="doc-meta">
                        {link.expires_at
                          ? `expires ${shortDate(link.expires_at!)}`
                          : "never expires"}
                      </span>
                    </a>
                  </li>
                )}
              </For>
            </ul>
          </div>
        )}
      </Match>
      <Match when={props.empty}>
        <div class="reader-empty">
          <p class="label">reader</p>
          <h1>No documents yet</h1>
          <p class="lede">
            Documents you share from ktrlr show up here. Run <code>ktrl cloud push</code> to send
            one.
          </p>
        </div>
      </Match>
      <Match when={true}>
        <div class="reader-empty">
          <p class="label">reader</p>
          <h1>Nothing open</h1>
          <p class="lede">Pick a document to read it here.</p>
        </div>
      </Match>
    </Switch>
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
