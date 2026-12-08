import mark from "../../../site/docs/assets/images/ktrlr.svg";
import { Match, Show, Switch, createEffect, onSettled } from "solid-js";
import { api } from "./api";
import { AccountPage } from "./pages/AccountPage";
import { DocumentsPage } from "./pages/Documents";
import { SharedPage, shareSlug } from "./pages/Share";
import { CodePage, SignInPage, afterSignIn } from "./pages/SignIn";
import { SearchButton } from "./search/Search";
import { follow, location, navigate } from "./router";
import { HOME_HREF, redirectFor, routeFrom } from "./routes";
import { account, loadAccount, setAccount } from "./session";

const SIGN_IN = "/sign-in";

export function App() {
  void loadAccount();

  // Signed-out people land on the sign-in page; signed-in people never see it.
  createEffect(
    () => [account(), location().path] as const,
    ([who, path]) => {
      // A share link is for anyone, signed in or not.
      if (who === undefined || shareSlug(path)) return;
      const onSignIn = path === SIGN_IN || path.startsWith(`${SIGN_IN}/`);
      // A signed-in page's link comes back after the sign-in, so a deep link survives it.
      if (who === null && !onSignIn) {
        const back =
          routeFrom(path) && path !== HOME_HREF
            ? `?next=${encodeURIComponent(path + window.location.search)}`
            : "";
        navigate(`${SIGN_IN}${back}`, { replace: true });
      }
      if (who && onSignIn) navigate(afterSignIn(), { replace: true });
    },
  );

  // Old list links (`?view=recent`, `?view=shared`) and unknown paths land on the page that replaced them.
  createEffect(
    () => [account(), location()] as const,
    ([who, at]) => {
      if (!who || shareSlug(at.path) || at.path.startsWith(SIGN_IN) || at.path === "/account")
        return;
      const moved = redirectFor(at.path, at.query);
      if (moved) navigate(moved, { replace: true });
      else if (!routeFrom(at.path)) navigate(HOME_HREF, { replace: true });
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
          <DocumentsPage route={routeFrom(location().path) ?? { kind: "home" }} />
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
