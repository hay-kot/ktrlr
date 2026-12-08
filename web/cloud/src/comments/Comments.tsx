import type { JSX } from "@solidjs/web";
import { For, Show, createEffect, createMemo, createSignal, onSettled } from "solid-js";
import {
  type Anchor,
  ApiFailure,
  type Thread,
  type ThreadList,
  type ThreadsAt,
  api,
  eventsUrl,
} from "../api";
import { follow } from "../router";
import { quoteRects, selectionAnchor } from "./anchor";
import {
  callFrame,
  frameReloaded,
  initialFrameHeight,
  nextFrameHeight,
  FRAME_NAVIGATED,
  OFFER_WIDTH,
  freshBudget,
  frameSeen,
  nothingSeen,
  offerPlace,
  parseFrameMessage,
  showInFrame,
  spendMessage,
} from "./frame";
import { railShown } from "./rail";
import { createSideWidth } from "../ui/SideEdge";

/** The space between the document and the rail: `gap` on `.commented.has-rail` in comments.css. */
const RAIL_GAP = 32;
import { ThreadCard, composerKeys } from "./ThreadCard";

const CARD_GAP = 8;

type Composer = { anchor?: Anchor; top: number; left: number };

function byPlace(a: Thread, b: Thread, placedY: Map<string, number>) {
  const ay = placedY.get(a.id);
  const by = placedY.get(b.id);
  if (ay !== undefined && by !== undefined && ay !== by) return ay - by;
  return (
    (a.anchor?.start_line ?? 0) - (b.anchor?.start_line ?? 0) ||
    a.created_at.localeCompare(b.created_at)
  );
}

/**
 * A document with its comment threads: highlights painted over the text, a rail of threads beside it (below it on a
 * narrow screen), and a composer for a selection. `sha256` is the version on screen: a thread made from it answers
 * 409 once the document moved on. `onDocumentChanged` reads the document again.
 */
