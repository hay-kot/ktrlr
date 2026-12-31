// A stand-in for the host's shell() in Bun tests of the shipped mods. Mods read status and sizes
// from it when they load, so a harness without it fails before any test runs. The sizes are
// placeholders, not src/ui/tokens.rs: no test here checks a pixel value from them. Each status word
// maps to a theme token of the same name, and agent ranks keep blocked highest, as src/status.rs does.
const RANK: Record<string, number> = { blocked: 3, working: 2, done: 1, idle: 0 };

function family(withRank = false) {
  return new Proxy({}, {
    get: (_, word) => typeof word === "string"
      ? { token: word, label: word, tone: "neutral", ...(withRank ? { rank: RANK[word] ?? 0 } : {}) }
      : undefined,
  });
}

export function shellStub(extra: Record<string, unknown> = {}) {
  return {
    bar: 40,
    tab: { height: 28, radius: 8 },
    button: { size: 28, radius: 8, icon: 15, gap: 4, edge: 8 },
    text: { caption: 11, detail: 12.5, body: 13, field: 13, title: 14, heading: 16 },
    radius: { sm: 4, controlSm: 5, md: 6, control: 7, lg: 8, xl: 10, dialog: 12 },
    fade: { disabled: 0.45, inactive: 0.55, held: 0.6 },
    tint: { wash: 0.08, fill: 0.16, edge: 0.32 },
    row: { tree: 30, indent: 16, sectionHeader: 30, list: 30, listTall: 44, menu: 28 },
    section: { edge: 16, row: 26, step: 16, rowHeight: 30, rowGap: 4, partGap: 8, leaf: 28, label: 26, labelGap: 14, buttonsEnd: 13, buttonsFade: 16, fewRows: 3, rowsEnd: 4, hintEnd: 8, countSlot: 20 },
    icon: { row: 14, rowButton: 22, header: 14, headerButton: 24, chevron: 12 },
    motion: { micro: 80, short: 160, spin: 900, flash: 1600 },
    setting: { rowMin: 52, padX: 16, padY: 12, gap: 12, textGap: 3, aboutLine: 17, radius: 10 },
    status: {
      agent: family(true), level: family(), pr: family(), ci: family(), file: family(), run: family(), link: family(), channel: family(),
    },
    ...extra,
  };
}
