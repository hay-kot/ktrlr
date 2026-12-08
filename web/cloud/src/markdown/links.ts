/**
 * The documents a reader can link to: those pushed from the same machine and project, by their path in the
 * project, each with the reader URL it opens at.
 */
export type Siblings = ReadonlyMap<string, string>;

/** How links in one document resolve. `from` is the document's own path in its project. */
export type DocumentLinks = { from: string; siblings: Siblings };

export type LinkTarget = { kind: "external"; href: string } | { kind: "document"; href: string };

function resolvePath(base: string[], relative: string): string | null {
  const parts = [...base];
  for (const segment of relative.split("/")) {
    if (segment === "" || segment === ".") continue;
    if (segment === "..") {
      if (!parts.length) return null;
      parts.pop();
    } else parts.push(segment);
  }
  return parts.join("/");
}

/**
 * Where a Markdown link leads. A web or mail address opens outside the app. A relative path that names a sibling
 * document opens it: `.hive/...` from the project root, as a checkout's link reads, anything else from the linking
 * document's folder. Everything else leads nowhere, because a pushed path means nothing on the server.
 */
export function linkTarget(href: string, links: DocumentLinks): LinkTarget | null {
  if (/^(https?:|mailto:)/i.test(href)) return { kind: "external", href };
  if (/^[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith("/") || href.startsWith("#"))
    return null;
  let reference = href.replace(/[?#].*$/, "");
  try {
    reference = decodeURIComponent(reference);
  } catch {
    return null;
  }
  const fromRoot = reference.startsWith(".hive/");
  const base = fromRoot ? [] : links.from.split("/").slice(0, -1);
  const resolved = resolvePath(base, fromRoot ? reference.slice(".hive/".length) : reference);
  const target = resolved === null ? undefined : links.siblings.get(resolved);
  return target ? { kind: "document", href: target } : null;
}

/**
 * The sibling a `[[target]]` names, or null. An exact project-root path wins (with `.md` added when the target
 * lacks it), then a path that ends in the target when exactly one does, so `[[foo]]` finds `plans/foo.md`.
 */
export function resolveWikilink(target: string, siblings: Siblings): string | null {
  const wanted = target.trim().replace(/^\/+/, "");
  if (!wanted) return null;
  const candidates = wanted.toLowerCase().endsWith(".md") ? [wanted] : [wanted, `${wanted}.md`];
  for (const candidate of candidates) {
    const hit = siblings.get(candidate);
    if (hit) return hit;
  }
  const matches = new Set<string>();
  for (const [path, href] of siblings) {
    if (candidates.some((candidate) => path.endsWith(`/${candidate}`))) matches.add(href);
  }
  return matches.size === 1 ? [...matches][0]! : null;
}
