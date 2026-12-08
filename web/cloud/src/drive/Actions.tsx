import { For, Match, Show, Switch, createSignal } from "solid-js";
import { type ListedDocument, api } from "../api";
import { navigate } from "../router";
import { documentHref, driveHref } from "../routes";
import type { Source } from "../tree/model";
import { fileName } from "../tree/model";
import { EXPIRIES, shareUrl } from "../pages/Share";
import { Dialog } from "../ui/Dialog";
import type { MenuItem } from "../ui/menuModel";
import { shortDate } from "./model";

/** What a row's actions need from the view around them. */
export type ActionHost = {
  /** A dialog to open over the view, or null to close it. */
  setDialog: (dialog: DialogState | null) => void;
  /** One short line the view shows where it does not move the rows ("Link copied"). */
  say: (words: string) => void;
  /** After a change on the server, so the lists read again. */
  changed: () => void;
};

export type DialogState =
  | { kind: "share"; document: ListedDocument }
  | { kind: "unshare"; document: ListedDocument }
  | { kind: "delete"; document: ListedDocument };

const absolute = (href: string) => `${window.location.origin}${href}`;

async function copy(host: ActionHost, text: string, words: string) {
  try {
    await navigator.clipboard.writeText(text);
    host.say(words);
  } catch {
    host.say("The browser did not let the page copy.");
  }
}

const NO_LINK = "This document has no live link";

/** The document row's menu: only what the cloud can do. Desktop-only actions (Rename, Move, Tags) do not show. */
export function documentMenu(doc: ListedDocument, host: ActionHost): MenuItem[] {
  const href = documentHref(doc.id);
  return [
    { label: "Open", hint: "Enter", run: () => navigate(href) },
    { label: "Open in new tab", run: () => window.open(href, "_blank", "noopener") },
    {
      label: "Copy link",
      hint: "owner only",
      run: () => void copy(host, absolute(href), "Link copied"),
    },
    "divider",
    {
      label: doc.link ? "Change link expiry..." : "Share...",
      run: () => host.setDialog({ kind: "share", document: doc }),
    },
    {
      label: "Copy share link",
      disabled: doc.link ? undefined : NO_LINK,
      run: () => void copyShareLink(doc, host),
    },
    {
      label: "Stop sharing...",
      disabled: doc.link ? undefined : NO_LINK,
      run: () => host.setDialog({ kind: "unshare", document: doc }),
    },
    "divider",
    {
      label: "Delete from cloud...",
      danger: true,
      run: () => host.setDialog({ kind: "delete", document: doc }),
    },
  ];
}

export function folderMenu(source: Source, folder: string, host: ActionHost): MenuItem[] {
  const href = driveHref(source, folder);
  return [
    { label: "Open", hint: "Enter", run: () => navigate(href) },
    { label: "Open in new tab", run: () => window.open(href, "_blank", "noopener") },
    { label: "Copy folder link", run: () => void copyFolderLink(source, folder, host) },
  ];
}

export const copyFolderLink = (source: Source, folder: string, host: ActionHost) =>
  copy(host, absolute(driveHref(source, folder)), "Folder link copied");

/** A listing carries whether a link is live, not its slug: the share list has it. */
async function copyShareLink(doc: ListedDocument, host: ActionHost) {
  try {
    const link = (await api.shares()).find((s) => s.document.id === doc.id);
    if (!link) {
      host.say("That link is gone.");
      host.changed();
      return;
    }
    await copy(host, shareUrl(link.slug), "Share link copied");
  } catch (e) {
    host.say((e as Error).message);
  }
}

const docName = (doc: ListedDocument) => fileName(doc.path);

/** The open dialog: Share (make a link or change its expiry, then show it), or the Stop sharing or Delete confirm. */
export function ActionDialog(props: { state: DialogState; host: ActionHost }) {
  return (
    <Switch>
      <Match when={props.state.kind === "share" && props.state.document}>
        {(doc) => <ShareDialog document={doc()} host={props.host} />}
      </Match>
      <Match when={props.state.kind === "unshare" && props.state.document}>
        {(doc) => <UnshareDialog document={doc()} host={props.host} />}
      </Match>
      <Match when={props.state.kind === "delete" && props.state.document}>
        {(doc) => <DeleteDialog document={doc()} host={props.host} />}
      </Match>
    </Switch>
  );
}

