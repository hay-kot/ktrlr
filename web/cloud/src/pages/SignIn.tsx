import { routeFrom } from "../routes";
import { type ParentProps, Show, createSignal } from "solid-js";
import { api } from "../api";
import { follow, location, navigate } from "../router";
import { setAccount } from "../session";

/**
 * Where to go once signed in: a share link the reader came from to comment, carried as `?next=`. Only `/s/` paths,
 * so the parameter cannot send anyone off the site.
 */
export function afterSignIn(): string {
  const next = location().query.get("next") ?? "";
  // Only a page of this app: a share link or a signed-in route, never another origin (`//host`).
  if (!next.startsWith("/") || next.startsWith("//")) return "/";
  return next.startsWith("/s/") || routeFrom(new URL(next, window.location.origin).pathname)
    ? next
    : "/";
}

function codePath(email: string) {
  const next = afterSignIn();
  const back = next === "/" ? "" : `&next=${encodeURIComponent(next)}`;
  return `/sign-in/code?email=${encodeURIComponent(email)}${back}`;
}

/** A centred card in the page column, the shape both sign-in steps share. */
function Card(props: ParentProps<{ label: string; title: string }>) {
  return (
    <main class="band body-band">
      <div class="wrap card-wrap">
        <section class="card">
          <p class="label">{props.label}</p>
          <h1>{props.title}</h1>
          {props.children}
        </section>
      </div>
    </main>
  );
}

export function SignInPage() {
  const [email, setEmail] = createSignal(location().query.get("email") ?? "");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");

  const submit = async (event: SubmitEvent) => {
    event.preventDefault();
    const to = email().trim();
    setBusy(true);
    setError("");
    try {
      await api.sendCode(to);
      navigate(codePath(to));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card label="sign in" title="Sign in to ktrlr cloud">
      <p class="lede">We mail you an 8-digit code. There is no password.</p>
      <form class="form" onSubmit={submit}>
        <label class="field">
          <span>Email</span>
          <input
            type="email"
            name="email"
            autocomplete="email"
            required
            autofocus
            placeholder="you@example.com"
            value={email()}
            onInput={(e) => setEmail(e.currentTarget.value)}
          />
        </label>
        <Show when={error()}>
          <p class="error" role="alert">
            {error()}
          </p>
        </Show>
        <button type="submit" class="primary" disabled={busy()}>
          {busy() ? "Sending…" : "Send code"}
        </button>
      </form>
    </Card>
  );
}

/** The address the code went to, carried in the URL so the mail's link and a reload land here. */
function codeEmail() {
  return location().query.get("email") ?? "";
}

export function CodePage() {
  const [code, setCode] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [notice, setNotice] = createSignal("");

  if (!codeEmail()) navigate("/sign-in", { replace: true });

  const submit = async (event: SubmitEvent) => {
    event.preventDefault();
    setBusy(true);
    setError("");
    setNotice("");
    try {
      const next = afterSignIn();
      setAccount(await api.verify(codeEmail(), code()));
      navigate(next, { replace: true });
    } catch (e) {
      setError((e as Error).message);
      setBusy(false);
    }
  };

  const resend = async () => {
    setError("");
    setNotice("");
    try {
      await api.sendCode(codeEmail());
      setCode("");
      setNotice("A new code is on its way. The old one no longer works.");
    } catch (e) {
      setError((e as Error).message);
    }
  };

  return (
    <Card label="sign in" title="Check your mail">
      <p class="lede">
        If <strong>{codeEmail()}</strong> can sign in, a code is on its way. It works for 10
        minutes.
      </p>
      <form class="form" onSubmit={submit}>
        <label class="field">
          <span>Code</span>
          <input
            class="code-input"
            name="code"
            inputmode="numeric"
            autocomplete="one-time-code"
            pattern="[0-9 \-]*"
            maxlength="10"
            required
            autofocus
            placeholder="12345678"
            value={code()}
            onInput={(e) => setCode(e.currentTarget.value)}
          />
        </label>
        <Show when={error()}>
          <p class="error" role="alert">
            {error()}
          </p>
        </Show>
        <Show when={notice()}>
          <p class="notice" role="status">
            {notice()}
          </p>
        </Show>
        <button type="submit" class="primary" disabled={busy()}>
          {busy() ? "Signing in…" : "Sign in"}
        </button>
      </form>
      <p class="fine actions">
        <button type="button" class="link" onClick={resend}>
          Send a new code
        </button>
        <span aria-hidden="true">·</span>
        <a
          href={`/sign-in?email=${encodeURIComponent(codeEmail())}`}
          onClick={(e) => follow(e, `/sign-in?email=${encodeURIComponent(codeEmail())}`)}
        >
          Use another email
        </a>
      </p>
    </Card>
  );
}
