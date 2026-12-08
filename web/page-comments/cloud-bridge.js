// Ktrlr Cloud's half of the comment bridge. The usercontent origin serves it with comments.js after it as /bridge.js
// (crates/cloud-server/src/usercontent.rs), in a deferred script tag the server adds to every shared HTML page, so
// it runs once the page is parsed, after the page's own inline scripts.
//
// The page runs with an opaque origin in a sandboxed frame. This file gives comments.js a transport to the reader
// that framed it, the app origin in the tag's data-app-origin, and takes the reader's calls from that origin only.
// The page's own scripts share this world and can send the same messages: the reader validates every one and lets
// them change only what it shows for this document.
(function (root) {
  "use strict";
  const script = root.document && root.document.currentScript;
  const app = script && script.dataset.appOrigin;
  if (!app || root.parent === root) return;
  const parent = root.parent;

  root.ktrlrCommentsTransport = (text) => parent.postMessage({ ktrlrComments: text }, app);

  // The reader sizes the frame to the page, so the document reads as one page with no inner scrollbar (Hayden,
  // t-mutxnn5x). The html element's own box is the content's height whatever the frame's height; the body's
  // scrollHeight catches content that overflows a body held to the viewport. The reader clamps the value and stops
  // a page whose height follows the frame's from growing it without end.
  const doc = root.document;
  let reported = -1;
  const reportHeight = () => {
    const body = doc.body;
    const height = Math.ceil(
      Math.max(doc.documentElement.getBoundingClientRect().height, body ? body.scrollHeight : 0),
    );
    // Zero is a page not laid out yet, not an empty one.
    if (height === 0 || height === reported) return;
    reported = height;
    root.ktrlrCommentsTransport(JSON.stringify({ type: "height", height }));
  };
  if (typeof root.ResizeObserver === "function") {
    const sizes = new root.ResizeObserver(reportHeight);
    sizes.observe(doc.documentElement);
    if (doc.body) sizes.observe(doc.body);
  }
  root.addEventListener("load", reportHeight);
  reportHeight();

  root.addEventListener("message", (event) => {
    if (event.source !== parent || event.origin !== app) return;
    const data = event.data;
    const comments = root.ktrlrComments;
    if (!comments || !data || typeof data !== "object") return;
    const args = Array.isArray(data.args) ? data.args : [];
    switch (data.ktrlrCommentsCall) {
      case "show":
        comments.show(args[0]);
        break;
      case "scrollTo":
        comments.scrollTo(String(args[0]));
        break;
      case "pick":
        comments.pick(Boolean(args[0]));
        break;
    }
  });
})(window);
