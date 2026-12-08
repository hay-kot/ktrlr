import { For, Show, createSignal, onSettled } from "solid-js";
import { type MenuItem, type MenuPlace, menuKey, placeMenu } from "./menuModel";

export type { MenuItem, MenuPlace };

/**
 * A menu, as the app's `ui::menu`: 28 px rows, one highlighted row, Up and Down wrapping past dividers, a letter
 * jumping to the next item with that initial, Enter picking, Esc closing. Opened from a button it hangs below it,
 * left edges aligned, and flips above near the window's bottom; a right-click opens it at the pointer. An item that
 * can't act stays in its place, faded, with a tooltip that says why. A pick runs the item and then closes.
 */
export function Menu(props: {
  label: string;
  items: MenuItem[];
  at: MenuPlace;
  onClose: () => void;
}) {
  const [active, setActive] = createSignal(-1);
  const [spot, setSpot] = createSignal<{ left: number; top: number } | undefined>(undefined);
  let box!: HTMLDivElement;

  const close = () => props.onClose();
  const pick = (at: number) => {
    const item = props.items[at];
    if (!item || item === "divider" || item.disabled) return;
    close();
    item.run();
  };

  const outside = (e: PointerEvent) => {
    if (!box.contains(e.target as Node)) close();
  };
  onSettled(() => {
    // The menu is in the page only after this settles: measuring or focusing it now finds a detached box.
    const frame = requestAnimationFrame(() => {
      const rect = box.getBoundingClientRect();
      setSpot(
        placeMenu(
          props.at,
          { width: rect.width, height: rect.height },
          { width: window.innerWidth, height: window.innerHeight },
        ),
      );
      box.focus();
    });
    document.addEventListener("pointerdown", outside, true);
    window.addEventListener("blur", close);
    window.addEventListener("resize", close);
    return () => {
      cancelAnimationFrame(frame);
      document.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("blur", close);
      window.removeEventListener("resize", close);
    };
  });

  const onKey = (e: KeyboardEvent) => {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === "Tab") {
      close();
      return;
    }
    const move = menuKey(props.items, active(), e.key);
    if (!move) return;
    e.preventDefault();
    e.stopPropagation();
    if ("close" in move) close();
    else if ("pick" in move) pick(move.pick);
    else setActive(move.active);
  };

  return (
    <div
      ref={(el) => (box = el)}
      class="menu"
      role="menu"
      aria-label={props.label}
      tabindex="-1"
      aria-activedescendant={active() >= 0 ? `menu-item-${active()}` : undefined}
      style={{
        left: `${spot()?.left ?? 0}px`,
        top: `${spot()?.top ?? 0}px`,
        // Not visibility: a hidden menu cannot take the focus it asks for once placed.
        opacity: spot() ? "1" : "0",
      }}
      onKeyDown={onKey}
    >
      <For each={props.items.map((item, at) => ({ item, at }))}>
        {(entry) => (
          <Show
            when={entry.item !== "divider" && entry.item}
            fallback={<hr class="menu-divider" />}
          >
            {(item) => (
              <div
                id={`menu-item-${entry.at}`}
                role="menuitem"
                class={{
                  "menu-item": true,
                  "is-active": active() === entry.at,
                  "is-danger": !!item().danger,
                }}
                aria-disabled={item().disabled ? "true" : "false"}
                title={item().disabled || undefined}
                onPointerMove={() => setActive(entry.at)}
                onClick={() => pick(entry.at)}
              >
                <span>{item().label}</span>
                <Show when={item().hint}>
                  <span class="menu-hint">{item().hint}</span>
                </Show>
              </div>
            )}
          </Show>
        )}
      </For>
    </div>
  );
}
