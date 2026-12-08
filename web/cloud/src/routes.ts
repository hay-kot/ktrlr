/**
 * The signed-in app's routes, without a DOM. Every main-pane view has its own path, so each deep-links and survives
 * a reload. Machine and project are one `encodeURIComponent` segment each: a project such as `acme/harbour` holds a
 * slash. Folder segments follow one per folder level.
 */
import type { Source } from "./tree/model";

export type Route =
  | { kind: "home" }
  | { kind: "shared" }
  | { kind: "drive"; source: Source; folder: string }
  | { kind: "document"; id: string };

const segment = (text: string) => encodeURIComponent(text);

function decoded(part: string): string | undefined {
  try {
    return decodeURIComponent(part);
  } catch {
    return undefined;
  }
}

/** The route a path shows; undefined for a path that is none of them (the app shows the Drive home). */
export function routeFrom(path: string): Route | undefined {
  const parts = path.split("/").filter(Boolean);
  if (!parts.length) return { kind: "home" };
  const [head, ...rest] = parts as [string, ...string[]];
  if (head === "shared" && !rest.length) return { kind: "shared" };
  if (head === "documents" && rest.length === 1) {
    const id = decoded(rest[0]!);
    return id ? { kind: "document", id } : undefined;
  }
  if (head === "drive" && rest.length >= 2) {
    const all = rest.map(decoded);
    if (all.some((p) => !p)) return undefined;
    const [machine, project, ...folders] = all as string[];
    // A folder segment with a slash in it names no folder: folders are one level per segment.
    if (folders.some((f) => f.includes("/"))) return undefined;
    return {
      kind: "drive",
      source: { machine: machine!, project: project! },
      folder: folders.join("/"),
    };
  }
  return undefined;
}

export const HOME_HREF = "/";
export const SHARED_HREF = "/shared";

export const documentHref = (id: string) => `/documents/${segment(id)}`;

/** A project's root (`folder` empty) or one of its folders. */
export function driveHref(source: Source, folder = ""): string {
  const base = `/drive/${segment(source.machine)}/${segment(source.project)}`;
  return folder ? `${base}/${folder.split("/").map(segment).join("/")}` : base;
}

/** Where an old `?view=` link goes now: `?view=shared` to `/shared`, `?view=recent` to the Drive home. */
export function redirectFor(path: string, query: URLSearchParams): string | undefined {
  const view = query.get("view");
  if (view === null) return undefined;
  if (view === "shared" && (path === "/" || path === "")) return SHARED_HREF;
  const rest = new URLSearchParams(query);
  rest.delete("view");
  const search = rest.toString();
  if (view === "recent" && (path === "/" || path === ""))
    return `${HOME_HREF}${search ? `?${search}` : ""}`;
  // A document link that carried the list it was opened from: the document stays, the view goes.
  return `${path}${search ? `?${search}` : ""}`;
}
