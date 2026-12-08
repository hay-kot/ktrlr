import type { JSX } from "@solidjs/web";
import { Show, onSettled } from "solid-js";

/**
 * A dialog, as the app's `ui::Dialog`: a header with the title and an X, the body, an error band, and the footer
 * with Cancel on the left and the primary action on the right. Esc or a click outside cancels, Enter takes the
 * primary action. A narrow dialog (a confirm) is 400 px with both buttons at their labels' width; `danger` makes the
 * primary red. While `working`, the primary says so and the dialog stays open, keeping what was typed.
 */
export function Dialog(props: {
  title: string;
  children: JSX.Element;
  primary?: string;
  /** Leave out for a dialog with one answer (Done). */
  onPrimary?: () => void;
  cancel?: string;
  onCancel: () => void;
  danger?: boolean;
  narrow?: boolean;
  working?: string;
  error?: string;
}) {
  let dialog!: HTMLDialogElement;
  onSettled(() => {
    dialog.showModal();
  });
  return (
    <dialog
      ref={(el) => (dialog = el)}
      class={{ dialog: true, "is-narrow": !!props.narrow }}
      aria-label={props.title}
      onCancel={(e) => {
        e.preventDefault();
        props.onCancel();
      }}
      onClick={(e) => {
        if (e.target === dialog) props.onCancel();
      }}
    >
      <form
        class="dialog-panel"
        method="dialog"
        onSubmit={(e) => {
          e.preventDefault();
          if (!props.working) (props.onPrimary ?? props.onCancel)();
        }}
      >
        <header class="dialog-head">
          <h2>{props.title}</h2>
          <button
            type="button"
            class="dialog-x"
            aria-label="Close"
            onClick={() => props.onCancel()}
          >
            ×
          </button>
        </header>
        <div class="dialog-body">{props.children}</div>
        <Show when={props.error}>
          <p class="dialog-error" role="alert">
            {props.error}
          </p>
        </Show>
        <footer class="dialog-foot">
          <Show when={props.onPrimary}>
            <button type="button" class="quiet" onClick={() => props.onCancel()}>
              {props.cancel ?? "Cancel"}
            </button>
          </Show>
          <button
            type="submit"
            class={props.danger ? "danger dialog-primary" : "primary dialog-primary"}
            disabled={!!props.working}
          >
            {props.working || props.primary || "Done"}
          </button>
        </footer>
      </form>
    </dialog>
  );
}
