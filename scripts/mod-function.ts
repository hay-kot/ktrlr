const LISTS = ["spaces", "panes", "agents", "allAgents"];

/** Freezes a value and everything in it, as the app locks the lists it shares between mods. */
export function locked<T>(value: T): T {
  if (value && typeof value === "object") {
    Object.values(value).forEach(locked);
    Object.freeze(value);
  }
  return value;
}

/** Runs a mod's source with `bindings` standing in for its imports, under the app's two rules that a plain
 *  `new Function` would hide: the session, pane and agent lists are locked, and module code is strict, so a write
 *  to one throws instead of doing nothing. The lists are copied first: a test may go on changing its own rows. */
export function modFunction(bindings: Record<string, unknown>, body: string): any {
  const given = { ...bindings };
  for (const name of LISTS) {
    const read = given[name];
    if (typeof read === "function") given[name] = () => locked(structuredClone(read()));
  }
  return new Function(...Object.keys(given), `"use strict";\n${body}`)(...Object.values(given));
}
