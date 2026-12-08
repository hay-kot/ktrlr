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

export type DocumentBody = { document: Document; content: string };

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
  content: string;
};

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

function waitWords(secs: number): string {
  if (!Number.isFinite(secs) || secs <= 90) return `${Math.max(1, Math.round(secs || 1))} seconds`;
  return `${Math.ceil(secs / 60)} minutes`;
}

/** The server writes lowercase fragments ("that code is wrong: 4 tries left"); the page shows sentences. */
function sentence(text: string): string {
  const first = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?]$/.test(first) ? first : `${first}.`;
}

export const api = {
  me: () => call<Account>("GET", "/me"),
  sendCode: (email: string) => call<void>("POST", "/auth/code", { email }),
  verify: (email: string, code: string) => call<Account>("POST", "/auth/verify", { email, code }),
  signOut: () => call<void>("POST", "/auth/sign-out"),
  rename: (display_name: string) => call<Account>("PATCH", "/me", { display_name }),
  tokens: () => call<ApiToken[]>("GET", "/tokens"),
  createToken: (name: string, scope: string, expires_in: string) =>
    call<TokenCreated>("POST", "/tokens", { name, scope, expires_in }),
  revokeToken: (id: string) => call<void>("DELETE", `/tokens/${encodeURIComponent(id)}`),
  documents: () => call<Document[]>("GET", "/documents"),
  document: (id: string) => call<DocumentBody>("GET", `/documents/${encodeURIComponent(id)}`),
  shares: () => call<Share[]>("GET", "/shares"),
  share: (id: string, expires_in: string) =>
    call<Share>("PUT", `/documents/${encodeURIComponent(id)}/share`, { expires_in }),
  unshare: (id: string) => call<void>("DELETE", `/documents/${encodeURIComponent(id)}/share`),
  shared: (slug: string) => call<SharedDocument>("GET", `/public/${encodeURIComponent(slug)}`),
};
