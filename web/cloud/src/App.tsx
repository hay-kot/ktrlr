import mark from "../../../site/docs/assets/images/ktrlr.svg";
import { Match, Show, Switch, createEffect } from "solid-js";
import { api } from "./api";
import { AccountPage } from "./pages/AccountPage";
import { CodePage, SignInPage } from "./pages/SignIn";
import { follow, location, navigate } from "./router";
import { account, loadAccount, setAccount } from "./session";

const SIGN_IN = "/sign-in";

export function App() {
  void loadAccount();

  // Signed-out people land on the sign-in page; signed-in people never see it.
  createEffect(
    () => [account(), location().path] as const,
    ([who, path]) => {
      if (who === undefined) return;
      const onSignIn = path === SIGN_IN || path.startsWith(`${SIGN_IN}/`);
      if (who === null && !onSignIn) navigate(SIGN_IN, { replace: true });
      if (who && onSignIn) navigate("/", { replace: true });
    },
  );

  return (
    <div class="shell">
      <Bar />
      <Switch>
        <Match when={location().path === SIGN_IN}>
          <SignInPage />
        </Match>
        <Match when={location().path === `${SIGN_IN}/code`}>
          <CodePage />
        </Match>
        <Match when={account() && location().path === "/account"}>
          <AccountPage />
        </Match>
        <Match when={account()}>
          <Documents />
        </Match>
      </Switch>
    </div>
  );
}

async function signOut() {
  try {
    await api.signOut();
  } finally {
    setAccount(null);
  }
}

function Bar() {
  return (
    <header class="band bar-band">
      <div class="wrap bar">
        <a class="brand" href="/" onClick={(e) => follow(e, "/")}>
          <img src={mark} alt="" width="24" height="24" />
          <span>ktrlr</span>
          <span class="brand-sub">cloud</span>
        </a>
        <Show when={account()}>
          {(who) => (
            <nav class="bar-nav" aria-label="Account">
              <a
                href="/account"
                class="bar-link"
                aria-current={location().path === "/account" ? "page" : undefined}
                onClick={(e) => follow(e, "/account")}
              >
                {who().display_name || who().email}
              </a>
              <button type="button" class="quiet" onClick={signOut}>
                Sign out
              </button>
            </nav>
          )}
        </Show>
      </div>
    </header>
  );
}

function Documents() {
  return (
    <main class="band body-band">
      <div class="wrap panes">
        <nav class="pane list-pane" aria-label="Documents">
          <p class="label">documents</p>
          <div class="empty">
            <p>No documents yet.</p>
            <p class="fine">Documents you share from ktrlr show up here.</p>
          </div>
        </nav>
        <section class="pane reader-pane" aria-label="Reader">
          <div class="reader-empty">
            <p class="label">reader</p>
            <h1>Nothing open</h1>
            <p class="lede">
              Pick a document to read it here. Comment threads sit beside the text.
            </p>
          </div>
        </section>
      </div>
    </main>
  );
}
