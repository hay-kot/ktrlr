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
