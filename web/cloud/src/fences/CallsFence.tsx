import { For, Show, createMemo, createSignal } from "solid-js";
import type { JSX } from "@solidjs/web";
import { type CallData, type CallKind, atPath, callKind } from "./data";
import { FenceTree, type FenceTreeItem } from "./FenceTree";

interface CallItem extends FenceTreeItem {
  call?: CallData;
  parent: string | null;
  /** A "... N more" row standing in for calls the author left out. */
  elided?: number;
  children: CallItem[];
}

const KIND_GLYPHS: Record<CallKind, string> = {
  function: "{}",
  method: "()",
  component: "<>",
  computed: "Σ",
  external: "pkg",
};

function KindIcon(props: { kind: CallKind }) {
  return (
    <span class={`calls-kind is-${props.kind}`} aria-hidden="true">
      {KIND_GLYPHS[props.kind]}
    </span>
  );
}

function atLabel(at: string): string {
  const path = atPath(at);
  const line = at.slice(path.length);
  return `${path.slice(path.lastIndexOf("/") + 1)}${line}`;
}

function copyText(text: string) {
  void navigator.clipboard?.writeText(text).catch(() => undefined);
}

export function CallsFence(props: { data: CallData }) {
  const nodes = createMemo(() => {
    const byId = new Map<string, CallItem>();
    let focus: string | null = null;
    const build = (call: CallData, id: string, parent: string | null): CallItem => {
      const item: CallItem = { id, call, parent, children: [] };
      byId.set(id, item);
      if (call.focus && focus === null) focus = id;
      call.calls?.forEach((child, index) => item.children.push(build(child, `${id}.${index}`, id)));
      if (call.more) {
        const elidedId = `${id}.more`;
        const row: CallItem = { id: elidedId, parent: id, elided: call.more, children: [] };
        byId.set(elidedId, row);
        item.children.push(row);
      }
      return item;
    };
    const root = build(props.data, "0", null);
    return { root, byId, focus: focus ?? root.id };
  });

  // A pick that no longer exists after the data changes falls back to the focus row.
  const [picked, setPicked] = createSignal<string | null>(null);
  const selected = () => {
    const id = picked();
    return id !== null && nodes().byId.has(id) ? id : nodes().focus;
  };
  const current = () => nodes().byId.get(selected());

  const total = () => [...nodes().byId.values()].filter((item) => item.call).length;

  const trail = () => {
    const path: CallItem[] = [];
    const { byId } = nodes();
    for (
      let item = byId.get(selected());
      item;
      item = item.parent ? byId.get(item.parent) : undefined
    ) {
      path.unshift(item);
    }
    return path;
  };
  const calledBy = () => {
    const parent = current()?.parent;
    return parent ? nodes().byId.get(parent) : undefined;
  };
  const callees = () => current()?.children.filter((child) => child.call) ?? [];
  const explanation = () => current()?.call?.explain ?? current()?.call?.note ?? "";

  const relChip = (item: CallItem): JSX.Element => (
    <button type="button" class="calls-rel-chip" onClick={() => setPicked(item.id)}>
      <KindIcon kind={callKind(item.call as CallData)} />
      {item.call?.name}
    </button>
  );

  return (
    <section class="fence fence-calls">
      <header class="fence-head">
        <span class="fence-kind">Calls</span>
        <span class="fence-title">{props.data.name}</span>
        <span class="fence-meta">
          {total()} {total() === 1 ? "call" : "calls"}
        </span>
      </header>
      <div class="fence-body">
        <FenceTree
          items={[nodes().root]}
          label="Call tree"
          selectable
          selected={selected()}
          onSelect={setPicked}
          row={(item) => (
            <Show
              when={item.call}
              fallback={<span class="calls-sym is-elided">... {item.elided} more</span>}
            >
              {(call) => (
                <>
                  <KindIcon kind={callKind(call())} />
                  <span class={{ "calls-sym": true, "is-selected": selected() === item.id }}>
                    {call().name}
                  </span>
                  <Show when={call().note}>
                    <span class="calls-note">{call().note}</span>
                  </Show>
                  <Show when={call().at}>
                    {(at) => (
                      <button
                        type="button"
                        class="calls-chip is-pushed"
                        title={at()}
                        onClick={(event) => {
                          event.stopPropagation();
                          copyText(at());
                        }}
                      >
                        {atLabel(at())}
                      </button>
                    )}
                  </Show>
                </>
              )}
            </Show>
          )}
        />
        <div class="calls-strip">
          <div class="calls-strip-label">
            Selected <span>up/down to step through</span>
          </div>
          <Show
            when={current()?.call}
            fallback={
              <p class="calls-explain">
                {current()?.elided} more {current()?.elided === 1 ? "call" : "calls"} not shown.
              </p>
            }
          >
            {(call) => (
              <>
                <div class="calls-strip-head">
                  <KindIcon kind={callKind(call())} />
                  <span class="calls-sym calls-strip-name">{call().name}</span>
                  <Show when={call().at}>
                    <span class="calls-chip">{atLabel(call().at as string)}</span>
                  </Show>
                </div>
                <div class="calls-path">
                  <For each={trail()}>
                    {(step, index) => (
                      <>
                        <Show when={index() > 0}>
                          <span aria-hidden="true">&rsaquo;</span>
                        </Show>
                        <Show when={step.id !== current()?.id} fallback={<b>{step.call?.name}</b>}>
                          <button type="button" onClick={() => setPicked(step.id)}>
                            {step.call?.name}
                          </button>
                        </Show>
                      </>
                    )}
                  </For>
                </div>
                <Show when={explanation()}>
                  <p class="calls-explain">{explanation()}</p>
                </Show>
                <div class="calls-rel">
                  <span>called by</span>
                  <Show when={calledBy()?.call} fallback={<i>none</i>}>
                    {relChip(calledBy() as CallItem)}
                  </Show>
                  <span class="calls-rel-sep" aria-hidden="true" />
                  <span>calls</span>
                  <For each={callees()} fallback={<i>none</i>}>
                    {(callee) => relChip(callee)}
                  </For>
                </div>
              </>
            )}
          </Show>
        </div>
      </div>
    </section>
  );
}
