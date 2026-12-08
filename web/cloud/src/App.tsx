import mark from "../../../site/docs/assets/images/ktrlr.svg";
import { Match, Show, Switch, createEffect, onSettled } from "solid-js";
import { api } from "./api";
import { AccountPage } from "./pages/AccountPage";
import { DocumentsPage, viewFrom } from "./pages/Documents";
import { SharedPage, shareSlug } from "./pages/Share";
import { CodePage, SignInPage, afterSignIn } from "./pages/SignIn";
import { SearchButton } from "./search/Search";
import { follow, location, navigate } from "./router";
import { account, loadAccount, setAccount } from "./session";

const SIGN_IN = "/sign-in";

/** The id in a `/documents/<id>` path: the URL `ktrl cloud push` prints. */
function documentId(path: string): string | undefined {
  const match = /^\/documents\/([^/]+)\/?$/.exec(path);
  return match ? decodeURIComponent(match[1]!) : undefined;
}

export function App() {
  void loadAccount();

  // Signed-out people land on the sign-in page; signed-in people never see it.
  createEffect(
    () => [account(), location().path] as const,
    ([who, path]) => {
      // A share link is for anyone, signed in or not.
      if (who === undefined || shareSlug(path)) return;
      const onSignIn = path === SIGN_IN || path.startsWith(`${SIGN_IN}/`);
      if (who === null && !onSignIn) navigate(SIGN_IN, { replace: true });
      if (who && onSignIn) navigate(afterSignIn(), { replace: true });
    },
  );

  return (
    <div class="shell">
      <Bar />
      <Switch>
        <Match when={shareSlug(location().path)}>{(slug) => <SharedPage slug={slug()} />}</Match>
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
          <DocumentsPage
            openId={documentId(location().path)}
            view={viewFrom(location().query.get("view"))}
          />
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
  let bar!: HTMLElement;
  // The tree pane sticks under the bar and fills the rest of the window, so it needs the bar's height.
  onSettled(() => {
    const measure = () =>
      document.documentElement.style.setProperty("--bar-height", `${bar.offsetHeight}px`);
    measure();
    const sizes = new ResizeObserver(measure);
    sizes.observe(bar);
    return () => sizes.disconnect();
  });
  return (
    <header class="band bar-band" ref={(el) => (bar = el)}>
      <div class="wrap bar">
        <a class="brand" href="/" onClick={(e) => follow(e, "/")}>
          <img src={mark} alt="" width="24" height="24" />
          <span>ktrlr</span>
          <span class="brand-sub">cloud</span>
        </a>
        <Show when={account()}>
          {(who) => (
            <nav class="bar-nav" aria-label="Account">
              <SearchButton />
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
