import { createSignal } from "solid-js";
import { type Account, ApiFailure, api } from "./api";

/** undefined while the first GET /me is out; null when signed out. */
const [account, setAccount] = createSignal<Account | null | undefined>(undefined);

export { account, setAccount };

export async function loadAccount() {
  try {
    setAccount(await api.me());
  } catch (error) {
    // Anything but a refused session (the server down, a proxy page) still shows the sign-in page, with no
    // way in until it answers; the sign-in form says what went wrong when it is used.
    if (!(error instanceof ApiFailure) || error.status !== 401) console.error(error);
    setAccount(null);
  }
}
