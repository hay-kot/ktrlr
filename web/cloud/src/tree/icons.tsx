/** The tree's icons, drawn in the text colour so a row's state colours them. 14 px, as the app's row icons. */

export function Chevron(props: { open: boolean }) {
  return (
    <svg class="tree-chevron" viewBox="0 0 12 12" aria-hidden="true">
      <path
        d={props.open ? "M3 4.5 6 7.5 9 4.5" : "M4.5 3 7.5 6 4.5 9"}
        fill="none"
        stroke="currentColor"
        stroke-width="1.4"
        stroke-linecap="round"
        stroke-linejoin="round"
      />
    </svg>
  );
}

export function Caret(props: { open: boolean }) {
  return (
    <svg class="picker-caret" viewBox="0 0 12 12" aria-hidden="true">
      <path
        d={props.open ? "M3 7.5 6 4.5 9 7.5" : "M3 4.5 6 7.5 9 4.5"}
        fill="none"
        stroke="currentColor"
        stroke-width="1.4"
        stroke-linecap="round"
        stroke-linejoin="round"
      />
    </svg>
  );
}

export function FolderIcon() {
  return (
    <svg class="tree-icon" viewBox="0 0 14 14" aria-hidden="true">
      <path
        d="M1.5 3.5a1 1 0 0 1 1-1h3l1.5 1.5h4.5a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1z"
        fill="none"
        stroke="currentColor"
        stroke-width="1.2"
        stroke-linejoin="round"
      />
    </svg>
  );
}

export function DocumentIcon(props: { html?: boolean }) {
  return (
    <svg
      class={{ "tree-icon": true, "is-html": !!props.html }}
      viewBox="0 0 14 14"
      aria-hidden="true"
    >
      <path
        d="M3.5 1.5h4.5l3 3v7.5a.5.5 0 0 1-.5.5h-7a.5.5 0 0 1-.5-.5v-10a.5.5 0 0 1 .5-.5z M8 1.5v3h3"
        fill="none"
        stroke="currentColor"
        stroke-width="1.2"
        stroke-linejoin="round"
      />
    </svg>
  );
}

export function LinkIcon() {
  return (
    <svg class="tree-icon" viewBox="0 0 14 14" aria-hidden="true">
      <path
        d="M6 8a2.5 2.5 0 0 0 3.5 0l2-2A2.5 2.5 0 0 0 8 2.5l-.7.7 M8 6a2.5 2.5 0 0 0-3.5 0l-2 2A2.5 2.5 0 0 0 6 11.5l.7-.7"
        fill="none"
        stroke="currentColor"
        stroke-width="1.2"
        stroke-linecap="round"
      />
    </svg>
  );
}
