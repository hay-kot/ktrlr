import type { JSX } from "@solidjs/web";
import { Show, createEffect, createMemo, createSignal } from "solid-js";
import { CallsFence } from "../fences/CallsFence";
import { ChartFence } from "../fences/ChartFence";
import { ForgeFence } from "../fences/ForgeFence";
import { TreeFence } from "../fences/TreeFence";
import { parseChart } from "../fences/chart";
import { parseCalls, parseForge, parseTree } from "../fences/data";
import { highlight } from "../markdown/highlight";
import { mermaidError, renderMermaid } from "../markdown/mermaid";
import { Diagram } from "./Diagram";
import { type Part, renderFenceSource } from "../markdown/render";
import { colorScheme } from "./scheme";

type FencePart = Extract<Part, { kind: "fence" }>;

/** Finds the reader URL of a path a tree fence names, or nothing. */
export type LinkFor = (path: string, root?: string) => string | undefined;

type Spec = (source: string, linkFor: LinkFor) => () => JSX.Element;

// Parsing happens in the spec, before any component mounts, so a bad body shows its error and the raw source
// instead of a broken component.
const SPECS: Record<string, Spec> = {
  "ktrlr-tree": (source, linkFor) => {
    const data = parseTree(source);
    return () => <TreeFence data={data} linkFor={(path) => linkFor(path, data.root)} />;
  },
  "ktrlr-calls": (source) => {
    const data = parseCalls(source);
    return () => <CallsFence data={data} />;
  },
  "ktrlr-forge": (source) => {
    const data = parseForge(source);
    return () => <ForgeFence data={data} />;
  },
  "ktrlr-chart": (source) => {
    const data = parseChart(source);
    return () => <ChartFence data={data} />;
  },
  mermaid: (source) => () => <Mermaid source={source} />,
};

export function isFence(lang: string): boolean {
  return lang in SPECS;
}

export function Fence(props: { part: FencePart; linkFor: LinkFor }) {
  const lang = createMemo(() => props.part.lang);
  const source = createMemo(() => props.part.source);
  const built = createMemo(() => {
    try {
      return { view: SPECS[lang()]!(source(), props.linkFor) };
    } catch (error) {
      return { error: error instanceof Error ? error.message : String(error) };
    }
  });
  const lines = () =>
    props.part.lines
      ? { "data-source-start": props.part.lines[0], "data-source-end": props.part.lines[1] }
      : {};
  return (
    <div class="fence-host" {...lines()}>
      <Show when={built().view} fallback={<FenceSource part={props.part} error={built().error} />}>
        {(view) => view()()}
      </Show>
    </div>
  );
}

/** The fence as a code block, with why its component did not render above it. */
function FenceSource(props: { part: FencePart; error?: string }) {
  return (
    <>
      <Show when={props.error}>
        <p class="fence-error" role="note">
          <code>{props.part.lang}</code> did not render: {props.error}
        </p>
      </Show>
      <div class="markdown" innerHTML={renderFenceSource(props.part, highlight)} />
    </>
  );
}

function Mermaid(props: { source: string }) {
  const [svg, setSvg] = createSignal("");
  const [error, setError] = createSignal("");

  // Mermaid bakes colours into the SVG, so a scheme change renders it again.
  createEffect(
    () => [props.source, colorScheme()] as const,
    ([source]) => {
      let current = true;
      renderMermaid(source).then(
        (markup) => {
          if (!current) return;
          setSvg(markup);
          setError("");
        },
        (e: unknown) => {
          if (current) setError(mermaidError(e));
        },
      );
      return () => {
        current = false;
      };
    },
  );

  return (
    <Show
      when={!error()}
      fallback={
        <FenceSource
          part={{ kind: "fence", lang: "mermaid", source: props.source }}
          error={error()}
        />
      }
    >
      <Show when={svg()} fallback={<figure class="fence fence-mermaid" aria-busy="true" />}>
        {(markup) => <Diagram svg={markup()} />}
      </Show>
    </Show>
  );
}
