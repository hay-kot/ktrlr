import type { JSX } from "@solidjs/web";
import { Match, Show, Switch, createEffect, createMemo, createSignal, onSettled } from "solid-js";
import {
  type Document,
  type DocumentBody,
  type ListedDocument,
  type ProjectSummary,
  api,
} from "../api";
import type { Siblings } from "../markdown/links";
import { Commented } from "../comments/Comments";
import { Reader, when } from "../reader/Reader";
import { ShareControl } from "./Share";
import { HOME_HREF, type Route, SHARED_HREF, documentHref, driveHref } from "../routes";
import { ActionDialog, type ActionHost, type DialogState } from "../drive/Actions";
import { type Crumb, Crumbs } from "../drive/Crumbs";
import { FolderView } from "../drive/FolderView";
import { HomeView, SharedView } from "../drive/HomeView";
import { createSideWidth } from "../ui/SideEdge";
import { keepSource, keptSource } from "../tree/kept";
import { type Source, ancestors, chooseSource, fileName, sameSource } from "../tree/model";
import { TreePane } from "../tree/TreePane";

/** How often a failed list read tries again, besides when the window gets focus. */
const RETRY_MS = 30_000;

/** How long a short note ("Link copied") stays in the main pane's top row. */
const NOTICE_MS = 2500;

export function DocumentsPage(props: { route: Route }) {
  const openId = () => (props.route.kind === "document" ? props.route.id : undefined);
  const driveRoute = () => (props.route.kind === "drive" ? props.route : undefined);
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

  const [dialog, setDialog] = createSignal<DialogState | null>(null);
  const [notice, setNotice] = createSignal("");
  let noticeTimer: ReturnType<typeof setTimeout> | undefined;
  const host: ActionHost = {
    setDialog,
    say: (words) => {
      clearTimeout(noticeTimer);
      setNotice(words);
      noticeTimer = setTimeout(() => setNotice(""), NOTICE_MS);
    },
    changed: () => void read(),
  };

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

  createEffect(
    () => openId(),
    (id) => {
      if (!id) {
        setOpened(null);
        return;
      }
      setOpened({ id });
      return load(id);
    },
  );

  // A project or folder link shows its project in the tree.
  createEffect(
    () => {
      const at = driveRoute();
      return at ? JSON.stringify([at.source.machine, at.source.project]) : "";
    },
    () => {
      const at = driveRoute();
      if (at && !sameSource(at.source, source())) setPicked(at.source);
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

  const trail = createMemo((): Crumb[] => {
    const route = props.route;
    const drive: Crumb = { label: "Drive", href: HOME_HREF };
    if (route.kind === "home") return [drive];
    if (route.kind === "shared") return [drive, { label: "Shared links" }];
    const at =
      route.kind === "drive"
        ? {
            source: route.source,
            folders: route.folder ? route.folder.split("/") : [],
            last: undefined,
          }
        : (() => {
            const doc = opened()?.body?.document;
            if (!doc) return undefined;
            return {
              source: { machine: doc.machine, project: doc.project },
              folders: ancestors(doc.path).map(fileName),
              last: doc.title || fileName(doc.path),
            };
          })();
    if (!at) return [drive];
    const folders = at.folders.map((name, i) => ({
      label: name,
      href: driveHref(at.source, at.folders.slice(0, i + 1).join("/")),
    }));
    return [
      drive,
      { label: at.source.machine },
      { label: at.source.project, href: driveHref(at.source) },
      ...folders,
      ...(at.last ? [{ label: at.last }] : []),
    ];
  });

  return (
    <main class="band body-band">
      <div
        class={{ wrap: true, panes: true, "has-drawer": drawer() }}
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
            openId={openId()}
            openPath={openHere()?.path}
            openFolder={
              driveRoute() && sameSource(driveRoute()!.source, source())
                ? driveRoute()!.folder
                : undefined
            }
            sharedHref={SHARED_HREF}
            sharedCount={sharedCount()}
            sharedOpen={props.route.kind === "shared"}
            readError={readError()}
            documentHref={documentHref}
            folderHref={(path) => (source() ? driveHref(source()!, path) : HOME_HREF)}
            onOpened={() => setDrawer(false)}
          />
        </nav>
        <div class="drawer-scrim" aria-hidden="true" onClick={() => setDrawer(false)} />
        <section class="pane reader-pane" aria-label="Reader">
          <div class="main-top">
            <button
              type="button"
              class="quiet files-button"
              aria-expanded={drawer() ? "true" : "false"}
              onClick={() => setDrawer(true)}
            >
              Files
            </button>
            <Crumbs trail={trail()} />
            <span class="main-notice" role="status">
              {notice()}
            </span>
          </div>
          <Show
            when={opened()}
            fallback={
              <Switch>
                <Match when={driveRoute()}>
                  {(at) => (
                    <FolderView
                      source={at().source}
                      folder={at().folder}
                      documents={sameSource(at().source, source()) ? shown() : undefined}
                      kind={projects()?.find((p) => sameSource(p, at().source))?.kind}
                      readError={readError()}
                      host={host}
                    />
                  )}
                </Match>
                <Match when={props.route.kind === "shared"}>
                  <SharedView />
                </Match>
                <Match when={true}>
                  <HomeView projects={projects()} readError={readError()} />
                </Match>
              </Switch>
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
        <Show when={dialog()}>{(open) => <ActionDialog state={open()} host={host} />}</Show>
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
