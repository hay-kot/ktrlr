import { createSignal } from "solid-js";

// The app routes on the client; the server answers every page path with index.html.
const [location, setLocation] = createSignal(currentLocation());

function currentLocation() {
  return { path: window.location.pathname, query: new URLSearchParams(window.location.search) };
}

window.addEventListener("popstate", () => setLocation(currentLocation()));

export { location };

export function navigate(to: string, options: { replace?: boolean } = {}) {
  if (options.replace) window.history.replaceState(null, "", to);
  else window.history.pushState(null, "", to);
  setLocation(currentLocation());
}

/** A link that moves without a page load. A modified click (new tab) keeps the browser's own behaviour. */
export function follow(event: MouseEvent, to: string) {
  if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)
    return;
  event.preventDefault();
  navigate(to);
}
