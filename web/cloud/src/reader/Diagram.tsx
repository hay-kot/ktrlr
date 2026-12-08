import type { JSX } from "@solidjs/web";
import { Show, createEffect, createSignal, onSettled } from "solid-js";
import { mountDiagram, mountedSvg } from "../diagram/sanitize";
import { type FullPage, type FullPageEvent, fullPage } from "../diagram/fullpage";
import {
  CLICK_SLOP,
  type Point,
  type Size,
  type View,
  canPan,
  center,
  inline,
  panBy,
  stepIn,
  stepOut,
  svgSize,
  wheelScale,
  zoomAt,
} from "../diagram/view";

/** Sizes the rendered SVG to the diagram's own size, so the view's transform alone scales it. */
function prepare(canvas: HTMLElement): Size | null {
  const svg = mountedSvg(canvas);
  if (!svg) return null;
  const size = svgSize(svg);
  if (!size) return null;
  svg.setAttribute("width", String(size.width));
  svg.setAttribute("height", String(size.height));
  svg.style.maxWidth = "none";
  return size;
}

const transform = (view: View) => `translate(${view.x}px, ${view.y}px) scale(${view.scale})`;
const percent = (view: View) => `${Math.round(view.scale * 100)}%`;

/**
 * Drag to pan with any pointer, and pinch with two, on `el`. A press that ends without moving past CLICK_SLOP
 * calls `click`. Pointer capture keeps a drag going outside the element.
 */
function pointerPanZoom(
  el: HTMLElement,
  on: { pan: (by: Point) => void; pinch?: (ratio: number, at: Point) => void; click?: () => void },
) {
  const pointers = new Map<number, Point>();
  let start: Point | null = null;
  let moved = false;
  const local = (e: PointerEvent): Point => {
    const box = el.getBoundingClientRect();
    return { x: e.clientX - box.left, y: e.clientY - box.top };
  };
  const spread = () => {
    const [a, b] = [...pointers.values()];
    return {
      distance: Math.hypot(a.x - b.x, a.y - b.y),
      mid: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 },
    };
  };
  el.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    if ((e.target as Element).closest("button")) return;
    el.setPointerCapture(e.pointerId);
    pointers.set(e.pointerId, local(e));
    if (pointers.size === 1) {
      start = local(e);
      moved = false;
    }
  });
  el.addEventListener("pointermove", (e) => {
    const last = pointers.get(e.pointerId);
    if (!last) return;
    const now = local(e);
    if (pointers.size === 2 && on.pinch) {
      const before = spread();
      pointers.set(e.pointerId, now);
      const after = spread();
      if (before.distance > 0) on.pinch(after.distance / before.distance, after.mid);
      moved = true;
      return;
    }
    pointers.set(e.pointerId, now);
    if (!moved && start && Math.hypot(now.x - start.x, now.y - start.y) < CLICK_SLOP) return;
    moved = true;
    on.pan({ x: now.x - last.x, y: now.y - last.y });
  });
  const end = (e: PointerEvent, cancelled: boolean) => {
    if (!pointers.delete(e.pointerId)) return;
    if (pointers.size === 0) {
      if (!moved && !cancelled) on.click?.();
      start = null;
    }
  };
  el.addEventListener("pointerup", (e) => end(e, false));
  el.addEventListener("pointercancel", (e) => end(e, true));
}

function Controls(props: {
  view: View;
  onZoom: (to: "in" | "out" | "fit") => void;
  fitLabel: string;
  children?: JSX.Element;
}) {
  return (
    <div class="diagram-controls">
      <button
        type="button"
        class="diagram-button"
        aria-label="Zoom out"
        title="Zoom out"
        disabled={stepOut(props.view.scale) === null}
        onClick={() => props.onZoom("out")}
      >
        −
      </button>
      <button
        type="button"
        class="diagram-button diagram-percent"
        aria-label={props.fitLabel}
        title={props.fitLabel}
        onClick={() => props.onZoom("fit")}
      >
        {percent(props.view)}
      </button>
      <button
        type="button"
        class="diagram-button"
        aria-label="Zoom in"
        title="Zoom in"
        disabled={stepIn(props.view.scale) === null}
        onClick={() => props.onZoom("in")}
      >
        +
      </button>
      {props.children}
    </div>
  );
}

/**
 * A rendered Mermaid diagram (Hayden, t-r5yhwlv1): inline it fits the column down to a readable size and pans past
 * that; a click, Enter or the expand button opens it full page, fitted to the window, where a drag pans and the
 * wheel, a pinch or the buttons zoom. Escape or × closes it and puts focus back on the diagram.
 */
