import { For, Show, createSignal } from "solid-js";
import { type ApiToken, type TokenCreated, api } from "../api";
import { account, setAccount } from "../session";

const EXPIRIES = [
  ["90d", "90 days"],
  ["30d", "30 days"],
  ["365d", "1 year"],
  ["7d", "7 days"],
  ["1d", "1 day"],
  ["", "Never"],
] as const;

function day(at: string | undefined) {
  if (!at) return "";
  return new Date(at).toLocaleDateString(undefined, {
    year: "numeric",
    month: "short",
    day: "numeric",
  });
}

export function AccountPage() {
  return (
    <main class="band body-band">
      <div class="wrap page">
        <header class="page-head">
          <p class="label">account</p>
          <h1>Account</h1>
        </header>
        <Profile />
        <Sessions />
        <Tokens />
      </div>
    </main>
  );
}

function Profile() {
  const [name, setName] = createSignal(account()?.display_name ?? "");
  const [busy, setBusy] = createSignal(false);
  const [message, setMessage] = createSignal<{ error: boolean; text: string } | null>(null);

  const save = async (event: SubmitEvent) => {
    event.preventDefault();
    setBusy(true);
    setMessage(null);
    try {
      const saved = await api.rename(name());
      setAccount(saved);
      setName(saved.display_name ?? "");
      setMessage({
        error: false,
        text: saved.display_name ? "Saved." : "Cleared: comments show your email.",
      });
    } catch (e) {
      setMessage({ error: true, text: (e as Error).message });
    } finally {
      setBusy(false);
    }
  };

  return (
    <section class="section" aria-labelledby="profile-title">
      <div class="section-head">
        <h2 id="profile-title">Profile</h2>
        <p class="fine">The name people see on your comments.</p>
      </div>
      <form class="form row-form" onSubmit={save}>
        <label class="field">
          <span>Email</span>
          <input type="email" value={account()?.email ?? ""} readonly disabled />
        </label>
        <label class="field">
          <span>Display name</span>
          <input
            name="display_name"
            maxlength="64"
            autocomplete="name"
            placeholder={account()?.email ?? ""}
            value={name()}
            onInput={(e) => setName(e.currentTarget.value)}
          />
        </label>
        <button type="submit" class="primary" disabled={busy()}>
          Save
        </button>
      </form>
      <Show when={message()}>
        {(m) => (
          <p class={m().error ? "error" : "notice"} role={m().error ? "alert" : "status"}>
            {m().text}
          </p>
        )}
      </Show>
    </section>
  );
}

function Sessions() {
  const [busy, setBusy] = createSignal(false);
  const [message, setMessage] = createSignal<{ error: boolean; text: string } | null>(null);

  const signOutOthers = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const { ended } = await api.signOutOthers();
      setMessage({
        error: false,
        text:
          ended === 0
            ? "No other sessions were signed in."
            : `Signed out ${ended} other ${ended === 1 ? "session" : "sessions"}.`,
      });
    } catch (e) {
      setMessage({ error: true, text: (e as Error).message });
    } finally {
      setBusy(false);
    }
  };

  return (
    <section class="section" aria-labelledby="sessions-title">
      <div class="section-head">
        <h2 id="sessions-title">Sessions</h2>
        <p class="fine">Sign out every other browser that is signed in to your account.</p>
      </div>
      <div class="form row-form">
        <button type="button" class="quiet" disabled={busy()} onClick={signOutOthers}>
          Sign out other sessions
        </button>
      </div>
      <Show when={message()}>
        {(m) => (
          <p class={m().error ? "error" : "notice"} role={m().error ? "alert" : "status"}>
            {m().text}
          </p>
        )}
      </Show>
    </section>
  );
}

function Tokens() {
  const [tokens, setTokens] = createSignal<ApiToken[] | undefined>(undefined);
  const [loadError, setLoadError] = createSignal("");
  const [created, setCreated] = createSignal<TokenCreated | null>(null);

  const load = async () => {
    try {
      setTokens(await api.tokens());
      setLoadError("");
    } catch (e) {
      setLoadError((e as Error).message);
    }
  };
  void load();

  return (
    <section class="section" aria-labelledby="tokens-title">
      <div class="section-head">
        <h2 id="tokens-title">API tokens</h2>
        <p class="fine">
          A token lets ktrl and its agents reach your documents. <code>read</code> lists and reads
          them; <code>push</code> also shares documents and comments. Tokens are made and revoked
          only here.
        </p>
      </div>
      <CreateToken
        onCreated={(made) => {
          setCreated(made);
          void load();
        }}
      />
      <Show when={created()}>
        {(made) => <NewSecret made={made()} onDone={() => setCreated(null)} />}
      </Show>
      <Show when={loadError()}>
        <p class="error" role="alert">
          {loadError()}
        </p>
      </Show>
      <Show when={tokens()} fallback={<p class="fine">Loading tokens…</p>}>
        {(list) => (
          <Show
            when={list().length > 0}
            fallback={
              <div class="empty">
                <p>No tokens yet.</p>
                <p class="fine">Make one above, then give it to ktrl.</p>
              </div>
            }
          >
            <div class="table" role="table" aria-label="API tokens">
              <div class="tr th" role="row">
                <span role="columnheader">Name</span>
                <span role="columnheader">Scope</span>
                <span role="columnheader">Created</span>
                <span role="columnheader">Last used</span>
                <span role="columnheader">Expires</span>
                <span role="columnheader">
                  <span class="sr-only">Revoke</span>
                </span>
              </div>
              <For each={list()}>
                {(token) => <TokenRow token={token} onRevoked={() => void load()} />}
              </For>
            </div>
          </Show>
        )}
      </Show>
    </section>
  );
}

