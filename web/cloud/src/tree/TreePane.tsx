import { For, Match, Show, Switch, createEffect, createMemo, createSignal } from "solid-js";
import type { ListedDocument, ProjectSummary } from "../api";
import { follow, navigate } from "../router";
import { Chevron, DocumentIcon, FolderIcon, LinkIcon } from "./icons";
import { type Section, keepFolds, keepSections, keptFolds, keptSections } from "./kept";
import {
  type Row,
  type Source,
  ancestors,
  fileName,
  recent,
  shortAge,
  treeKey,
  treeRows,
} from "./model";
import { Picker } from "./Picker";
import { SearchField, SearchHits, createProjectSearch } from "./ProjectSearch";

/** Where depth 0 starts and how far each level steps, as `ui::tree::FILES` in the app. */
const LEFT = 10;
const STEP = 16;
/** The chevron's width: a guide hangs from the middle of its folder's chevron. */
const CHEVRON = 12;

const rowId = (row: Row) => `tree-${row.kind}-${encodeURIComponent(row.path)}`;

const guides = (depth: number) => (
  <For each={Array.from({ length: depth }, (_, level) => level)}>
    {(level) => <i class="tree-guide" style={{ left: `${LEFT + level * STEP + CHEVRON / 2}px` }} />}
  </For>
);

export type TreePaneProps = {
  projects: ProjectSummary[] | undefined;
  source: Source | undefined;
  onPick: (source: Source) => void;
  /** The shown source's documents; undefined while the first read is on its way. */
  documents: ListedDocument[] | undefined;
  /** The open document's id, and its path when it belongs to the shown source. */
  openId?: string;
  openPath?: string;
  /** The folder the main pane shows (`""` for the project root), when it belongs to the shown source. */
  openFolder?: string;
  sharedHref: string;
  sharedCount: number | undefined;
  sharedOpen: boolean;
  /** The last list read's error. The last good tree stays under it. */
  readError: string;
  documentHref: (id: string) => string;
  folderHref: (path: string) => string;
  /** After a row opens something, so the narrow drawer can close. */
  onOpened: () => void;
};

/**
 * The tree pane, the desktop Drive's left side: the project picker, a Shared links row, Recent (the shown project's
 * newest documents) and Files (its folders and documents), and a strip at the bottom when a read failed. The tree
 * moves a keyboard cursor beside the open document, so walking it never loads a document (Hayden, D2).
 */
