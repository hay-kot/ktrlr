import { For, Show } from "solid-js";
import { follow } from "../router";

export type Crumb = { label: string; href?: string };

/** `Drive / <machine> / <project> / <folder> / ... / <document>`: each a link but the last, which is where you are. */
export function Crumbs(props: { trail: Crumb[] }) {
  return (
    <nav class="crumbs" aria-label="Breadcrumbs">
      <For each={props.trail.map((crumb, at) => ({ crumb, last: at === props.trail.length - 1 }))}>
        {(step) => (
          <>
            <Show
              when={!step.last && step.crumb.href}
              fallback={
                <span class="crumb-here" aria-current={step.last ? "page" : undefined}>
                  {step.crumb.label}
                </span>
              }
            >
              {(href) => (
                <a href={href()} onClick={(e) => follow(e, href())}>
                  {step.crumb.label}
                </a>
              )}
            </Show>
            <Show when={!step.last}>
              <span class="crumb-sep" aria-hidden="true">
                /
              </span>
            </Show>
          </>
        )}
      </For>
    </nav>
  );
}