export function Commented(props: {
  at: ThreadsAt;
  sha256: string;
  onDocumentChanged: () => void;
  /** The document, given the control that starts a comment on the whole of it, for its header. */
  children: (commentControl: () => JSX.Element) => JSX.Element;
}) {
  const rail = createSideWidth({
    key: "rail",
    side: "right",
    default: 300,
    min: 240,
    maxShare: 0.4,
  });
  const [list, setList] = createSignal<ThreadList | undefined>(undefined);
  const [loadError, setLoadError] = createSignal("");
  const [closed, setClosed] = createSignal(false);
  const [active, setActive] = createSignal<string | null>(null);
  const [marks, setMarks] = createSignal<{ id: string; rects: DOMRect[] }[]>([]);
  const [offer, setOffer] = createSignal<Composer | null>(null);
  const [composer, setComposer] = createSignal<Composer | null>(null);
  const [draft, setDraft] = createSignal("");
  const [sending, setSending] = createSignal(false);
  const [composeError, setComposeError] = createSignal("");
  const [showResolved, setShowResolved] = createSignal(false);
  // What the frame of an HTML document reported: where each mark is, and the threads whose text it cannot find.
  const [placedY, setPlacedY] = createSignal(new Map<string, number>());
  const [frameOutdated, setFrameOutdated] = createSignal(new Set<string>());

  let frame = undefined as unknown as HTMLDivElement;
  let doc = undefined as unknown as HTMLDivElement;
  let openBox = undefined as unknown as HTMLDivElement;
  const cards = new Map<string, HTMLElement>();

  const rawThreads = () => list()?.threads ?? [];
  const threads = createMemo(() =>
    rawThreads().map((t) => (t.anchor && frameOutdated().has(t.id) ? { ...t, outdated: true } : t)),
  );
  /** What the frame is asked to draw: the frame decides itself which of these it cannot find. */
  const framed = createMemo(() =>
    rawThreads().filter((t) => t.anchor && !t.outdated && !t.resolved_at),
  );
  const open = createMemo(() =>
    threads()
      .filter((t) => t.anchor && !t.outdated && !t.resolved_at)
      .toSorted((a, b) => byPlace(a, b, placedY())),
  );
  const general = createMemo(() => threads().filter((t) => !t.anchor && !t.resolved_at));
  const outdated = createMemo(() =>
    threads().filter((t) => t.anchor && t.outdated && !t.resolved_at),
  );
  const resolved = createMemo(() => threads().filter((t) => t.resolved_at));
  const viewer = () => list()?.viewer ?? { is_owner: false, can_comment: false };
  const signInHref = () =>
    "link" in props.at ? `/sign-in?next=${encodeURIComponent(`/s/${props.at.link}`)}` : null;
  const writingOnDocument = () => !!composer() && !composer()!.anchor;
  const shown = () =>
    railShown({
      loaded: !!list(),
      threads: threads().length,
      writingOnDocument: writingOnDocument(),
      notice: closed() || !!loadError(),
    });

  let loading = 0;
  const reload = async () => {
    const mine = ++loading;
    try {
      const next = await api.threads(props.at);
      if (mine !== loading) return;
      setList(next);
      setLoadError("");
    } catch (e) {
      if (mine !== loading) return;
      if (e instanceof ApiFailure && e.status === 404) setClosed(true);
      else setLoadError((e as Error).message);
    }
  };

  // Signals say what to read again; a reconnect may have missed some, so its hello reads everything.
  createEffect(
    () => JSON.stringify(props.at),
    () => {
      setList(undefined);
      setClosed(false);
      void reload();
      const source = new EventSource(eventsUrl(props.at));
      let first = true;
      source.addEventListener("hello", () => {
        if (!first) {
          void reload();
          props.onDocumentChanged();
        }
        first = false;
      });
      source.addEventListener("threads", () => void reload());
      source.addEventListener("document", () => props.onDocumentChanged());
      source.addEventListener("closed", () => {
        source.close();
        setClosed(true);
      });
      return () => source.close();
    },
  );

  const htmlFrame = () => doc?.querySelector<HTMLIFrameElement>("iframe.html-frame") ?? null;
  const showFrame = () => showInFrame(htmlFrame(), framed(), active());
  createEffect(
    () => [framed(), active()] as const,
    () => showFrame(),
  );

  const markdown = () => doc?.querySelector<HTMLElement>(".markdown") ?? null;
  // The HTML frame's height, from the page's reports. A plain variable: only this file's handlers read it.
  let frameHeight = initialFrameHeight;
  /** Whether the HTML page reads as part of this page: the frame has the page's height, so a y in the page is a y
   * here. Not before the first report, nor for a page whose height follows the frame's (it scrolls inside). */
  const frameIsPage = () => frameHeight.height !== null && !frameHeight.runaway;
  /** Where the frame's top sits in Commented's frame box, for the y the page reports. */
  const frameOffset = (iframe: HTMLIFrameElement) =>
    iframe.getBoundingClientRect().top - frame.getBoundingClientRect().top + iframe.clientTop;

  /** Paints the highlights and, when the rail stands beside the document, lines each open thread up with its text. */
  const layout = () => {
    const root = markdown();
    const painted = root
      ? open().map((t) => ({ id: t.id, rects: quoteRects(root, t.anchor!, frame) }))
      : [];
    setMarks(painted);
    const tops = new Map(painted.map((m) => [m.id, m.rects[0]?.top]));
    const iframe = htmlFrame();
    if (iframe && frameIsPage()) {
      const offset = frameOffset(iframe);
      for (const [id, y] of placedY()) tops.set(id, offset + y);
    }
    const beside = openBox.getBoundingClientRect().left >= doc.getBoundingClientRect().right - 1;
    openBox.classList.toggle("is-aligned", beside);
    const offset = openBox.getBoundingClientRect().top - frame.getBoundingClientRect().top;
    let y = 0;
    for (const t of open()) {
      const card = cards.get(t.id);
      if (!card) continue;
      if (!beside) {
        card.style.top = "";
        continue;
      }
      const want = (tops.get(t.id) ?? offset + y) - offset;
      const top = Math.max(want, y);
      card.style.top = `${top}px`;
      y = top + card.offsetHeight + CARD_GAP;
    }
    openBox.style.minHeight = beside ? `${y}px` : "";
  };
  let pending = 0;
  const schedule = () => {
    cancelAnimationFrame(pending);
    pending = requestAnimationFrame(layout);
  };
  createEffect(
    () => [open(), active()] as const,
    () => schedule(),
  );

  onSettled(() => {
    // The body renders after this (fences and highlighting arrive later), so watch it rather than wait for it.
    const mutations = new MutationObserver(schedule);
    mutations.observe(doc, { childList: true, subtree: true, characterData: true });
    const sizes = new ResizeObserver(schedule);
    sizes.observe(frame);
    sizes.observe(openBox);
    const onSelection = () => {
      const root = markdown();
      if (!root && htmlFrame()) return;
      const anchor = root ? selectionAnchor(root) : null;
      if (!anchor || "error" in anchor || composer()) {
        setOffer(null);
        if (anchor && "error" in anchor) setComposeError(anchor.error);
        return;
      }
      setComposeError("");
      const rects = window.getSelection()!.getRangeAt(0).getClientRects();
      const last = rects[rects.length - 1];
      if (!last) return;
      const origin = frame.getBoundingClientRect();
      setOffer({
        anchor,
        top: last.bottom - origin.top + 6,
        left: Math.min(last.right - origin.left, frame.clientWidth - 120),
      });
    };
    let selectionTimer: ReturnType<typeof setTimeout> | undefined;
    const onSelectionChange = () => {
      clearTimeout(selectionTimer);
      selectionTimer = setTimeout(onSelection, 120);
    };
    document.addEventListener("selectionchange", onSelectionChange);

    // A reload of the frame (a push changes its src) posts `ready` again, so one listener serves every load.
    let budget = freshBudget;
    let readies = nothingSeen;
    const onFrameMessage = (event: MessageEvent) => {
      const iframe = htmlFrame();
      if (!iframe || !iframe.contentWindow || event.source !== iframe.contentWindow) return;
      let allowed: boolean;
      [budget, allowed] = spendMessage(budget, performance.now());
      if (!allowed) return;
      const message = parseFrameMessage(event.data, new Set(framed().map((t) => t.id)));
      if (!message) return;
      switch (message.type) {
        case "height": {
          frameHeight = nextFrameHeight(frameHeight, message.height);
          if (frameHeight.height !== null) iframe.style.height = `${frameHeight.height}px`;
          schedule();
          break;
        }
        case "ready":
          readies = frameSeen(readies, iframe.getAttribute("src") ?? "");
          if (readies.navigated) {
            setOffer(null);
            iframe.dispatchEvent(new Event(FRAME_NAVIGATED));
            break;
          }
          frameHeight = frameReloaded(frameHeight);
          setPlacedY(new Map());
          setFrameOutdated(new Set<string>());
          setOffer(null);
          showFrame();
          break;
        case "selection": {
          const { selection } = message;
          if (!selection || composer()) {
            setOffer(null);
            break;
          }
          setComposeError("");
          const origin = frame.getBoundingClientRect();
          const box = iframe.getBoundingClientRect();
          const place = offerPlace(
            selection.rect,
            selection.up,
            {
              top: box.top - origin.top + iframe.clientTop,
              left: box.left - origin.left + iframe.clientLeft,
              width: iframe.clientWidth,
              height: iframe.clientHeight,
            },
            frame.clientWidth,
          );
          setOffer({ anchor: selection.anchor, top: place.top, left: place.right });
          break;
        }
        case "placed":
          setPlacedY(message.placed);
          setFrameOutdated(message.outdated);
          break;
        case "mark":
          activate(message.id);
          break;
        case "key": {
          const at = offer();
          if (at && !composer()) startComposer(at);
          break;
        }
      }
    };
    window.addEventListener("message", onFrameMessage);
    return () => {
      window.removeEventListener("message", onFrameMessage);
      mutations.disconnect();
      sizes.disconnect();
      cancelAnimationFrame(pending);
      clearTimeout(selectionTimer);
      document.removeEventListener("selectionchange", onSelectionChange);
    };
  });

  const activate = (id: string) => {
    setActive(id);
    const card = cards.get(id);
    // Beside the document a card stands level with its text, so it is in view already. Beside an HTML page that
    // scrolls inside its frame the cards stack, and the active one can be below the fold.
    const level = openBox.classList.contains("is-aligned") && (!htmlFrame() || frameIsPage());
    if (card && !level) card.scrollIntoView({ block: "nearest", behavior: "smooth" });
  };

  /** Brings an HTML page's mark into view: this window scrolls when the frame has the page's height, else the page
   * scrolls inside its frame. */
  const scrollToMark = (id: string) => {
    const iframe = htmlFrame();
    if (!iframe) return;
    const y = placedY().get(id);
    if (!frameIsPage() || y === undefined) {
      callFrame(iframe, "scrollTo", id);
      return;
    }
    const top = iframe.getBoundingClientRect().top + iframe.clientTop + window.scrollY + y;
    window.scrollTo({ top: Math.max(0, top - 120), behavior: "smooth" });
  };

  /** A click on a highlight opens its thread; the highlights let clicks through, so this hit-tests them. */
  const onDocClick = (event: MouseEvent) => {
    if (!window.getSelection()?.isCollapsed) return;
    const origin = frame.getBoundingClientRect();
    const x = event.clientX - origin.left;
    const y = event.clientY - origin.top;
    const hit = marks().find((m) =>
      m.rects.some((r) => x >= r.left && x <= r.right && y >= r.top && y <= r.bottom),
    );
    if (hit) activate(hit.id);
  };

  const startComposer = (at: Composer) => {
    setOffer(null);
    setDraft("");
    setComposeError("");
    setComposer(at);
  };
  const cancelComposer = () => {
    setComposer(null);
    setComposeError("");
  };
  const send = async () => {
    const at = composer();
    const body = draft().trim();
    if (!at || !body || sending()) return;
    setSending(true);
    setComposeError("");
    try {
      const thread = await api.createThread(props.at, props.sha256, body, at.anchor);
      setComposer(null);
      window.getSelection()?.removeAllRanges();
      await reload();
      setActive(thread.id);
    } catch (e) {
      if (e instanceof ApiFailure && e.status === 409) {
        setComposeError("The document changed while you were reading. Select the text again.");
        props.onDocumentChanged();
      } else {
        setComposeError((e as Error).message);
      }
    } finally {
      setSending(false);
    }
  };

  const card = (thread: () => Thread) => (
    <ThreadCard
      thread={thread()}
      at={props.at}
      viewer={viewer()}
      active={active() === thread().id}
      onActivate={() => {
        activate(thread().id);
        scrollToMark(thread().id);
      }}
      onChanged={() => void reload()}
      ref={(el) => cards.set(thread().id, el)}
    />
  );

  const composerForm = (floating: boolean) => (
    <form
      class={{ composer: true, "is-floating": floating }}
      style={
        floating && composer()
          ? { top: `${composer()!.top}px`, left: `${Math.max(0, composer()!.left - 280)}px` }
          : undefined
      }
      onSubmit={(e) => {
        e.preventDefault();
        void send();
      }}
    >
      <Show when={composer()?.anchor}>
        {(anchor) => <blockquote class="thread-quote">{anchor().quote}</blockquote>}
      </Show>
      <textarea
        class="comment-input"
        aria-label={composer()?.anchor ? "Comment on the selection" : "Comment on the document"}
        placeholder="Add a comment"
        rows={3}
        value={draft()}
        onInput={(e) => setDraft(e.currentTarget.value)}
        onKeyDown={(e) => composerKeys(e, () => void send(), cancelComposer)}
        ref={(el) => queueMicrotask(() => el.focus())}
      />
      <Show when={composeError()}>
        <p class="error" role="alert">
          {composeError()}
        </p>
      </Show>
      <div class="comment-actions">
        <button type="submit" class="primary small" disabled={sending() || !draft().trim()}>
          Comment
        </button>
        <button type="button" class="quiet small" onClick={cancelComposer}>
          Cancel
        </button>
        <span class="fine">⌘↵ sends</span>
      </div>
    </form>
  );

  const commentControl = () => (
    <Show
      when={viewer().can_comment}
      fallback={
        <Show when={list() && !viewer().account && signInHref()}>
          {(href) => (
            <a class="head-sign-in" href={href()} onClick={(e) => follow(e, href())}>
              Sign in to comment
            </a>
          )}
        </Show>
      }
    >
      <button
        type="button"
        class="quiet head-comment"
        disabled={writingOnDocument()}
        title={writingOnDocument() ? "A comment on the document is open beside it" : undefined}
        onClick={() => startComposer({ top: 0, left: 0 })}
      >
        Comment
      </button>
    </Show>
  );

  return (
    <div
      class={{ commented: true, "has-rail": shown() }}
      style={{ "--rail-width": `${rail.width()}px` }}
    >
      <div class="commented-frame" ref={(el) => (frame = el)}>
        <div class="commented-doc" ref={(el) => (doc = el)} onClick={onDocClick}>
          {props.children(commentControl)}
        </div>
        <div class="thread-marks" aria-hidden="true">
          <For each={marks()} keyed={(m) => m.id}>
            {(mark) => (
              <For each={mark().rects}>
                {(rect) => (
                  <span
                    class={{ "thread-mark": true, "is-active": active() === mark().id }}
                    style={{
                      top: `${rect.top}px`,
                      left: `${rect.left}px`,
                      width: `${rect.width}px`,
                      height: `${rect.height}px`,
                    }}
                  />
                )}
              </For>
            )}
          </For>
        </div>
        <Show when={offer()}>
          {(at) => (
            <button
              type="button"
              class="comment-offer"
              style={{ top: `${at().top}px`, left: `${Math.max(0, at().left - OFFER_WIDTH)}px` }}
              // Keeps the selection: a press would collapse it before the click lands.
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => startComposer(at())}
            >
              Comment
            </button>
          )}
        </Show>
        <Show when={composer()?.anchor}>{composerForm(true)}</Show>
      </div>

      <aside class="rail" aria-label="Comments" hidden={!shown()}>
        <div class="rail-head">
          <p class="label">comments</p>
          <Show when={list()}>
            <p class="rail-count">
              {open().length + general().length} open
              <Show when={outdated().length}> · {outdated().length} outdated</Show>
              <Show when={resolved().length}> · {resolved().length} resolved</Show>
            </p>
          </Show>
        </div>
        <Show when={closed()}>
          <p class="thread-note" role="status">
            {"owner" in props.at
              ? "This document was deleted from Ktrlr Cloud, so its comments stopped updating."
              : "This link no longer opens, so its comments stopped updating."}
          </p>
        </Show>
        <Show when={loadError()}>
          <p class="error" role="alert">
            {loadError()}
          </p>
        </Show>
        <Show when={writingOnDocument()}>{composerForm(false)}</Show>

        <div class="rail-open" ref={(el) => (openBox = el)}>
          <For each={open()} keyed={(t) => t.id}>
            {card}
          </For>
        </div>
        <Show when={general().length}>
          <section class="rail-section">
            <h2 class="rail-title">General</h2>
            <For each={general()} keyed={(t) => t.id}>
              {card}
            </For>
          </section>
        </Show>
        <Show when={outdated().length}>
          <section class="rail-section">
            <h2 class="rail-title">Outdated</h2>
            <For each={outdated()} keyed={(t) => t.id}>
              {card}
            </For>
          </section>
        </Show>
        <Show when={resolved().length}>
          <section class="rail-section">
            <button
              type="button"
              class="rail-title rail-toggle"
              aria-expanded={showResolved() ? "true" : "false"}
              onClick={() => setShowResolved(!showResolved())}
            >
              Resolved ({resolved().length})
            </button>
            <Show when={showResolved()}>
              <For each={resolved()} keyed={(t) => t.id}>
                {card}
              </For>
            </Show>
          </section>
        </Show>
      </aside>
      <Show when={shown()}>
        <rail.Edge label="Resize the comments" gap={RAIL_GAP} />
      </Show>
    </div>
  );
}
