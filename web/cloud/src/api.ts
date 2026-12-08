// The server's /api/v1 JSON (crates/cloud-proto). Field names match the Rust structs.

export type Account = {
  id: string;
  email: string;
  display_name?: string;
  created_at: string;
  last_sign_in_at?: string;
};

export type ApiToken = {
  id: string;
  name: string;
  scope: "read" | "push";
  expires_at?: string;
  last_used_at?: string;
  created_at: string;
};

export type TokenCreated = { secret: string; token: ApiToken };

export type DocumentKind = "markdown" | "html";

export type Document = {
  id: string;
  machine: string;
  project: string;
  path: string;
  kind: DocumentKind;
  title?: string;
  sha256: string;
  size: number;
  version: number;
  created_at: string;
  updated_at: string;
};

/** A document's live read link in a listing; no `expires_at` means it never expires. */
export type DocumentLink = { expires_at?: string };

/** A document as `/documents` lists it: `link` is null when it has no live link. */
export type ListedDocument = Document & { link: DocumentLink | null };

/** One source, `(machine, project)`, from `/projects`. The same project on two machines is two of these. */
/** What a Drive project is, from its folder, as the hub's push names it. */
export type ProjectKind = "repo" | "workspace" | "shared" | "personal";

export type ProjectSummary = {
  machine: string;
  project: string;
  /** Absent for a project pushed only by a hub that predates kinds. */
  kind?: ProjectKind;
  documents: number;
  updated_at: string;
  links: number;
};

/** `frame_url`: for an HTML document, the sandboxed frame's URL on the usercontent origin, for this version only. */
export type DocumentBody = { document: Document; content: string; frame_url?: string };

export type Share = {
  id: string;
  slug: string;
  document: Document;
  expires_at?: string;
  created_at: string;
};

/** What an anonymous reader of a share link gets: no machine, project or email. */
export type SharedDocument = {
  name: string;
  kind: DocumentKind;
  title?: string;
  owner?: string;
  updated_at: string;
  /** The version the reader sees: a new thread names it, and a stale one answers 409. */
  sha256: string;
  content: string;
  frame_url?: string;
};

/** A run of plain text; `hit` marks the words a search matched. Shown as text, never as markup. */
export type TextPart = { text: string; hit: boolean };

/** One document a search found, best first. `snippet` is empty when only the title or path matched. */
export type SearchHit = {
  document: Document;
  title: TextPart[];
  path: TextPart[];
  snippet: TextPart[];
};

/** 1-based source lines (front matter included) and the rendered text the reader selected. */
export type Anchor = {
  start_line: number;
  end_line: number;
  quote: string;
  /** For an HTML document: text around the quote, and the element that holds it. Omitted when empty. */
  prefix?: string;
  suffix?: string;
  selector?: string;
  tag?: string;
};

/** `agent` is the API token's name when an agent wrote through one. `id` is absent for an anonymous reader. */
export type Author = { name: string; agent?: string; id?: string };

export type Comment = {
  id: string;
  thread_id: string;
  /** Absent for a deleted first comment, which stays as a tombstone so its replies keep their place. */
  author?: Author;
  body: string;
  deleted: boolean;
  created_at: string;
  edited_at?: string;
};

export type Thread = {
  id: string;
  author: Author;
  /** Absent for a general thread about the whole document. */
  anchor?: Anchor;
  /** The quote is no longer in the document. */
  outdated: boolean;
  resolved_at?: string;
  resolved_by?: Author;
  created_at: string;
  comments: Comment[];
};

export type Viewer = { account?: string; is_owner: boolean; can_comment: boolean };

export type ThreadList = {
  document_sha256: string;
  viewer: Viewer;
  threads: Thread[];
  next?: string;
};

/** Where a document's threads live: its owner reaches them by id, anyone with the link by slug. */
export type ThreadsAt = { owner: string } | { link: string };

export function threadsBase(at: ThreadsAt): string {
  return "owner" in at
    ? `/documents/${encodeURIComponent(at.owner)}`
    : `/public/${encodeURIComponent(at.link)}`;
}

export class ApiFailure extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  const response = await fetch(`/api/v1${path}`, {
    method,
    credentials: "same-origin",
    headers: body === undefined ? {} : { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) {
    let message = `the server answered ${response.status}`;
    if (response.status === 429) {
      const wait = response.headers.get("Retry-After");
      message = wait
        ? `Too many tries. Try again in ${waitWords(Number(wait))}.`
        : "Too many tries. Try again later.";
    } else {
      try {
        const error = (await response.json()) as { error?: string };
        if (error.error) message = sentence(error.error);
      } catch {
        // Not JSON: a proxy's page. The status says enough.
      }
    }
    throw new ApiFailure(response.status, message);
  }
  if (response.status === 202 || response.status === 204) return undefined as T;
  return (await response.json()) as T;
}

/** The server's largest page for documents and projects. */
const PAGE_MOST = 200;

/** The server lists in pages; every caller here wants the whole list, so this follows `next` to the end. */
async function allPages<P extends { next?: string }, T>(
  path: string,
  items: (page: P) => T[],
): Promise<{ last: P; all: T[] }> {
  const all: T[] = [];
  let after: string | undefined;
  for (;;) {
    const sep = path.includes("?") ? "&" : "?";
    const page = await call<P>(
      "GET",
      after === undefined ? path : `${path}${sep}after=${encodeURIComponent(after)}`,
    );
    all.push(...items(page));
    if (!page.next) return { last: page, all };
    after = page.next;
  }
}

function waitWords(secs: number): string {
  if (!Number.isFinite(secs) || secs <= 90) return `${Math.max(1, Math.round(secs || 1))} seconds`;
  return `${Math.ceil(secs / 60)} minutes`;
}

/** The server writes lowercase fragments ("that code is wrong or has expired: ask for a new one"); the page shows sentences. */
function sentence(text: string): string {
  const first = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?]$/.test(first) ? first : `${first}.`;
}

