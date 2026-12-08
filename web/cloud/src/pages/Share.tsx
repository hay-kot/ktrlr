import { For, Match, Show, Switch, createEffect, createSignal } from "solid-js";
import { type Document, type Share, type SharedDocument, api } from "../api";
import { Commented } from "../comments/Comments";
import { Reader, when } from "../reader/Reader";

export const EXPIRIES = [
  ["", "Never"],
  ["30d", "30 days"],
  ["7d", "7 days"],
  ["1d", "1 day"],
] as const;

export const shareUrl = (slug: string) => `${window.location.origin}/s/${encodeURIComponent(slug)}`;

/** The slug in a `/s/<slug>` path. */
export function shareSlug(path: string): string | undefined {
  const match = /^\/s\/([^/]+)\/?$/.exec(path);
  return match ? decodeURIComponent(match[1]!) : undefined;
}

/**
 * The owner's read link for one document: make it, copy it, change when it expires, revoke it. The panel opens
 * under the reader's header, so the document does not move until the owner asks for it.
 */
export function ShareControl(props: { document: Document }) {
  const [open, setOpen] = createSignal(false);
  // undefined while loading, null when the document has no live link.
  const [share, setShare] = createSignal<Share | null | undefined>(undefined);
  const [expires, setExpires] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [copied, setCopied] = createSignal(false);
  const [armed, setArmed] = createSignal(false);

  createEffect(
    () => [open(), props.document.id] as const,
    ([isOpen, id]) => {
      setShare(undefined);
      setError("");
      setCopied(false);
      setArmed(false);
      if (!isOpen) return;
      let current = true;
      api.shares().then(
        (list) => {
          if (current) setShare(list.find((s) => s.document.id === id) ?? null);
        },
        (e: unknown) => {
          if (current) setError((e as Error).message);
        },
      );
      return () => {
        current = false;
      };
    },
  );

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setError("");
    try {
      await action();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const make = (expiresIn: string) =>
    run(async () => {
      setShare(await api.share(props.document.id, expiresIn));
    });

  const copy = async (slug: string) => {
    try {
      await navigator.clipboard.writeText(shareUrl(slug));
      setCopied(true);
    } catch {
      setError("The browser did not let the page copy. Select the link and copy it.");
    }
  };

  const revoke = () => {
    if (!armed()) {
      setArmed(true);
      return;
    }
    void run(async () => {
      await api.unshare(props.document.id);
      setShare(null);
      setArmed(false);
      setCopied(false);
    });
  };

  return (
    <>
      <button
        type="button"
        class={open() ? "quiet share-toggle is-open" : "quiet share-toggle"}
        aria-expanded={open() ? "true" : "false"}
        aria-controls="share-panel"
        onClick={() => setOpen(!open())}
      >
        Share
      </button>
      <Show when={open()}>
        <div class="share-panel" id="share-panel" role="region" aria-label="Share link">
          <Switch>
            <Match when={share() === undefined && !error()}>
              <p class="fine">Loading…</p>
            </Match>
            <Match when={share()}>
              {(link) => (
                <>
                  <p class="share-lede">
                    Anyone with this link can read the document, without signing in.
                  </p>
                  <div class="install">
                    <span class="addr label">link</span>
                    <code>{shareUrl(link().slug)}</code>
                    <button type="button" class="copy" onClick={() => copy(link().slug)}>
                      {copied() ? "Copied" : "Copy"}
                    </button>
                  </div>
                  <div class="share-row">
                    <label class="field">
                      <span>Expires</span>
                      <select
                        name="share-expires"
                        disabled={busy()}
                        onChange={(e) => {
                          const value = e.currentTarget.value;
                          // The first option names the current expiry; it shows again once the change lands.
                          e.currentTarget.selectedIndex = 0;
                          void make(value);
                        }}
                      >
                        <option value="" disabled selected>
                          {link().expires_at ? when(link().expires_at!) : "Never"}
                        </option>
                        <For each={EXPIRIES}>
                          {([value, words]) => (
                            <option value={value}>{value ? `In ${words}` : words}</option>
                          )}
                        </For>
                      </select>
                    </label>
                    <button
                      type="button"
                      class={armed() ? "danger" : "quiet"}
                      disabled={busy()}
                      onClick={revoke}
                      onBlur={() => setArmed(false)}
                    >
                      {armed() ? "Revoke now" : "Revoke link"}
                    </button>
                  </div>
                </>
              )}
            </Match>
            <Match when={share() === null}>
              <p class="share-lede">
                Make a link anyone can read without signing in. You can revoke it at any time.
              </p>
              <form
                class="form row-form"
                onSubmit={(e) => {
                  e.preventDefault();
                  void make(expires());
                }}
              >
                <label class="field">
                  <span>Expires</span>
                  <select
                    name="expires"
                    value={expires()}
                    onChange={(e) => setExpires(e.currentTarget.value)}
                  >
                    <For each={EXPIRIES}>
                      {([value, words]) => <option value={value}>{words}</option>}
                    </For>
                  </select>
                </label>
                <button type="submit" class="primary" disabled={busy()}>
                  Make link
                </button>
              </form>
            </Match>
          </Switch>
          <Show when={error()}>
            <p class="error" role="alert">
              {error()}
            </p>
          </Show>
        </div>
      </Show>
    </>
  );
}

/** `/s/<slug>`: a shared document for anyone with the link, signed in or not. */
export function SharedPage(props: { slug: string }) {
  const [state, setState] = createSignal<{ doc?: SharedDocument; error?: string }>({});

  createEffect(
    () => props.slug,
    (slug) => {
      setState({});
      return load(slug);
    },
  );

  /** Reads the document; a push while it is open reads it again, keeping the old text until the new arrives. */
  function load(slug: string) {
    let current = true;
    api.shared(slug).then(
      (doc) => {
        if (current) setState({ doc });
      },
      (e: unknown) => {
        if (current) setState({ error: (e as Error).message });
      },
    );
    return () => {
      current = false;
    };
  }

  return (
    <main class="band body-band">
      <div class="wrap shared-page">
        <div class="reader-column has-rail">
          <Switch>
            <Match when={state().error}>
              <div class="reader-empty shared-missing">
                <p class="label">shared document</p>
                <h1>This link does not open</h1>
                <p class="lede">
                  It may have expired or been revoked. Ask whoever sent it for a new one.
                </p>
              </div>
            </Match>
            <Match when={state().doc}>
              {(doc) => (
                <Commented
                  at={{ link: props.slug }}
                  sha256={doc().sha256}
                  onDocumentChanged={() => void load(props.slug)}
                >
                  {(comment) => (
                    <Reader
                      kind={doc().kind}
                      content={doc().content}
                      frameUrl={doc().frame_url}
                      whose={doc().owner ? `${doc().owner}'s page` : "A shared page"}
                      path={doc().name}
                      siblings={new Map()}
                      head={
                        <header class="reader-head">
                          <div class="reader-head-row">
                            <div class="reader-head-text">
                              <p class="label">shared{doc().owner ? ` by ${doc().owner}` : ""}</p>
                              <p class="reader-path" id="reader-path">
                                {doc().title || doc().name}
                              </p>
                              <p class="reader-meta">
                                <Show when={doc().title}>
                                  <span>{doc().name}</span>
                                </Show>
                                <span>updated {when(doc().updated_at)}</span>
                              </p>
                            </div>
                            {comment()}
                          </div>
                        </header>
                      }
                    />
                  )}
                </Commented>
              )}
            </Match>
            <Match when={true}>
              <p class="fine">Loading…</p>
            </Match>
          </Switch>
        </div>
      </div>
    </main>
  );
}
