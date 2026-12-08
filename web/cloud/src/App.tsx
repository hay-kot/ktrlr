import mark from "../../../site/docs/assets/images/ktrlr.svg";

export function App() {
  return (
    <div class="shell">
      <Bar />
      <main class="band body-band">
        <div class="wrap panes">
          <DocumentsPane />
          <ReaderPane />
        </div>
      </main>
    </div>
  );
}

function Bar() {
  return (
    <header class="band bar-band">
      <div class="wrap bar">
        <a class="brand" href="/">
          <img src={mark} alt="" width="24" height="24" />
          <span>ktrlr</span>
          <span class="brand-sub">cloud</span>
        </a>
      </div>
    </header>
  );
}

function DocumentsPane() {
  return (
    <nav class="pane list-pane" aria-label="Documents">
      <p class="label">documents</p>
      <div class="empty">
        <p>No documents yet.</p>
        <p class="fine">Documents you share from ktrlr show up here.</p>
      </div>
    </nav>
  );
}

function ReaderPane() {
  return (
    <section class="pane reader-pane" aria-label="Reader">
      <div class="reader-empty">
        <p class="label">reader</p>
        <h1>Nothing open</h1>
        <p class="lede">Pick a document to read it here. Comment threads sit beside the text.</p>
      </div>
    </section>
  );
}
