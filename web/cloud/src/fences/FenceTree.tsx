import { For, Repeat, Show, createMemo, createSignal } from "solid-js";
import type { JSX } from "@solidjs/web";

export interface FenceTreeItem {
  /** Unique across the whole tree. */
  id: string;
  children?: readonly FenceTreeItem[];
}

interface Row<T> {
  item: T;
  depth: number;
  parent: string | null;
}

interface FenceTreeProps<T extends FenceTreeItem> {
  items: readonly T[];
  label: string;
  /** Rows are selectable, and the tree takes focus and handles the arrow keys. */
  selectable?: boolean;
  selected?: string | null;
  onSelect?: (id: string) => void;
  row: (item: T) => JSX.Element;
}

function hasChildren(item: FenceTreeItem): boolean {
  return !!item.children?.length;
}

/** Shared by the tree and calls fences; not a fence on its own. */
export function FenceTree<T extends FenceTreeItem>(props: FenceTreeProps<T>) {
  const [folded, setFolded] = createSignal<ReadonlySet<string>>(new Set());

  const rows = createMemo(() => {
    const out: Row<T>[] = [];
    const hidden = folded();
    const walk = (items: readonly T[], depth: number, parent: string | null) => {
      for (const item of items) {
        out.push({ item, depth, parent });
        if (item.children?.length && !hidden.has(item.id)) {
          walk(item.children as readonly T[], depth + 1, item.id);
        }
      }
    };
    walk(props.items, 0, null);
    return out;
  });

  const parents = createMemo(() => {
    const map = new Map<string, string | null>();
    const walk = (items: readonly FenceTreeItem[], parent: string | null) => {
      for (const item of items) {
        map.set(item.id, parent);
        if (item.children) walk(item.children, item.id);
      }
    };
    walk(props.items, null);
    return map;
  });

  const isDescendant = (id: string, ancestor: string) => {
    for (let p = parents().get(id); p; p = parents().get(p)) {
      if (p === ancestor) return true;
    }
    return false;
  };

  const setFold = (id: string, fold: boolean) => {
    const next = new Set(folded());
    if (fold) next.add(id);
    else next.delete(id);
    setFolded(next);
  };

  const fold = (id: string) => {
    setFold(id, true);
    // A selected row inside a folded folder would be invisible.
    const current = props.selected;
    if (current && isDescendant(current, id)) props.onSelect?.(id);
  };

  const toggle = (id: string) => (folded().has(id) ? setFold(id, false) : fold(id));

  const onKeyDown = (event: KeyboardEvent) => {
    const list = rows();
    if (!props.selectable || !list.length) return;
    const index = list.findIndex((row) => row.item.id === props.selected);
    const current = index >= 0 ? list[index] : undefined;
    switch (event.key) {
      case "ArrowDown":
        props.onSelect?.(list[Math.min(list.length - 1, index + 1)].item.id);
        break;
      case "ArrowUp":
        props.onSelect?.(list[Math.max(0, index < 0 ? 0 : index - 1)].item.id);
        break;
      case "ArrowRight":
        if (current && hasChildren(current.item) && folded().has(current.item.id)) {
          setFold(current.item.id, false);
        }
        break;
      case "ArrowLeft":
        if (current && hasChildren(current.item) && !folded().has(current.item.id)) {
          fold(current.item.id);
        } else if (current?.parent) {
          props.onSelect?.(current.parent);
        }
        break;
      default:
        return;
    }
    event.preventDefault();
  };

  return (
    <ul
      class="ftree"
      role="tree"
      aria-label={props.label}
      tabindex={props.selectable ? 0 : undefined}
      onKeyDown={onKeyDown}
    >
      <For each={rows()}>
        {(row) => {
          const id = row.item.id;
          const isSelected = () => !!props.selectable && props.selected === id;
          return (
            <li
              class={{
                "ftree-row": true,
                "is-selectable": !!props.selectable,
                "is-selected": isSelected(),
              }}
              role="treeitem"
              aria-level={row.depth + 1}
              aria-expanded={
                hasChildren(row.item) ? (folded().has(id) ? "false" : "true") : undefined
              }
              aria-selected={props.selectable ? (isSelected() ? "true" : "false") : undefined}
              onClick={() => {
                if (props.selectable) props.onSelect?.(id);
              }}
            >
              <Repeat count={row.depth}>
                <span class="ftree-guide" aria-hidden="true" />
              </Repeat>
              <Show
                when={hasChildren(row.item)}
                fallback={<span class="ftree-twisty" aria-hidden="true" />}
              >
                <button
                  type="button"
                  class="ftree-twisty"
                  tabindex={-1}
                  aria-label="Toggle"
                  onClick={(event) => {
                    event.stopPropagation();
                    toggle(id);
                  }}
                >
                  <svg
                    class={{ "ftree-chevron": true, "is-folded": folded().has(id) }}
                    viewBox="0 0 12 12"
                    aria-hidden="true"
                  >
                    <path d="M2.5 4.5 6 8l3.5-3.5" />
                  </svg>
                </button>
              </Show>
              {props.row(row.item)}
            </li>
          );
        }}
      </For>
    </ul>
  );
}
