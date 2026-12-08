import { For, Match, Show, Switch, createEffect, createSignal, onCleanup } from "solid-js";
import { type ListedDocument, type ProjectSummary, type Share, api } from "../api";
import { follow } from "../router";
import { documentHref, driveHref } from "../routes";
import { DocumentIcon, FolderIcon } from "../tree/icons";
import { fileName } from "../tree/model";
import { homeRows, homeSummary, linkWords, pushedWords } from "./model";

/** How many pushes the home lists across projects: the old Recent view's place. */
const LATEST = 10;

/** `/`: every project with its machine, documents, last push and links, then the latest pushes across projects. */
export function HomeView(props: { projects: ProjectSummary[] | undefined; readError: string }) {
  const [latest, setLatest] = createSignal<ListedDocument[] | undefined>(undefined);

  // Each read of the projects brings new objects, and a push shows in both lists, so the pushes follow it.
  createEffect(
    () => props.projects,
    (projects) => {
      if (!projects?.length) return;
      let current = true;
      api.latest(LATEST).then(
        (list) => {
          if (current) setLatest(list);
        },
        () => {
          // The strip under the tree already says reads fail; the last list stays.
        },
      );
      return () => {
        current = false;
      };
    },
  );

  return (
    <Switch>
      <Match when={props.projects === undefined}>
        <p class="fine">{props.readError ? "Couldn't load the projects." : "Loading..."}</p>
      </Match>
      <Match when={props.projects!.length === 0}>
        <div class="reader-empty">
          <p class="label">drive</p>
          <h1>No documents yet</h1>
          <p class="lede">
            Documents you share from ktrlr show up here. Run <code>ktrl cloud push</code> to send
            one.
          </p>
        </div>
      </Match>
      <Match when={true}>
        <div class="folder-view">
          <div class="view-head">
            <h1>Drive</h1>
            <p class="view-meta">{homeSummary(props.projects!)}</p>
          </div>
          <table class="drive-table" aria-label="Projects">
            <thead>
              <tr>
                <th class="col-name">Project</th>
                <th>Machine</th>
                <th>Documents</th>
                <th aria-sort="descending">Last push</th>
                <th>Links</th>
              </tr>
            </thead>
            <tbody>
              <For each={homeRows(props.projects!)}>
                {(row) => {
                  const href = driveHref(row.project);
                  return (
                    <tr class="drive-row">
                      <td class="col-name">
                        <a class="row-link" href={href} onClick={(e) => follow(e, href)}>
                          <FolderIcon />
                          <span class="row-title">{row.project.project}</span>
                          <Show when={row.alsoOn.length}>
                            <span class="row-file">also on {row.alsoOn.join(", ")}</span>
                          </Show>
                        </a>
                      </td>
                      <td>{row.project.machine}</td>
                      <td>{row.project.documents}</td>
                      <td>{pushedWords(row.project.updated_at)}</td>
                      <td class={{ "is-shared": row.project.links > 0 }}>
                        {row.project.links || "-"}
                      </td>
                    </tr>
                  );
                }}
              </For>
            </tbody>
          </table>
          <h2 class="view-section">Latest pushes</h2>
          <Show when={latest()} fallback={<p class="fine">Loading...</p>}>
            {(list) => <DocumentList documents={list()} />}
          </Show>
        </div>
      </Match>
    </Switch>
  );
}

function DocumentList(props: { documents: ListedDocument[] }) {
  return (
    <ul class="drive-list">
      <For each={props.documents}>
        {(doc) => {
          const href = documentHref(doc.id);
          return (
            <li>
              <a class="drive-list-row" href={href} onClick={(e) => follow(e, href)}>
                <DocumentIcon html={doc.kind === "html"} />
                <span class="row-title">{doc.title || fileName(doc.path)}</span>
                <span class="row-file">
                  {doc.machine} / {doc.project} / {doc.path}
                </span>
                <span class="drive-list-meta">{pushedWords(doc.updated_at)}</span>
              </a>
            </li>
          );
        }}
      </For>
    </ul>
  );
}

/** `/shared`: every live link, with its expiry. Links change from the reader and from ktrl, so it reads on open. */
export function SharedView() {
  const [shares, setShares] = createSignal<Share[] | undefined>(undefined);
  const [error, setError] = createSignal("");
  let current = true;
  api.shares().then(
    (list) => {
      if (current) setShares(list);
    },
    (e: unknown) => {
      if (current) setError((e as Error).message);
    },
  );
  onCleanup(() => {
    current = false;
  });
  return (
    <Switch>
      <Match when={error()}>
        <p class="error" role="alert">
          {error()}
        </p>
      </Match>
      <Match when={shares() === undefined}>
        <p class="fine">Loading...</p>
      </Match>
      <Match when={!shares()!.length}>
        <div class="empty">
          <p>No live links.</p>
          <p class="fine">
            Open a document and press Share, or run <code>ktrl cloud share</code>, to make a link
            anyone can read.
          </p>
        </div>
      </Match>
      <Match when={true}>
        <div class="folder-view">
          <div class="view-head">
            <h1>Shared links</h1>
            <p class="view-meta">
              {shares()!.length} live {shares()!.length === 1 ? "link" : "links"}
            </p>
          </div>
          <ul class="drive-list">
            <For each={shares()!}>
              {(link) => {
                const href = documentHref(link.document.id);
                return (
                  <li>
                    <a class="drive-list-row" href={href} onClick={(e) => follow(e, href)}>
                      <DocumentIcon html={link.document.kind === "html"} />
                      <span class="row-title">
                        {link.document.title || fileName(link.document.path)}
                      </span>
                      <span class="row-file">
                        {link.document.machine} / {link.document.project} / {link.document.path}
                      </span>
                      <span class="drive-list-meta is-shared">
                        {link.expires_at
                          ? linkWords({ expires_at: link.expires_at })
                          : "never expires"}
                      </span>
                    </a>
                  </li>
                );
              }}
            </For>
          </ul>
        </div>
      </Match>
    </Switch>
  );
}
