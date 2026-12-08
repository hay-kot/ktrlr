import type { MermaidConfig } from "mermaid";

let modulePromise: Promise<typeof import("mermaid").default> | null = null;
let renderTail: Promise<void> = Promise.resolve();
let nextId = 0;

function loadMermaid() {
  modulePromise ??= import("mermaid").then((module) => module.default);
  return modulePromise;
}

function token(styles: CSSStyleDeclaration, name: string): string {
  return styles.getPropertyValue(name).trim();
}

// `secure` stops a diagram's own %%{init}%% block from loosening any of these. htmlLabels off keeps labels as SVG
// text, so no author HTML reaches the page even through DOMPurify.
function config(): MermaidConfig {
  const styles = getComputedStyle(document.documentElement);
  const surface = token(styles, "--chrome");
  const border = token(styles, "--line-strong");
  const text = token(styles, "--text");
  const muted = token(styles, "--muted");
  const background = token(styles, "--app");
  const raised = token(styles, "--raised");
  return {
    startOnLoad: false,
    securityLevel: "strict",
    secure: [
      "secure",
      "securityLevel",
      "startOnLoad",
      "maxTextSize",
      "maxEdges",
      "htmlLabels",
      "suppressErrorRendering",
      "dompurifyConfig",
      "theme",
      "themeVariables",
      "themeCSS",
      "fontFamily",
      "altFontFamily",
      "darkMode",
    ],
    suppressErrorRendering: true,
    maxTextSize: 50 * 1024,
    maxEdges: 500,
    htmlLabels: false,
    theme: "base",
    fontFamily: token(styles, "--sans"),
    themeVariables: {
      darkMode: matchMedia("(prefers-color-scheme: dark)").matches,
      background,
      primaryColor: surface,
      primaryTextColor: text,
      primaryBorderColor: border,
      secondaryColor: raised,
      secondaryTextColor: text,
      secondaryBorderColor: border,
      tertiaryColor: background,
      tertiaryTextColor: text,
      tertiaryBorderColor: border,
      lineColor: muted,
      textColor: text,
      mainBkg: surface,
      nodeBorder: border,
      clusterBkg: raised,
      clusterBorder: border,
      edgeLabelBackground: background,
      actorBkg: surface,
      actorBorder: border,
      actorTextColor: text,
      signalColor: muted,
      signalTextColor: text,
      labelBoxBkgColor: surface,
      labelBoxBorderColor: border,
      labelTextColor: text,
      noteBkgColor: raised,
      noteBorderColor: token(styles, "--amber"),
      noteTextColor: text,
      activationBkgColor: raised,
      activationBorderColor: border,
    },
  };
}

/** Why a diagram did not render, as one line. */
export function mermaidError(error: unknown): string {
  if (!(error instanceof Error) || !error.message.trim()) return "The diagram did not render.";
  return `The diagram did not render: ${error.message.trim().split("\n", 1)[0]}`;
}

/** The diagram as SVG markup in the current colour scheme. Renders run one at a time: mermaid keeps global state. */
export function renderMermaid(source: string): Promise<string> {
  const render = renderTail.then(async () => {
    const mermaid = await loadMermaid();
    mermaid.initialize(config());
    const result = await mermaid.render(`cloud-mermaid-${nextId++}`, source);
    return result.svg;
  });
  renderTail = render.then(
    () => undefined,
    () => undefined,
  );
  return render;
}