function ShareDialog(props: { document: ListedDocument; host: ActionHost }) {
  const [expires, setExpires] = createSignal("");
  const [working, setWorking] = createSignal("");
  const [error, setError] = createSignal("");
  const [made, setMade] = createSignal<string | undefined>(undefined);
  const close = () => props.host.setDialog(null);
  const share = async () => {
    setWorking("Sharing...");
    setError("");
    try {
      const link = await api.share(props.document.id, expires());
      setMade(link.slug);
      props.host.changed();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setWorking("");
    }
  };
  return (
    <Show
      when={made()}
      fallback={
        <Dialog
          title={`Share ${docName(props.document)}`}
          primary={props.document.link ? "Change expiry" : "Make link"}
          onPrimary={() => void share()}
          onCancel={close}
          working={working()}
          error={error()}
        >
          <p class="dialog-lede">
            {props.document.link
              ? `It has a live link ${props.document.link.expires_at ? `until ${shortDate(props.document.link.expires_at)}` : "that never expires"}. A new expiry keeps the same link.`
              : "Anyone with the link can read the document without signing in. You can stop sharing at any time."}
          </p>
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
        </Dialog>
      }
    >
      {(slug) => (
        <Dialog title={`Share ${docName(props.document)}`} onCancel={close}>
          <p class="dialog-lede">
            Anyone with this link can read the document, without signing in.
          </p>
          <div class="install">
            <span class="addr label">link</span>
            <code>{shareUrl(slug())}</code>
            <button
              type="button"
              class="copy"
              onClick={() => void copy(props.host, shareUrl(slug()), "Share link copied")}
            >
              Copy
            </button>
          </div>
        </Dialog>
      )}
    </Show>
  );
}

function UnshareDialog(props: { document: ListedDocument; host: ActionHost }) {
  const [working, setWorking] = createSignal("");
  const [error, setError] = createSignal("");
  const close = () => props.host.setDialog(null);
  const stop = async () => {
    setWorking("Stopping...");
    setError("");
    try {
      await api.unshare(props.document.id);
      props.host.changed();
      close();
    } catch (e) {
      setError((e as Error).message);
      setWorking("");
    }
  };
  return (
    <Dialog
      title={`Stop sharing ${docName(props.document)}?`}
      primary="Stop sharing"
      danger
      narrow
      onPrimary={() => void stop()}
      onCancel={close}
      working={working()}
      error={error()}
    >
      <p class="dialog-lede">
        Its link stops working for everyone who has it. A new link has a new address.
      </p>
    </Dialog>
  );
}

/** The copy goes from the server only: the file stays on its machine, and the next push brings it back as a new document. */
function DeleteDialog(props: { document: ListedDocument; host: ActionHost }) {
  const [working, setWorking] = createSignal("");
  const [error, setError] = createSignal("");
  const close = () => props.host.setDialog(null);
  const remove = async () => {
    setWorking("Deleting...");
    setError("");
    try {
      await api.deleteDocument(props.document.id);
      props.host.say(`${docName(props.document)} deleted from Ktrlr Cloud`);
      props.host.changed();
      close();
    } catch (e) {
      setError((e as Error).message);
      setWorking("");
    }
  };
  return (
    <Dialog
      title={`Delete ${docName(props.document)}?`}
      primary="Delete"
      danger
      narrow
      onPrimary={() => void remove()}
      onCancel={close}
      working={working()}
      error={error()}
    >
      <p class="dialog-lede">
        Its copy on Ktrlr Cloud goes: its link stops working and its comments go. The file on{" "}
        {props.document.machine} stays, and the next push uploads it again.
      </p>
    </Dialog>
  );
}