export function TreePane(props: TreePaneProps) {
  const [folded, setFolded] = createSignal<Set<string>>(new Set());
  const [sections, setSections] = createSignal(keptSections());
  const [cursor, setCursor] = createSignal<string | null>(null);
  const [byKeyboard, setByKeyboard] = createSignal(false);
  const search = createProjectSearch(() => props.source);

  // A new source brings its kept folds; opening a document or a folder then unfolds the folders it sits in (and the
  // folder itself), once per opening, so folding them again afterwards sticks. One effect, so the kept folds never
  // land after the unfold.
  let shownSource = "";
  let unfoldedFor = "";
  createEffect(
    () =>
      [
        props.source && JSON.stringify([props.source.machine, props.source.project]),
        props.openFolder ? `${props.openFolder}/` : props.openPath,
      ] as const,
    ([key, path]) => {
      let next = folded();
      if (key !== shownSource) {
        shownSource = key ?? "";
        next = props.source ? keptFolds(props.source) : new Set<string>();
        setCursor(null);
      }
      if (path && props.source && `${key}\n${path}` !== unfoldedFor) {
        unfoldedFor = `${key}\n${path}`;
        const dirs = ancestors(path);
        if (dirs.some((d) => next.has(d))) {
          next = new Set(next);
          for (const d of dirs) next.delete(d);
          keepFolds(props.source, next);
        }
      }
      if (next !== folded()) setFolded(next);
    },
  );

  const rows = createMemo(() => treeRows(props.documents ?? [], folded()));
  const latest = createMemo(() => recent(props.documents ?? []));
  const cursorAt = () => rows().findIndex((r) => r.path === cursor());

  const fold = (path: string, open: boolean) => {
    const next = new Set(folded());
    if (open) next.delete(path);
    else next.add(path);
    setFolded(next);
    if (props.source) keepFolds(props.source, next);
  };
  const toggleSection = (section: Section) => {
    const next = new Set(sections());
    if (next.has(section)) next.delete(section);
    else next.add(section);
    setSections(next);
    keepSections(next);
  };

  // A folder opens its folder view and unfolds, as a click on its name does; only the chevron and Left fold.
  const activate = (row: Row) => {
    if (row.kind === "folder") {
      if (!row.open) fold(row.path, true);
      navigate(props.folderHref(row.path));
    } else navigate(props.documentHref(row.document.id));
    props.onOpened();
  };

  const onKey = (e: KeyboardEvent) => {
    const move = treeKey(rows(), cursorAt(), e.key);
    if (!move) return;
    e.preventDefault();
    setByKeyboard(true);
    if ("cursor" in move) {
      const row = rows()[move.cursor]!;
      setCursor(row.path);
      document.getElementById(rowId(row))?.scrollIntoView({ block: "nearest" });
    } else if ("fold" in move) fold(move.fold, move.open);
    else activate(rows()[move.activate]!);
  };

  // A click picks a row by pointer: the keyboard's mark goes until a key brings it back.
  const pointed = (row: Row) => {
    setCursor(row.path);
    setByKeyboard(false);
  };

  // `row` is the For's accessor: a fold makes new rows under the same keys, so every read goes through it.
  const treeRow = (row: () => Row) => {
    const marked = () => byKeyboard() && cursor() === row().path;
    const indent = () => ({ "padding-left": `${LEFT + row().depth * STEP}px` });
    const folder = () => {
      const r = row();
      return r.kind === "folder" ? r : undefined;
    };
    const doc = () => {
      const r = row();
      return r.kind === "document" ? r : undefined;
    };
    return (
      <Show
        when={doc()}
        fallback={
          <a
            id={rowId(row())}
            role="treeitem"
            aria-level={row().depth + 1}
            aria-expanded={folder()?.open ? "true" : "false"}
            href={props.folderHref(row().path)}
            tabindex="-1"
            class={{ "tree-row": true, "is-cursor": marked() }}
            style={indent()}
            aria-current={props.openFolder === row().path ? "page" : undefined}
            onClick={(e) => {
              pointed(row());
              follow(e, props.folderHref(row().path));
              if (!e.defaultPrevented) return;
              if (!folder()?.open) fold(row().path, true);
              props.onOpened();
            }}
          >
            {guides(row().depth)}
            <span
              class="tree-fold"
              aria-hidden="true"
              onClick={(e) => {
                e.preventDefault();
                e.stopPropagation();
                pointed(row());
                fold(row().path, !folder()?.open);
              }}
            >
              <Chevron open={!!folder()?.open} />
            </span>
            <FolderIcon />
            <span class="tree-label">{row().name}</span>
          </a>
        }
      >
        {(d) => {
          const href = () => props.documentHref(d().document.id);
          const isOpen = () => props.openId === d().document.id;
          return (
            <a
              id={rowId(d())}
              role="treeitem"
              aria-level={d().depth + 1}
              href={href()}
              tabindex="-1"
              class={{ "tree-row": true, "is-cursor": marked() }}
              style={indent()}
              aria-current={isOpen() ? "page" : undefined}
              aria-selected={isOpen() ? "true" : "false"}
              title={d().label === d().name ? d().path : `${d().label}\n${d().path}`}
              onClick={(e) => {
                pointed(d());
                follow(e, href());
                if (e.defaultPrevented) props.onOpened();
              }}
            >
              {guides(d().depth)}
              <span class="tree-chevron" />
              <DocumentIcon html={d().document.kind === "html"} />
              <span class="tree-label">{d().label}</span>
              <Show when={d().document.link}>
                <span class="tree-mark">link</span>
              </Show>
            </a>
          );
        }}
      </Show>
    );
  };

  const sectionHead = (section: Section, words: string) => (
    <button
      type="button"
      class="tree-section"
      aria-expanded={sections().has(section) ? "false" : "true"}
      onClick={() => toggleSection(section)}
    >
      <span>{words}</span>
      <Chevron open={!sections().has(section)} />
    </button>
  );

  return (
    <div class="tree-pane">
      <Picker projects={props.projects} source={props.source} onPick={props.onPick} />
      <SearchField
        search={search}
        disabled={!props.source}
        documentHref={props.documentHref}
        onOpened={props.onOpened}
      />
      <div class="tree-scroll">
        <Show
          when={!search.searching()}
          fallback={
            <SearchHits
              search={search}
              openId={props.openId}
              documentHref={props.documentHref}
              onOpened={props.onOpened}
            />
          }
        >
          <a
            class="tree-row tree-top"
            href={props.sharedHref}
            aria-current={props.sharedOpen ? "page" : undefined}
            onClick={(e) => {
              follow(e, props.sharedHref);
              if (e.defaultPrevented) props.onOpened();
            }}
          >
            <LinkIcon />
            <span class="tree-label">Shared links</span>
            <Show when={props.sharedCount !== undefined}>
              <span class="tree-count">{props.sharedCount}</span>
            </Show>
          </a>
          <Switch>
            <Match when={props.projects?.length === 0}>
              <p class="tree-hint">No documents yet.</p>
            </Match>
            <Match when={props.documents === undefined}>
              <p class="tree-hint">{props.readError ? "Couldn't load" : "Loading..."}</p>
            </Match>
            <Match when={true}>
              {sectionHead("recent", "Recent")}
              <Show when={!sections().has("recent")}>
                <ul class="tree-list">
                  <For each={latest()}>
                    {(item) => {
                      const href = () => props.documentHref(item.id);
                      return (
                        <li>
                          <a
                            class="tree-row"
                            href={href()}
                            aria-current={props.openId === item.id ? "page" : undefined}
                            title={item.path}
                            onClick={(e) => {
                              follow(e, href());
                              if (e.defaultPrevented) props.onOpened();
                            }}
                          >
                            <DocumentIcon html={item.kind === "html"} />
                            <span class="tree-label">{item.title || fileName(item.path)}</span>
                            <span class="tree-age">{shortAge(item.updated_at)}</span>
                          </a>
                        </li>
                      );
                    }}
                  </For>
                </ul>
              </Show>
              {sectionHead("files", "Files")}
              <Show when={!sections().has("files")}>
                <div
                  class="tree-files"
                  role="tree"
                  aria-label="Files"
                  tabindex="0"
                  aria-activedescendant={cursorAt() >= 0 ? rowId(rows()[cursorAt()]!) : undefined}
                  onKeyDown={onKey}
                  onFocus={() => {
                    if (cursorAt() >= 0 || !rows().length) return;
                    const open = rows().find(
                      (r) => r.path === (props.openFolder || props.openPath),
                    );
                    setCursor((open ?? rows()[0]!).path);
                  }}
                >
                  <For each={rows()} keyed={(r) => `${r.kind}:${r.path}`}>
                    {(row) => treeRow(row)}
                  </For>
                </div>
              </Show>
            </Match>
          </Switch>
        </Show>
      </div>
      <Show when={props.readError}>
        <div class="tree-strip" role="status" title={props.readError}>
          Couldn't load
        </div>
      </Show>
    </div>
  );
}