export const api = {
  me: () => call<Account>("GET", "/me"),
  sendCode: (email: string) => call<void>("POST", "/auth/code", { email }),
  verify: (email: string, code: string) => call<Account>("POST", "/auth/verify", { email, code }),
  signOut: () => call<void>("POST", "/auth/sign-out"),
  signOutOthers: () => call<{ ended: number }>("POST", "/auth/sign-out-others"),
  rename: (display_name: string) => call<Account>("PATCH", "/me", { display_name }),
  tokens: () => call<ApiToken[]>("GET", "/tokens"),
  createToken: (name: string, scope: string, expires_in: string) =>
    call<TokenCreated>("POST", "/tokens", { name, scope, expires_in }),
  revokeToken: (id: string) => call<void>("DELETE", `/tokens/${encodeURIComponent(id)}`),
  projects: async () =>
    (
      await allPages<{ projects: ProjectSummary[]; next?: string }, ProjectSummary>(
        `/projects?limit=${PAGE_MOST}`,
        (p) => p.projects,
      )
    ).all,
  /** One source's documents: the tree loads the project it shows, never the whole account. */
  documentsIn: async (source: { machine: string; project: string }) =>
    (
      await allPages<{ documents: ListedDocument[]; next?: string }, ListedDocument>(
        `/documents?machine=${encodeURIComponent(source.machine)}&project=${encodeURIComponent(source.project)}&limit=${PAGE_MOST}`,
        (p) => p.documents,
      )
    ).all,
  /** The account's newest pushes across every project: the list sorts by last push, so one page is enough. */
  latest: async (n: number) =>
    (await call<{ documents: ListedDocument[] }>("GET", `/documents?limit=${n}`)).documents,
  document: (id: string) => call<DocumentBody>("GET", `/documents/${encodeURIComponent(id)}`),
  shares: async () =>
    (await allPages<{ shares: Share[]; next?: string }, Share>("/shares", (p) => p.shares)).all,
  share: (id: string, expires_in: string) =>
    call<Share>("PUT", `/documents/${encodeURIComponent(id)}/share`, { expires_in }),
  unshare: (id: string) => call<void>("DELETE", `/documents/${encodeURIComponent(id)}/share`),
  deleteDocument: (id: string) => call<void>("DELETE", `/documents/${encodeURIComponent(id)}`),
  /** The whole account's documents, or one source's when `source` is given. */
  search: (q: string, source?: { machine: string; project: string }) =>
    call<SearchHit[]>(
      "GET",
      `/search?q=${encodeURIComponent(q)}${
        source
          ? `&machine=${encodeURIComponent(source.machine)}&project=${encodeURIComponent(source.project)}`
          : ""
      }`,
    ),
  shared: (slug: string) => call<SharedDocument>("GET", `/public/${encodeURIComponent(slug)}`),
  threads: async (at: ThreadsAt): Promise<ThreadList> => {
    const { last, all } = await allPages<ThreadList, Thread>(
      `${threadsBase(at)}/threads`,
      (p) => p.threads,
    );
    return { ...last, threads: all, next: undefined };
  },
  createThread: (at: ThreadsAt, document_sha256: string, body: string, anchor?: Anchor) =>
    call<Thread>("POST", `${threadsBase(at)}/threads`, { document_sha256, anchor, body }),
  reply: (at: ThreadsAt, thread: string, body: string) =>
    call<Comment>("POST", `${threadsBase(at)}/threads/${encodeURIComponent(thread)}/comments`, {
      body,
    }),
  resolve: (at: ThreadsAt, thread: string, resolved: boolean) =>
    call<Thread>("PATCH", `${threadsBase(at)}/threads/${encodeURIComponent(thread)}`, { resolved }),
  editComment: (at: ThreadsAt, comment: string, body: string) =>
    call<Comment>("PATCH", `${threadsBase(at)}/comments/${encodeURIComponent(comment)}`, { body }),
  deleteComment: (at: ThreadsAt, comment: string) =>
    call<void>("DELETE", `${threadsBase(at)}/comments/${encodeURIComponent(comment)}`),
};

/** The URL of a document's live signals (`hello`, `threads`, `document`, `closed`). */
export const eventsUrl = (at: ThreadsAt) => `/api/v1${threadsBase(at)}/events`;
