import { createSignal, onSettled } from "solid-js";
import { type Spec, clampWidth, dragged, keptWidth, keyed, storageKey } from "./sideWidth";

/** Half the 6 px grab area: the edge centres on the panel's border. */
const HALF_EDGE = 3;

function storage(): Storage | undefined {
  try {
    return window.localStorage;
  } catch {
    // Private windows and blocked storage throw on access; the panel then keeps its width for this page only.
    return undefined;
  }
}

/**
 * A resizable side panel: `width()` is the panel's width in px, already held within its limits, and `Edge` is its
 * grab area, placed as a child of the box the panel stands in (that box must be `position: relative`). The edge's
 * room is that box's width.
 */
export function createSideWidth(spec: Spec) {
  const [wanted, setWanted] = createSignal(keptWidth(spec, storage()));
  const [room, setRoom] = createSignal(Infinity);
  const [held, setHeld] = createSignal(false);
  const width = () => clampWidth(wanted(), spec, room());

  const keep = (next: number) => {
    setWanted(next);
    storage()?.setItem(storageKey(spec.key), String(next));
  };
  const reset = () => {
    setWanted(spec.default);
    storage()?.removeItem(storageKey(spec.key));
  };

  /**
   * `gap` is the space between the panel and what stands beside it, when the panel has no border of its own: the
   * edge then sits in the middle of that space, clear of the panel's text.
   */
  function Edge(props: { label: string; gap?: number }) {
    let edge!: HTMLDivElement;
    let press: { x: number; width: number } | null = null;
    const finish = () => {
      if (!press) return;
      press = null;
      setHeld(false);
      keep(width());
    };

    onSettled(() => {
      const box = edge.parentElement!;
      setRoom(box.clientWidth);
      const sizes = new ResizeObserver(() => setRoom(box.clientWidth));
      sizes.observe(box);
      return () => sizes.disconnect();
    });

    const placed = () => {
      const at = `${width() + (props.gap ?? 0) / 2 - HALF_EDGE}px`;
      return spec.side === "left" ? { left: at } : { right: at };
    };

    return (
      <div
        ref={(el) => (edge = el)}
        class={{ "side-edge": true, "is-held": held() }}
        style={placed()}
        role="separator"
        aria-orientation="vertical"
        aria-label={props.label}
        aria-valuenow={width()}
        aria-valuemin={spec.min}
        aria-valuemax={clampWidth(Infinity, spec, room())}
        tabindex="0"
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          e.preventDefault();
          edge.setPointerCapture(e.pointerId);
          press = { x: e.clientX, width: width() };
          setHeld(true);
        }}
        onPointerMove={(e) => {
          if (press) setWanted(dragged(press.width, e.clientX - press.x, spec, room()));
        }}
        onPointerUp={finish}
        onLostPointerCapture={finish}
        onDblClick={reset}
        onKeyDown={(e) => {
          if (e.key === "Home") {
            e.preventDefault();
            reset();
            return;
          }
          const next = keyed(e.key, width(), spec, room());
          if (next === undefined) return;
          e.preventDefault();
          keep(next);
        }}
      />
    );
  }

  return { width, Edge };
}
