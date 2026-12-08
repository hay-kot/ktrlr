import { For, Match, Show, Switch, createMemo, createSignal } from "solid-js";
import type { ListedDocument, ProjectKind } from "../api";
import { follow, navigate } from "../router";
import { HOME_HREF, documentHref, driveHref } from "../routes";
import { DocumentIcon, FolderIcon } from "../tree/icons";
import { type Source, fileName, kindWord } from "../tree/model";
import { Menu, type MenuItem, type MenuPlace } from "../ui/Menu";
import { type ActionHost, copyFolderLink, documentMenu, folderMenu } from "./Actions";
import { keepSort, keptSort } from "./kept";
import {
  type Column,
  type Entry,
  folderEntries,
  folderHolds,
  lastPush,
  linkWords,
  nearestFolder,
  nextSort,
  plural,
  pushedWords,
  tableKey,
} from "./model";

const HEADERS: [Column, string][] = [
  ["name", "Name"],
  ["kind", "Kind"],
  ["pushed", "Pushed"],
  ["version", "Version"],
  ["link", "Link"],
];

const kindWords = (source: Source, kind: ProjectKind | undefined) => {
  const word = kindWord({ project: source.project, kind });
  return word ? `${word} · ` : "";
};

const entryKey = (entry: Entry) =>
  entry.kind === "folder" ? `f:${entry.path}` : `d:${entry.document.id}`;
const menuLabel = (entry: Entry) =>
  entry.kind === "folder" ? entry.name : entry.document.title || fileName(entry.document.path);
const entryHref = (source: Source, entry: Entry) =>
  entry.kind === "folder" ? driveHref(source, entry.path) : documentHref(entry.document.id);

/**
 * A project's root or one of its folders: the folders under it, then its documents, as a table with a sort header
 * (kept per browser). Rows are links, so a middle-click opens a new tab. A row's Share and menu buttons show on hover
 * without moving its text; right-click, the menu key or Shift+F10 opens the same menu. Up and Down move the
 * selection, Enter opens.
 */
export function FolderView(props: {
  source: Source;
  folder: string;
  /** The source's documents; undefined while the first read is on its way. */
  documents: ListedDocument[] | undefined;
  /** The project's kind, for the root's header line. */
  kind?: ProjectKind;
  readError: string;
  host: ActionHost;
}) {
  const [sort, setSort] = createSignal(keptSort());
  const [selected, setSelected] = createSignal<string | null>(null);
  const [menu, setMenu] = createSignal<{ items: MenuItem[]; at: MenuPlace; label: string } | null>(
    null,
  );
  let table: HTMLTableElement | undefined;

  const entries = createMemo(() => folderEntries(props.documents ?? [], props.folder, sort()));
  const under = createMemo(() =>
    (props.documents ?? []).filter((d) => !props.folder || d.path.startsWith(`${props.folder}/`)),
  );
  const selectedAt = () => entries().findIndex((e) => entryKey(e) === selected());

  const sortBy = (column: Column) => {
    const next = nextSort(sort(), column);
    setSort(next);
    keepSort(next);
  };

  const menuFor = (entry: Entry): MenuItem[] =>
    entry.kind === "folder"
      ? folderMenu(props.source, entry.path, props.host)
      : documentMenu(entry.document, props.host);
  const openMenu = (entry: Entry, at: MenuPlace) =>
    setMenu({ items: menuFor(entry), at, label: menuLabel(entry) });
  const closeMenu = () => {
    setMenu(null);
    table?.focus();
  };

  const onKey = (e: KeyboardEvent) => {
    const move = tableKey(entries().length, selectedAt(), e.key, e.shiftKey);
    if (!move) return;
    e.preventDefault();
    if ("select" in move) {
      const entry = entries()[move.select]!;
      setSelected(entryKey(entry));
      document.getElementById(rowId(entry))?.scrollIntoView({ block: "nearest" });
    } else if ("open" in move) navigate(entryHref(props.source, entries()[move.open]!));
    else {
      const entry = entries()[move.menu]!;
      const row = document.getElementById(rowId(entry));
      if (row) openMenu(entry, { below: row.querySelector(".row-more")!.getBoundingClientRect() });
    }
  };

  const title = () => (props.folder ? fileName(props.folder) : props.source.project);

  return (
    <Switch>
      <Match when={props.documents === undefined}>
        <p class="fine">{props.readError ? "Couldn't load this folder." : "Loading..."}</p>
      </Match>
      <Match when={!folderHolds(props.documents!, props.folder)}>
        <Nothing source={props.source} folder={props.folder} documents={props.documents!} />
      </Match>
      <Match when={true}>
        <div class="folder-view">
          <div class="view-head">
            <h1>{title()}</h1>
            <p class="view-meta">
              {props.folder ? "" : `${props.source.machine} · `}
              {props.folder ? "" : kindWords(props.source, props.kind)}
              {plural(under().length, "document")}
              {lastPush(under()) ? ` · last push ${pushedWords(lastPush(under())!)}` : ""}
            </p>
            <div class="view-tools">
              <button
                type="button"
                class="quiet"
                onClick={() => void copyFolderLink(props.source, props.folder, props.host)}
              >
                Copy link
              </button>
            </div>
          </div>
          <table
            class="drive-table"
            ref={(el) => (table = el)}
            tabindex="0"
            aria-label={`${title()} contents`}
            aria-activedescendant={selectedAt() >= 0 ? rowId(entries()[selectedAt()]!) : undefined}
            onKeyDown={onKey}
            onFocus={() => {
              if (selectedAt() < 0 && entries().length) setSelected(entryKey(entries()[0]!));
            }}
          >
            <thead>
              <tr>
                <For each={HEADERS}>
                  {([column, words]) => (
                    <th
                      class={`col-${column}`}
                      aria-sort={
                        sort().column === column
                          ? sort().desc
                            ? "descending"
                            : "ascending"
                          : undefined
                      }
                    >
                      <button type="button" class="sort-button" onClick={() => sortBy(column)}>
                        {words}
                        <span class="sort-mark" aria-hidden="true">
                          {sort().column === column ? (sort().desc ? "↓" : "↑") : ""}
                        </span>
                      </button>
                    </th>
                  )}
                </For>
                <th class="col-actions">
                  <span class="sr-only">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              <For each={entries()} keyed={entryKey}>
                {(entry) => (
                  <EntryRow
                    entry={entry()}
                    source={props.source}
                    selected={selected() === entryKey(entry())}
                    onSelect={() => setSelected(entryKey(entry()))}
                    onShare={(doc) => props.host.setDialog({ kind: "share", document: doc })}
                    onMenu={(at) => {
                      setSelected(entryKey(entry()));
                      openMenu(entry(), at);
                    }}
                  />
                )}
              </For>
            </tbody>
          </table>
          <Show when={menu()}>
            {(open) => (
              <Menu label={open().label} items={open().items} at={open().at} onClose={closeMenu} />
            )}
          </Show>
        </div>
      </Match>
    </Switch>
  );
}

