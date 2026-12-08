import { For, Show, createMemo, createSignal, onSettled } from "solid-js";
import type { ProjectSummary } from "../api";
import { type Source, pickerGroups, projectName, sameSource } from "./model";
import { Caret } from "./icons";

const plural = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

/**
 * The project picker over the tree, as the desktop Drive's: a 40 px bar naming the project and its machine, and a
 * popover that hangs below it with a search field, the projects grouped by machine and a detail line on each. The
 * popover takes Up and Down (wrapping, skipping group labels), Home, End, Enter and Esc in its field.
 */
export function Picker(props: {
  projects: ProjectSummary[] | undefined;
  source: Source | undefined;
  onPick: (source: Source) => void;
}) {
  const [open, setOpen] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [active, setActive] = createSignal(0);
  let box!: HTMLDivElement;
  let field!: HTMLInputElement;
  let toggle!: HTMLButtonElement;

  const groups = createMemo(() => {
    let at = 0;
    return pickerGroups(props.projects ?? [], query()).map((group) => ({
      name: group.name,
      entries: group.projects.map((project) => ({ project, at: at++ })),
    }));
  });
  const entries = createMemo(() => groups().flatMap((g) => g.entries.map((e) => e.project)));
  const current = createMemo(() => props.projects?.find((p) => sameSource(p, props.source)));

  const show = () => {
    setQuery("");
    const at = entries().findIndex((p) => sameSource(p, props.source));
    setActive(Math.max(0, at));
    setOpen(true);
    queueMicrotask(() => field?.focus());
  };
  const close = (refocus = true) => {
    setOpen(false);
    if (refocus) toggle.focus();
  };
  const pick = (project: ProjectSummary | undefined) => {
    if (!project) return;
    props.onPick({ machine: project.machine, project: project.project });
    close();
  };

  const outside = (e: PointerEvent) => {
    if (open() && !box.contains(e.target as Node)) close(false);
  };
  onSettled(() => {
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  });

  const onKey = (e: KeyboardEvent) => {
    const count = entries().length;
    const to = (i: number) => {
      e.preventDefault();
      setActive(i);
      document.getElementById(`picker-${i}`)?.scrollIntoView({ block: "nearest" });
    };
    if (e.key === "ArrowDown" && count) to((active() + 1) % count);
    else if (e.key === "ArrowUp" && count) to((active() - 1 + count) % count);
    else if (e.key === "Home" && count && !query()) to(0);
    else if (e.key === "End" && count && !query()) to(count - 1);
    else if (e.key === "Enter") {
      e.preventDefault();
      pick(entries()[active()]);
    } else if (e.key === "Escape") {
      e.preventDefault();
      close();
    } else if (e.key === "Tab") close(false);
  };

  return (
    <div class="picker" ref={(el) => (box = el)}>
      <button
        ref={(el) => (toggle = el)}
        type="button"
        class="picker-button"
        aria-haspopup="listbox"
        aria-expanded={open() ? "true" : "false"}
        disabled={!props.projects?.length}
        title={props.projects?.length === 0 ? "No projects yet" : undefined}
        onClick={() => (open() ? close() : show())}
      >
        <span class="picker-name">
          {current() ? projectName(current()!) : (props.source?.project ?? "Projects")}
        </span>
        <Show when={current()}>
          {(p) => (
            <span class="picker-detail">
              {p().machine} · {p().documents}
            </span>
          )}
        </Show>
        <Caret open={open()} />
      </button>
      <Show when={open()}>
        <div class="picker-pop">
          <input
            ref={(el) => (field = el)}
            class="picker-search"
            type="search"
            placeholder="Search projects"
            aria-label="Search projects"
            role="combobox"
            aria-expanded="true"
            aria-controls="picker-list"
            aria-activedescendant={entries().length ? `picker-${active()}` : undefined}
            value={query()}
            onInput={(e) => {
              setQuery(e.currentTarget.value);
              setActive(0);
            }}
            onKeyDown={onKey}
          />
          <div class="picker-list" id="picker-list" role="listbox" aria-label="Projects">
            <Show when={entries().length} fallback={<p class="tree-hint">No projects match</p>}>
              <For each={groups()}>
                {(group) => (
                  <div role="group" aria-label={group.name}>
                    <p class="picker-group">{group.name}</p>
                    <For each={group.entries}>
                      {(entry) => (
                        <div
                          id={`picker-${entry.at}`}
                          role="option"
                          class={{ "picker-entry": true, "is-active": active() === entry.at }}
                          aria-selected={sameSource(entry.project, props.source) ? "true" : "false"}
                          onPointerMove={() => setActive(entry.at)}
                          onClick={() => pick(entry.project)}
                        >
                          <span class="picker-entry-name">{projectName(entry.project)}</span>
                          <span class="picker-entry-detail">
                            {entry.project.machine} · {plural(entry.project.documents, "document")}
                          </span>
                        </div>
                      )}
                    </For>
                  </div>
                )}
              </For>
            </Show>
          </div>
        </div>
      </Show>
    </div>
  );
}
