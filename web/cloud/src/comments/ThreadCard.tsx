import { For, Show, createSignal } from "solid-js";
import { type Author, type Comment, type Thread, type ThreadsAt, type Viewer, api } from "../api";
import { when } from "../reader/Reader";

/** ⌘↵ or Ctrl+↵ sends, Escape gives up: the composer's keys everywhere. */
export function composerKeys(event: KeyboardEvent, send: () => void, cancel?: () => void) {
  if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
    event.preventDefault();
    send();
  } else if (event.key === "Escape" && cancel) {
    event.preventDefault();
    cancel();
  }
}

export function Byline(props: { author?: Author; at: string; edited?: boolean }) {
  return (
    <p class="comment-meta">
      <span class="comment-name">{props.author?.name ?? "deleted"}</span>
      <Show when={props.author?.agent}>
        {(agent) => <span class="agent-badge">agent · {agent()}</span>}
      </Show>
      <time datetime={props.at}>{when(props.at)}</time>
      <Show when={props.edited}>
        <span class="comment-edited">edited</span>
      </Show>
    </p>
  );
}

function CommentView(props: {
  comment: Comment;
  at: ThreadsAt;
  viewer: Viewer;
  onChanged: () => void;
}) {
  const [editing, setEditing] = createSignal(false);
  const [draft, setDraft] = createSignal("");
  const [armed, setArmed] = createSignal(false);
  const [error, setError] = createSignal("");
  const mine = () => !!props.viewer.account && props.comment.author?.id === props.viewer.account;
  const canDelete = () => mine() || props.viewer.is_owner;

  const save = async () => {
    if (!draft().trim()) return;
    try {
      await api.editComment(props.at, props.comment.id, draft());
      setEditing(false);
      props.onChanged();
    } catch (e) {
      setError((e as Error).message);
    }
  };
  let disarm: ReturnType<typeof setTimeout> | undefined;
  const remove = async () => {
    if (!armed()) {
      setArmed(true);
      clearTimeout(disarm);
      disarm = setTimeout(() => setArmed(false), 4000);
      return;
    }
    try {
      await api.deleteComment(props.at, props.comment.id);
      props.onChanged();
    } catch (e) {
      setError((e as Error).message);
      setArmed(false);
    }
  };

  return (
    <div class="comment">
      <Show
        when={!props.comment.deleted}
        fallback={<p class="comment-deleted">This comment was deleted.</p>}
      >
        <Byline
          author={props.comment.author}
          at={props.comment.created_at}
          edited={!!props.comment.edited_at}
        />
        <Show when={editing()} fallback={<p class="comment-body">{props.comment.body}</p>}>
          <textarea
            class="comment-input"
            aria-label="Edit comment"
            rows={3}
            value={draft()}
            onInput={(e) => setDraft(e.currentTarget.value)}
            onKeyDown={(e) => composerKeys(e, save, () => setEditing(false))}
            ref={(el) => queueMicrotask(() => el.focus())}
          />
          <div class="comment-actions">
            <button type="button" class="primary small" onClick={save}>
              Save
            </button>
            <button type="button" class="quiet small" onClick={() => setEditing(false)}>
              Cancel
            </button>
          </div>
        </Show>
        <Show when={!editing() && (mine() || canDelete())}>
          <div class="comment-tools">
            <Show when={mine()}>
              <button
                type="button"
                class="link-button"
                onClick={() => {
                  setDraft(props.comment.body);
                  setEditing(true);
                }}
              >
                Edit
              </button>
            </Show>
            <Show when={canDelete()}>
              <button
                type="button"
                class={{ "link-button": true, "is-armed": armed() }}
                onClick={remove}
              >
                {armed() ? "Delete for good?" : "Delete"}
              </button>
            </Show>
          </div>
        </Show>
      </Show>
      <Show when={error()}>
        <p class="error" role="alert">
          {error()}
        </p>
      </Show>
    </div>
  );
}

/** One thread: its quote, its comments, a reply box and Resolve for whoever may. */
export function ThreadCard(props: {
  thread: Thread;
  at: ThreadsAt;
  viewer: Viewer;
  active: boolean;
  onActivate: () => void;
  onChanged: () => void;
  ref?: (el: HTMLElement) => void;
}) {
  const [reply, setReply] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const canResolve = () =>
    props.viewer.is_owner ||
    (!!props.viewer.account && props.thread.author.id === props.viewer.account);

  const send = async () => {
    const body = reply().trim();
    if (!body || busy()) return;
    setBusy(true);
    setError("");
    try {
      await api.reply(props.at, props.thread.id, body);
      setReply("");
      props.onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const resolve = async (resolved: boolean) => {
    setError("");
    try {
      await api.resolve(props.at, props.thread.id, resolved);
      props.onChanged();
    } catch (e) {
      setError((e as Error).message);
    }
  };

  return (
    <article
      class={{
        thread: true,
        "is-active": props.active,
        "is-resolved": !!props.thread.resolved_at,
      }}
      data-thread={props.thread.id}
      ref={props.ref}
      onClick={(e) => {
        if (!(e.target as HTMLElement).closest("button, textarea, a")) props.onActivate();
      }}
    >
      <Show when={props.thread.anchor}>
        {(anchor) => (
          <blockquote
            class="thread-quote"
            title={`Lines ${anchor().start_line}-${anchor().end_line}`}
          >
            {anchor().quote}
          </blockquote>
        )}
      </Show>
      <Show when={props.thread.outdated}>
        <p class="thread-note">The quoted text is no longer in the document.</p>
      </Show>
      <For each={props.thread.comments} keyed={(c) => c.id}>
        {(comment) => (
          <CommentView
            comment={comment()}
            at={props.at}
            viewer={props.viewer}
            onChanged={props.onChanged}
          />
        )}
      </For>
      <Show when={props.thread.resolved_at}>
        {(at) => (
          <p class="thread-note">
            Resolved by {props.thread.resolved_by?.name ?? "someone"} on {when(at())}.
          </p>
        )}
      </Show>
      <Show when={props.viewer.can_comment && !props.thread.resolved_at}>
        <div class="reply">
          <textarea
            class="comment-input"
            aria-label="Reply"
            placeholder="Reply"
            rows={reply() ? 3 : 1}
            value={reply()}
            onInput={(e) => setReply(e.currentTarget.value)}
            onKeyDown={(e) => composerKeys(e, send, () => setReply(""))}
          />
          <Show when={reply().trim()}>
            <div class="comment-actions">
              <button type="button" class="primary small" disabled={busy()} onClick={send}>
                Reply
              </button>
              <span class="fine">⌘↵ sends</span>
            </div>
          </Show>
        </div>
      </Show>
      <Show when={canResolve()}>
        <div class="thread-tools">
          <button
            type="button"
            class="link-button"
            onClick={() => resolve(!props.thread.resolved_at)}
          >
            {props.thread.resolved_at ? "Reopen" : "Resolve"}
          </button>
        </div>
      </Show>
      <Show when={error()}>
        <p class="error" role="alert">
          {error()}
        </p>
      </Show>
    </article>
  );
}