function TokenRow(props: { token: ApiToken; onRevoked: () => void }) {
  const [armed, setArmed] = createSignal(false);
  const [error, setError] = createSignal("");
  const revoke = async () => {
    if (!armed()) {
      setArmed(true);
      return;
    }
    try {
      await api.revokeToken(props.token.id);
      props.onRevoked();
    } catch (e) {
      setError((e as Error).message);
      setArmed(false);
    }
  };
  return (
    <div class="tr" role="row">
      <span role="cell" class="token-name">
        {props.token.name}
        <Show when={error()}>
          <span class="error"> {error()}</span>
        </Show>
      </span>
      <span role="cell">
        <span class={props.token.scope === "push" ? "chip chip-amber" : "chip"}>
          {props.token.scope}
        </span>
      </span>
      <span role="cell">{day(props.token.created_at)}</span>
      <span role="cell" class={props.token.last_used_at ? "" : "dim"}>
        {props.token.last_used_at ? day(props.token.last_used_at) : "Never"}
      </span>
      <span role="cell" class={props.token.expires_at ? "" : "dim"}>
        {props.token.expires_at ? day(props.token.expires_at) : "Never"}
      </span>
      <span role="cell" class="cell-end">
        <button
          type="button"
          class={armed() ? "danger" : "quiet"}
          onClick={revoke}
          onBlur={() => setArmed(false)}
          aria-label={armed() ? `Revoke ${props.token.name} now` : `Revoke ${props.token.name}`}
        >
          {armed() ? "Revoke now" : "Revoke"}
        </button>
      </span>
    </div>
  );
}

function CreateToken(props: { onCreated: (made: TokenCreated) => void }) {
  const [name, setName] = createSignal("");
  const [scope, setScope] = createSignal("read");
  const [expires, setExpires] = createSignal("90d");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");

  const submit = async (event: SubmitEvent) => {
    event.preventDefault();
    setBusy(true);
    setError("");
    try {
      props.onCreated(await api.createToken(name(), scope(), expires()));
      setName("");
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <form class="form row-form" onSubmit={submit}>
      <label class="field grow">
        <span>Name</span>
        <input
          name="name"
          required
          maxlength="80"
          placeholder="laptop ktrl"
          value={name()}
          onInput={(e) => setName(e.currentTarget.value)}
        />
      </label>
      <label class="field">
        <span>Scope</span>
        <select name="scope" value={scope()} onChange={(e) => setScope(e.currentTarget.value)}>
          <option value="read">read</option>
          <option value="push">push</option>
        </select>
      </label>
      <label class="field">
        <span>Expires</span>
        <select
          name="expires"
          value={expires()}
          onChange={(e) => setExpires(e.currentTarget.value)}
        >
          <For each={EXPIRIES}>{([value, words]) => <option value={value}>{words}</option>}</For>
        </select>
      </label>
      <button type="submit" class="primary" disabled={busy()}>
        Make token
      </button>
      <Show when={error()}>
        <p class="error full" role="alert">
          {error()}
        </p>
      </Show>
    </form>
  );
}

function NewSecret(props: { made: TokenCreated; onDone: () => void }) {
  const [copied, setCopied] = createSignal(false);
  const copy = async () => {
    await navigator.clipboard.writeText(props.made.secret);
    setCopied(true);
  };
  return (
    <div class="secret" role="status">
      <p class="secret-title">
        <strong>{props.made.token.name}</strong> is ready. Copy its secret now: it is not shown
        again.
      </p>
      <div class="install">
        <span class="addr label">token</span>
        <code>{props.made.secret}</code>
        <button type="button" class="copy" onClick={copy}>
          {copied() ? "Copied" : "Copy"}
        </button>
      </div>
      <button type="button" class="link" onClick={() => props.onDone()}>
        Done
      </button>
    </div>
  );
}