const rowId = (entry: Entry) => `row-${encodeURIComponent(entryKey(entry))}`;

function EntryRow(props: {
  entry: Entry;
  source: Source;
  selected: boolean;
  onSelect: () => void;
  onShare: (doc: ListedDocument) => void;
  onMenu: (at: MenuPlace) => void;
}) {
  const href = () => entryHref(props.source, props.entry);
  const doc = () => (props.entry.kind === "document" ? props.entry.document : undefined);
  const folder = () => (props.entry.kind === "folder" ? props.entry : undefined);
  return (
    <tr
      id={rowId(props.entry)}
      class={{ "drive-row": true, "is-selected": props.selected }}
      aria-selected={props.selected ? "true" : "false"}
      onContextMenu={(e) => {
        e.preventDefault();
        props.onMenu({ pointer: { x: e.clientX, y: e.clientY } });
      }}
    >
      <td class="col-name">
        <a
          class="row-link"
          href={href()}
          tabindex="-1"
          onClick={(e) => {
            props.onSelect();
            follow(e, href());
          }}
        >
          <Show when={doc()} fallback={<FolderIcon />}>
            {(d) => <DocumentIcon html={d().kind === "html"} />}
          </Show>
          <span class="row-title">
            {doc() ? doc()!.title || fileName(doc()!.path) : folder()!.name}
          </span>
          <Show when={doc()?.title}>
            <span class="row-file">{fileName(doc()!.path)}</span>
          </Show>
          <Show when={folder()}>
            {(f) => <span class="row-file">{plural(f().documents, "document")}</span>}
          </Show>
        </a>
      </td>
      <td class="col-kind">{doc()?.kind ?? "folder"}</td>
      <td class="col-pushed">{pushedWords(doc()?.updated_at ?? folder()!.updated_at)}</td>
      <td class="col-version">{doc() ? `v${doc()!.version}` : ""}</td>
      <td class={{ "col-link": true, "is-shared": !!doc()?.link }}>
        {doc() ? linkWords(doc()!.link) : ""}
      </td>
      <td class="col-actions">
        <div class="row-actions">
          <Show when={doc()}>
            {(d) => (
              <button
                type="button"
                class="row-share"
                tabindex="-1"
                onClick={() => props.onShare(d())}
              >
                Share
              </button>
            )}
          </Show>
          <button
            type="button"
            class="row-more"
            tabindex="-1"
            aria-label="More actions"
            aria-haspopup="menu"
            onClick={(e) => props.onMenu({ below: e.currentTarget.getBoundingClientRect() })}
          >
            ⋮
          </button>
        </div>
      </td>
    </tr>
  );
}

/** A folder link with nothing under it: say so, and point at the nearest folder that still holds documents. */
function Nothing(props: { source: Source; folder: string; documents: ListedDocument[] }) {
  const nearest = () => nearestFolder(props.documents, props.folder);
  const where = () =>
    [props.source.machine, props.source.project, props.folder].filter(Boolean).join(" / ");
  return (
    <div class="empty nothing-note">
      <p class="nothing-title">Nothing at {where()}</p>
      <Show
        when={nearest() !== undefined}
        fallback={
          <p>
            That project has no documents now: they were deleted or moved.{" "}
            <a href={HOME_HREF} onClick={(e) => follow(e, HOME_HREF)}>
              Open the Drive home
            </a>
          </p>
        }
      >
        <p>
          That folder has no documents now: they were deleted or moved.{" "}
          <a
            href={driveHref(props.source, nearest())}
            onClick={(e) => follow(e, driveHref(props.source, nearest()))}
          >
            Open {nearest() ? fileName(nearest()!) : props.source.project}
          </a>
        </p>
      </Show>
    </div>
  );
}