export function Diagram(props: { svg: string }) {
  let box = undefined as unknown as HTMLDivElement;
  let canvas = undefined as unknown as HTMLDivElement;
  let dialog = undefined as unknown as HTMLDialogElement;
  let fullBox = undefined as unknown as HTMLDivElement;
  let fullCanvas = undefined as unknown as HTMLDivElement;

  // The model lives in plain variables: event handlers read it right after they change it, and a signal read in the
  // same tick as its write still returns the old value. The signals below only carry it to the page.
  let size: Size | null = null;
  let width = 0;
  let height = 120;
  let view: View = { scale: 1, x: 0, y: 0 };
  let full: FullPage<HTMLElement> = { open: false };
  const [shown, setShown] = createSignal({ ready: false, height, view, full: view });

  const fullView = () => (full.open ? full.view : { scale: 1, x: 0, y: 0 });
  const commit = () => setShown({ ready: !!size, height, view, full: fullView() });
  const viewport = () => ({ width, height });

  const reset = () => {
    if (!size || !width) return;
    const first = inline(size, width);
    height = first.height;
    view = first.view;
  };
  const zoomInline = (to: "in" | "out" | "fit") => {
    if (!size) return;
    if (to === "fit") reset();
    else {
      const scale = to === "in" ? stepIn(view.scale) : stepOut(view.scale);
      if (scale !== null) view = zoomAt(view, scale, center(viewport()), size, viewport());
    }
    commit();
  };

  /** Feeds the full-page view one event; true when it changed anything. */
  const send = (event: FullPageEvent<HTMLElement>) => {
    const result = fullPage(full, event);
    const changed = result.state !== full;
    full = result.state;
    commit();
    if (!full.open && dialog.open) dialog.close();
    result.focus?.focus();
    return changed;
  };
  const fullViewport = (): Size => ({ width: fullBox.clientWidth, height: fullBox.clientHeight });
  const openFull = () => {
    if (!size) return;
    mountDiagram(fullCanvas, props.svg);
    prepare(fullCanvas);
    dialog.showModal();
    send({ type: "open", returnTo: box, diagram: size, viewport: fullViewport() });
  };

  const onResize = () => {
    if (full.open) send({ type: "resize", viewport: fullViewport() });
  };

  // A new colour scheme renders the diagram again: measure the new SVG once it is in the page.
  createEffect(
    () => props.svg,
    (markup) => {
      mountDiagram(canvas, markup);
      queueMicrotask(() => {
        size = prepare(canvas);
        width = box.clientWidth;
        reset();
        if (full.open) {
          mountDiagram(fullCanvas, markup);
          prepare(fullCanvas);
        }
        commit();
      });
    },
  );

  onSettled(() => {
    const measure = new ResizeObserver(() => {
      if (box.clientWidth === width) return;
      width = box.clientWidth;
      reset();
      commit();
    });
    measure.observe(box);
    pointerPanZoom(box, {
      pan: (by) => {
        if (!size || !canPan(view, size, viewport())) return;
        view = panBy(view, by, size, viewport());
        commit();
      },
      click: openFull,
    });
    // Inline, the wheel scrolls the page; with ⌘ or Ctrl (and a trackpad pinch, which arrives as Ctrl) it zooms.
    box.addEventListener(
      "wheel",
      (e) => {
        if (!size || !(e.ctrlKey || e.metaKey)) return;
        e.preventDefault();
        const rect = box.getBoundingClientRect();
        const at = { x: e.clientX - rect.left, y: e.clientY - rect.top };
        view = zoomAt(view, wheelScale(view.scale, e.deltaY), at, size, viewport());
        commit();
      },
      { passive: false },
    );

    pointerPanZoom(fullBox, {
      pan: (by) => send({ type: "drag", by }),
      pinch: (ratio, at) => send({ type: "pinch", ratio, at }),
    });
    fullBox.addEventListener(
      "wheel",
      (e) => {
        e.preventDefault();
        const rect = fullBox.getBoundingClientRect();
        send({
          type: "wheel",
          deltaY: e.deltaY,
          at: { x: e.clientX - rect.left, y: e.clientY - rect.top },
        });
      },
      { passive: false },
    );
    window.addEventListener("resize", onResize);
    return () => {
      measure.disconnect();
      window.removeEventListener("resize", onResize);
    };
  });

  return (
    <figure class="fence fence-mermaid diagram">
      <div
        class="diagram-viewport"
        style={{ height: `${shown().height}px` }}
        tabindex="0"
        role="button"
        aria-label="Diagram. Press Enter to open it full page"
        aria-haspopup="dialog"
        ref={(el) => (box = el)}
        onKeyDown={(e) => {
          if (e.target !== box || (e.key !== "Enter" && e.key !== " ")) return;
          e.preventDefault();
          openFull();
        }}
      >
        <div
          class="diagram-canvas"
          style={{ transform: transform(shown().view) }}
          ref={(el) => (canvas = el)}
        />
      </div>
      <Show when={shown().ready}>
        <Controls view={shown().view} onZoom={zoomInline} fitLabel="Reset zoom">
          <button
            type="button"
            class="diagram-button"
            aria-label="Open full page"
            title="Open full page"
            onClick={openFull}
          >
            ⤢
          </button>
        </Controls>
      </Show>

      <dialog
        class="diagram-full"
        aria-label="Diagram"
        ref={(el) => (dialog = el)}
        onClose={() => {
          if (full.open) send({ type: "close" });
        }}
        onKeyDown={(e) => {
          if (e.metaKey || e.ctrlKey || e.altKey) return;
          if (send({ type: "key", key: e.key })) e.preventDefault();
        }}
      >
        <div class="diagram-full-bar">
          <p class="diagram-full-title">diagram</p>
          <Controls
            view={shown().full}
            onZoom={(to) => send({ type: "zoom", to })}
            fitLabel="Fit to window"
          >
            <button
              type="button"
              class="diagram-button"
              aria-label="Close"
              title="Close (Esc)"
              onClick={() => send({ type: "close" })}
            >
              ×
            </button>
          </Controls>
        </div>
        <div class="diagram-full-viewport" ref={(el) => (fullBox = el)}>
          <div
            class="diagram-canvas"
            style={{ transform: transform(shown().full) }}
            ref={(el) => (fullCanvas = el)}
          />
        </div>
      </dialog>
    </figure>
  );
}
