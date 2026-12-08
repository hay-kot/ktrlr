import { createSignal } from "solid-js";

const query = matchMedia("(prefers-color-scheme: dark)");
const [colorScheme, setColorScheme] = createSignal<"dark" | "light">(
  query.matches ? "dark" : "light",
);
query.addEventListener("change", (event) => setColorScheme(event.matches ? "dark" : "light"));

/** The colour scheme in view, for output that bakes colours in (mermaid's SVG). */
export { colorScheme };
