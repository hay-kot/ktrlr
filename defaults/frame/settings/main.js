// App-owned settings mod. Writes changes immediately; no Save step.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, Scrollbar, ScrollHandle, InputState, Input, Popup, Switch } from "gpui-base";
import { hc, exec, run, daemonMachines, daemonCall, knownAgents, openOverlay, theme, themes, features, fonts, updates, settings, layout, pages, layoutOptions, unavailableLayoutOptions, layouts, shared, appHome, readTextFile, writeTextFile, pickFiles, pickFolder, soundProblem, props, closeOverlay, notify, window, plugins, releaseNotes, tint, TagInput, SwitchFace, SectionLabel, Chip, inkOn, shell } from "ktrlr";
import { SideWidth, versionHeader, releaseItems, devReleases } from "ktrlr-ui";

// The app's text scale (src/ui/tokens.rs): name a step, not a size.
const TEXT = shell().text;
const RADIUS = shell().radius;
// Two caption lines at GPUI's default line height (1.618).
const THEME_LABEL_HEIGHT = Math.ceil(TEXT.caption * 1.618 * 2);
const SETTING = shell().setting;
const FADE = shell().fade;
const ICON = shell().icon;
const BAR = shell().bar;
const MOTION = shell().motion;
// Paths read in the terminal's face, as ids and code do.
const mono = () => settings()?.font_family ?? "JetBrains Mono";
const bytes = (n) => n < 1024 ? `${n} B` : n < 1024 ** 2 ? `${(n / 1024).toFixed(1)} KB` : n < 1024 ** 3 ? `${(n / 1024 ** 2).toFixed(1)} MB` : `${(n / 1024 ** 3).toFixed(1)} GB`;

// The column the Look and Drive steppers share, so a page's steppers start at one x.
const CONTROL_COLUMN = 260;
const PAGE_WIDTH = 820;
const COLUMN = { column: true };
const BELOW = { below: true };

// A job table's machine column: wide enough for a machine's name over its switch.
const JOB_COLUMN = 92;
// The room between a plugin page's sections, each a child of the scrolling body.
const GROUP_GAP = 24;
const DAILY_COUNT_DOC = "https://ktrlr.app/docs/security/#usage-data";
const SETUP_DOT = 7;
const SETUP_DOT_GAP = 10;
const PIECE_GAP = GROUP_GAP;
// Releases the Updates page draws at first, and how many more each "Show older releases" adds:
// each is Markdown, and there are ~170.
const RELEASES_FIRST = 8;
const RELEASES_MORE = 20;

// A plugin page's sections in page order, each drawn as `st-ppage-<anchor>`: what `app.settings` takes as `anchor`. Every section the
// daemon names on a problem must be here (a ktrlr-daemon test reads this line).
const PLUGIN_ANCHORS = ["problems", "machine", "inputs", "bindings", "jobs", "adds", "source"];
const PLUGIN_SECTION_TITLES = { machine: "On this machine", inputs: "Inputs", bindings: "Inboxes and Drive", jobs: "Jobs", adds: "What it adds", source: "Version and source" };
// plugin.pieces kinds, in the daemon's order, as a row's chip reads them.
const PIECE_KIND_COLUMN = 96;
const PIECE_KINDS = { workspace: "Workspace", workflow: "Workflow", skill: "Skill", package: "Skill package", mcp: "MCP server", mod: "Mod", layout: "Layout", bin: "Command" };
// One machine's dot in an Installed row, and its name in the band above.
const DOT_COLUMN = 52;
const LEVEL = shell().status.level;
// An inbox's name in a plugin key's selector stops here and shows whole on hover.
const BINDING_PICKER_WIDTH = 240;

const I = (name) => name.includes("/") ? name : `frame/settings/${name}.svg`;

// The nav's headings, in order. Pages keep adding up (t-hm4bt0my), so each page names its group.
const GROUPS = [
  { id: "app", title: "App" },
  { id: "machines", title: "Machines" },
  { id: "core", title: "Core features" },
  { id: "system", title: "System" },
  { id: "plugins", title: "Plugins" },
];

// Release channels, in the picker's order (t-nularfv5).
const CHANNELS = ["stable", "dev"];
const CHANNEL_ABOUT = {
  stable: "Releases picked by hand after they ran on dev for a while. Calmer, less often.",
  dev: "Every release, several a day. The newest features and the newest bugs.",
};

// The withdrawn entry for the version this install runs, from the last look at its channel.
function withdrawnHere(u) {
  return (u.channel?.withdrawn ?? []).find((w) => w.version === u.app.version) ?? null;
}

// `a` is a later x.y.z version than `b`.
function versionAbove(a, b) {
  const [x, y] = [a, b].map((v) => v.split("-")[0].split(".").map(Number));
  for (let i = 0; i < 3; i++) if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) > (y[i] ?? 0);
  return false;
}

const SECTIONS = [
  { id: "setup", title: "Setup", icon: "check", group: "app" },
  { id: "look", title: "Look", icon: "palette", group: "app" },
  ...(window()?.platform === "macos" ? [{ id: "keyboard", title: "Keyboard", icon: "keyboard", group: "app" }] : []),
  { id: "alerts", title: "Notifications", icon: "bell", group: "app" },
  { id: "machines", title: "Machines", icon: "server", group: "machines" },
  // Titled Paths, id kept: callers open it as `config`, and the page lists what each machine's daemon reports.
  { id: "config", title: "Paths", icon: "icons/ui/files.svg", group: "machines" },
  { id: "features", title: "Features", icon: "layers", group: "core" },
  { id: "agents", title: "Agents", icon: "icons/ui/terminal.svg", group: "core" },
  { id: "drive", title: "Drive", icon: "drive", group: "core" },
  { id: "updates", title: "Updates", icon: "refresh", group: "system" },
  { id: "plugins", title: "All plugins", icon: "puzzle", group: "plugins" },
];

// A section a feature adds shows only while that feature is on. In nav order, group by group, so Up and Down
// walk the list as it reads.
const shownSections = () => {
  const off = features().filter((f) => !f.enabled).flatMap((f) => f.adds.settings);
  const shown = SECTIONS.filter((s) => !off.includes(s.id));
  return GROUPS.flatMap((g) => shown.filter((s) => s.group === g.id));
};

// The groups with a shown page, each with its pages. A group whose pages are all off goes, heading and all.
const shownGroups = () => {
  const shown = shownSections();
  return GROUPS.map((g) => ({ ...g, sections: shown.filter((s) => s.group === g.id) })).filter((g) => g.sections.length);
};

// A plugin's page is the section `plugin:<id>`; the id is the collection index's name.
// The page under All plugins that reads a source's index and installs from it.
const BROWSE = "plugins:browse";
// Every page that shows plugin data: All plugins, Browse sources and each plugin's page.
const pluginsShown = (section) => section === "plugins" || section === BROWSE || pluginPageId(section) !== null;
const pluginPageId = (section) => (typeof section === "string" && /^plugin:[a-z0-9-]+$/.test(section) ? section.slice("plugin:".length) : null);

// settings.json drive.reader: the defaults and ranges match `Reader` in src/settings.rs.
const DRIVE_READER = [
  { key: "text_size", title: "Text size", about: "The body text; headings and code follow it.", def: 15, min: 10, max: 24, step: 1, show: (v) => `${Math.round(v)}` },
  { key: "line_spacing", title: "Line spacing", about: "Line height as a multiple of the text size.", def: 1.6, min: 1, max: 2.4, step: 0.05, show: (v) => v.toFixed(2) },
  { key: "paragraph_spacing", title: "Paragraph spacing", about: "The space under a paragraph, list or code block, in text sizes.", def: 0.75, min: 0, max: 2, step: 0.05, show: (v) => v.toFixed(2) },
  { key: "width", title: "Line length", about: "The widest a line of text gets, in points.", def: 680, min: 400, max: 1600, step: 20, show: (v) => `${Math.round(v)}` },
];

// settings.json conversation: the default and range match `Conversation` in src/settings.rs.
const CONVERSATION = [
  { key: "width", title: "Line length", about: "The widest the conversation's column gets, in points.", def: 760, min: 400, max: 1600, step: 20, show: (v) => `${Math.round(v)}` },
];

// settings.json notifications.toasts: the defaults match `Toasts` in src/sessions/notify.rs.
const TOASTS = [
  { key: "limit", title: "At most", about: "Toasts shown at once. Older ones stay in the bell's list.", def: 3, min: 1, max: 10, step: 1, show: (v) => `${Math.round(v)}` },
  { key: "seconds", title: "Stays for", about: "Seconds before a toast leaves on its own; hovering it pauses the clock. One that needs you, a warning or an error stays twice as long.", def: 8, min: 2, max: 60, step: 1, show: (v) => `${Math.round(v)} s` },
  { key: "stale_seconds", title: "Skip older than", about: "Seconds: a notification older than this when it arrives, such as unread ones from before Ktrlr opened, goes to the list without a toast.", def: 60, min: 10, max: 3600, step: 10, show: (v) => `${Math.round(v)} s` },
];

// settings.json markdown.<view>: the defaults match `MarkdownSizes` in src/settings.rs. Drive's row is
// drive.reader.text_size, the same number as Settings > Drive's Text size. A view shows while its feature is on.
const MARKDOWN_SIZES = [
  { key: "drive", title: "Drive documents", feature: "drive", def: 15 },
  { key: "inbox", title: "Inbox items", feature: "inbox", def: 13 },
  { key: "memories", title: "Memories", feature: "drive", def: 13 },
  { key: "conversation", title: "Conversations", feature: "conversation", def: 14 },
  { key: "tasks", title: "Task descriptions and comments", feature: "tasks", def: 13 },
];
const MARKDOWN_SIZE_MIN = 10;
const MARKDOWN_SIZE_MAX = 24;
// Room for one preview line at the largest size, so stepping never moves the rows below.
const MARKDOWN_PREVIEW_HEIGHT = 40;

const LINK_LABELS = {
  connecting: "connecting",
  connected: "connected",
  offline: "offline",
  incompatible: "needs an update",
  identity_changed: "a different machine answered",
  needs_login: "needs a login",
  host_key: "host key not trusted",
  not_installed: "ktrl not installed",
};

// How a machine's ktrl compares with this computer's (`skew` in machine.list); the same version says nothing.
const SKEW_WORDS = { older: "older", newer: "newer" };

const NOTIFY_DESKTOP = [
  { value: "background", label: "In the back" },
  { value: "always", label: "Always" },
  { value: "never", label: "Never" },
];

const SOUND_CHOICES = [
  { value: "default", label: "Default" },
  { value: "none", label: "None" },
  { value: "custom", label: "Custom" },
];

const NOTIFY_EVENTS = [
  ["needs_you", "Needs you"],
  ["finished", "Finished"],
  ["stopped", "Stopped"],
];

const NOTIFY_KINDS = [
  ["code", "Code sessions"],
  ["chat", "Chats"],
  ["terminal", "Terminals"],
  ["remote", "Other machines"],
];

const CLOCK = /^([01]\d|2[0-3]):[0-5]\d$/;
const DEFAULT_QUIET = { from: "22:00", to: "08:00" };

// What settings.json's `notifications` means with its defaults filled in. An
// old `notify_on` stands in for `events` until the first save here.
function notificationsOf(person) {
  const saved = person.notifications ?? {};
  const old = Array.isArray(person.notify_on)
    ? [...(person.notify_on.includes("blocked") ? ["needs_you"] : []), ...(person.notify_on.includes("done") ? ["finished", "stopped"] : [])]
    : null;
  return {
    desktop: "background",
    dock_bounce: true,
    badge: true,
    events: old ?? NOTIFY_EVENTS.map(([v]) => v),
    kinds: NOTIFY_KINDS.map(([v]) => v),
    do_not_disturb: false,
    quiet_hours: null,
    mute_tags: [],
    ...saved,
  };
}

const APPEARANCES = [
  [null, "System"],
  ["light", "Light"],
  ["dark", "Dark"],
];

// What the app uses when settings.json names no font (settings.rs).
const DEFAULT_FONT = "JetBrains Mono";
const DEFAULT_UI_FONT = "Inter";

export default class Settings extends View {
  init(_props, cx) {
    const asked = props()?.section;
    this.section = shownSections().some((s) => s.id === asked) || pluginPageId(asked) || asked === BROWSE ? asked : "setup";
    this.picking = null; // "font" | "ui_font" | "wsl" while its list is open
    this.filter = "";
    this.fontInput = InputState.new({ placeholder: "Type to search fonts" });
    this.fontInput.on("change", (_e, cx) => { this.filter = this.fontInput.value(); cx.notify(); });
    this.renameInput = InputState.new();
    this.renameInput.on("focus", (_e, cx) => { this.renameFocused = true; cx.notify(); });
    this.renameInput.on("blur", (_e, cx) => { this.renameFocused = false; cx.notify(); });
    this.renameInput.on("change", (_e, cx) => { if (this.machineEdit?.action === "rename") this.machineEdit.name = this.renameInput.value(); cx.notify(); });
    this.renameInput.on("submit", (_e, cx) => {
      const edit = this.machineEdit;
      if (edit?.action === "rename") this.machineAction(edit.machine, "rename", cx, edit.name);
    });
    this.quietFrom = InputState.new({ placeholder: "22:00", value: DEFAULT_QUIET.from });
    this.quietTo = InputState.new({ placeholder: "08:00", value: DEFAULT_QUIET.to });
    for (const field of [this.quietFrom, this.quietTo]) {
      field.on("change", (_e, cx) => this.quietHoursTyped(cx));
      field.on("focus", (_e, cx) => { this.quietFocused = field; cx.notify(); });
      field.on("blur", (_e, cx) => { if (this.quietFocused === field) this.quietFocused = null; cx.notify(); });
    }
    this.person = {};
    this.config = {}; // machine -> { paths, error, loading, token } for the Config section
    this.configMachine = "local";
    this.agentViews = {}; // machine -> { rows, error, loading, token } for the Agents section
    this.agentsMachine = "local";
    this.loaded = false;
    this.raw = null;
    // Wide enough for a plugin's title with its id after it.
    this.nav = new SideWidth({ key: "settings.nav", width: 214, min: 140, maxShare: 0.4 });
    this.navQuery = ""; // the nav's filter text
    this.navFilter = InputState.new({ placeholder: "Filter" });
    this.navFilter.on("change", (_e, cx) => this.setNavQuery(this.navFilter.value(), cx));
    this.navFilter.on("focus", (_e, cx) => { this.navFilterFocused = true; cx.notify(); });
    this.navFilter.on("blur", (_e, cx) => { this.navFilterFocused = false; cx.notify(); });
    this.wslLoading = false;
    this.linger = {}; // machine -> core's facts for a machine whose agents stop at logout
    this.machineBusy = {};
    this.setup = {}; // machine -> { checks, error, loading, token } for the Setup section
    this.machineRuns = {}; // machine -> { id, step } while its update run goes
    this.machineResults = {};
    this.machineEdit = null;
    this.machineNotice = null;
    this.pluginData = null; // { collections, plugins, machines, error } of the last good read
    this.pluginsSeen = null; // plugins().changed at the last read
    this.pluginToken = 0;
    this.pluginPending = {}; // "machine/plugin" -> the state a switch is going to
    this.pluginMachine = {}; // plugin id -> the machine its page shows, once picked
    // A link into a plugin page: { id, anchor }, until the page has drawn and scrolled to it. A plugin no machine has opens All plugins.
    this.reveal = null;
    this.flash = null; // { anchor, fading } of the section a link scrolled to, marked for a moment
    this.bodyScroll = ScrollHandle.new();
    this.releases = null; // { notes } or { error } once read, { loading } while reading; read when Updates first shows
    this.releasesShown = RELEASES_FIRST;
    this.releasesWidth = 0;
    // app.whats_new opens Updates at its release notes.
    this.revealNotes = this.section === "updates" && props()?.anchor === "notes";
    this.browseMachine = this.section === BROWSE ? props()?.machine ?? null : null; // the machine installs go to; null: this computer
    this.catalogs = {}; // "machine\nsource" -> { loading } | { catalog } | { error }, for the source Browse shows on that machine
    this.browseSource = null; // the source Browse shows, as typed or picked
    this.browseAsk = this.section === BROWSE ? props()?.source ?? null : null; // app.settings' source, read once the page opens
    this.browseField = InputState.new({ placeholder: "Git URL (https or ssh), github.com/owner/repo or folder" });
    this.browseRef = InputState.new({ placeholder: "Branch, tag or commit" });
    this.browseRef.on("focus", (_e, cx) => { this.browseRefFocused = true; cx.notify(); });
    this.browseRef.on("blur", (_e, cx) => { this.browseRefFocused = false; cx.notify(); });
    this.browseRef.on("submit", (_e, cx) => this.readCatalog(this.browseField.value(), cx));
    this.catalogConfirm = null; // the catalog row whose Install asks to trust its source first
    this.browseField.on("focus", (_e, cx) => { this.browseFocused = true; cx.notify(); });
    this.browseField.on("blur", (_e, cx) => { this.browseFocused = false; cx.notify(); });
    this.browseField.on("submit", (_e, cx) => this.readCatalog(this.browseField.value(), cx));
    this.updatesChecking = false; // Check for updates is waiting on the machines
    this.collectionAdd = null; // the Add collection form while open: { machine, busy, error }
    this.collectionField = InputState.new({ placeholder: "Folder with a ktrlr-plugins.yaml, such as ~/plugins" });
    this.collectionField.on("focus", (_e, cx) => { this.collectionFocused = true; cx.notify(); });
    this.collectionField.on("blur", (_e, cx) => { this.collectionFocused = false; cx.notify(); });
    this.collectionField.on("submit", (_e, cx) => this.addCollection(cx));
    const linked = pluginPageId(this.section);
    if (linked) {
      const { anchor, machine } = props() ?? {};
      if (machine) this.pluginMachine[linked] = machine;
      this.reveal = { id: linked, anchor: anchor ?? null };
    }
    this.pieces = {}; // "machine/plugin" -> { pieces } or { error } once read, { loading } while reading; cleared when the plugins change
    this.navPlugins = null; // the plugin ids with a nav entry, fixed at the first good read after Settings opens
    this.jobPending = {}; // "machine/job" -> the state a job switch is going to
    this.installBusy = {}; // "machine/plugin" or "machine/source key" -> the action running on it
    this.trustOpen = {}; // "machine/source key" -> its trust card shows the launch commands
    this.installConfirm = null; // { key, action } of the installed plugin whose row asks before it acts
    this.inputEdit = null; // { machine, plugin, key, type } of the input whose value is being typed
    this.inputBusy = {}; // "machine/plugin/key" or "machine/plugin/binding" -> true while its write runs
    this.inputField = InputState.new();
    this.inputField.on("focus", (_e, cx) => { this.inputFocused = true; cx.notify(); });
    this.inputField.on("blur", (_e, cx) => { this.inputFocused = false; cx.notify(); });
    this.inputField.on("submit", (_e, cx) => this.saveTypedInput(cx));
    this.inboxChoices = {}; // machine -> { inboxes, error } for a binding's picker
    this.versionChoices = {}; // "machine/plugin" -> { versions, installed, error } for an installed plugin's picker
    this.wslDistros = [];
    this.wslListError = null;
    this.handle = cx.focus_handle();
    this.handle.focus();
    cx.spawn(async (cx) => {
      this.readShownSection(cx);
      await this.load();
      if (this.section === "machines") await this.loadHostFacts();
      cx.notify();
    });
    // After "Check now": follow the look (the answer comes from the app), then
    // "Up to date" for a moment.
    cx.timer.every(300, (cx) => {
      if (!this.asked) return;
      if (updates().checking) this.asked = Date.now();
      else if (Date.now() - this.asked >= 3000) this.asked = null;
      cx.notify();
    });
    // A player that fails shows up after the click, off the UI thread.
    cx.timer.every(1000, (cx) => {
      if (this.section !== "alerts") return;
      const problem = soundProblem();
      if (problem !== this.soundProblem) {
        this.soundProblem = problem;
        cx.notify();
      }
    });
    cx.timer.every(3000, (cx) => {
      if (this.section !== "machines") return;
      cx.spawn(async (cx) => {
        await this.loadHostFacts();
        cx.notify();
      });
    });
    cx.timer.every(1000, (cx) => {
      if (!Object.keys(this.machineRuns).length) return;
      cx.spawn(async (cx) => {
        await this.followUpdates();
        cx.notify();
      });
    });
  }

  file() {
    return `${appHome()}/settings.json`;
  }

  // `broken`: settings.json doesn't parse (mid-edit), or isn't an object, so
  // nothing may be written over it.
  async load() {
    this.raw = await readTextFile(this.file());
    try {
      const person = this.raw ? JSON.parse(this.raw) : {};
      this.broken = !person || typeof person !== "object" || Array.isArray(person);
      this.person = this.broken ? {} : person;
      const quiet = this.person.notifications?.quiet_hours;
      if (quiet && !this.quietFocused) {
        if (this.quietFrom.value() !== quiet.from) this.quietFrom.set_value(quiet.from);
        if (this.quietTo.value() !== quiet.to) this.quietTo.set_value(quiet.to);
      }
    } catch {
      this.person = {};
      this.broken = true;
    }
    this.loaded = true;
  }

  // Changes settings.json the way an agent would: read, change, write back
  // only if nobody changed it meanwhile (else read again and redo). Says so
  // when it couldn't.
  change(edit, cx) {
    cx.spawn(async (cx) => {
      const failed = await this.save(edit);
      if (failed) notify({ ...failed, level: "needs" });
      cx.notify();
    });
  }

  // The toast saying why `edit` wasn't written, or null once it is.
  async save(edit) {
    let error;
    for (let attempt = 0; attempt < 3; attempt++) {
      let next;
      try {
        await this.load();
        if (this.broken) return { title: "settings.json has errors: fix it first" };
        next = JSON.parse(JSON.stringify(this.person));
        edit(next);
      } catch (e) {
        return { title: "Cannot read settings.json", body: String(e?.message ?? e) };
      }
      try {
        await writeTextFile(this.file(), JSON.stringify(next, null, 2) + "\n", this.raw);
        this.person = next;
        return null;
      } catch (e) {
        error = e;
      }
    }
    return { title: "Not saved to settings.json", body: String(error?.message ?? error) };
  }

  close() {
    closeOverlay(props().overlay);
  }

  // Pieces ---------------------------------------------------------------

  heading(t, text, count) {
    return h_flex().items_center().gap(6).px(2).pb(8)
      .child(SectionLabel.new(`st-h-${text.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`, { text }))
      .when(count !== undefined, (el) => el.child(div().text_size(TEXT.detail).text_color(t.muted).child(String(count))));
  }

  caption(t, text) {
    return div().px(2).pt(8).text_size(TEXT.body).line_height("17px").text_color(t.muted).child(text);
  }

  rows(t, rows) {
    return v_flex().w_full().children(rows.map((row, i) => i ? row.border_t(1).border_color(t.border) : row));
  }

  // `ui::setting::card` in Rust: one spec, so a workspace's Tools card and these rows match.
  card(t, rows) {
    return this.rows(t, rows).overflow_hidden().rounded(SETTING.radius).border_1().border_color(t.border).bg(t.popover);
  }

  group(t, title, rows, caption) {
    return v_flex().w_full()
      .when(Boolean(title), (el) => el.child(this.heading(t, title)))
      .child(this.card(t, rows))
      .when(Boolean(caption), (el) => el.child(this.caption(t, caption)));
  }

  // One setting: what it is on the left, the control on the right. With `column`, the control sits in a
  // fixed-width column, so a page's controls start at one x; `below` puts it under the text instead, for a
  // group of boxes that would wrap.
  row(t, title, about, control, { column = false, below = false } = {}) {
    if (below) {
      return v_flex().w_full().px(SETTING.padX).py(SETTING.padY).gap(SETTING.textGap)
        .child(div().text_size(TEXT.field).text_color(t.foreground).child(title))
        .when(Boolean(about), (el) => el.child(div().text_size(TEXT.body).line_height(`${SETTING.aboutLine}px`).text_color(t.muted).child(about)))
        .child(div().pt(8).child(control));
    }
    return h_flex()
      .w_full()
      .min_h(SETTING.rowMin)
      .px(SETTING.padX)
      .py(SETTING.padY)
      .gap(SETTING.gap)
      .items_center()
      .flex_wrap()
      .child(
        v_flex()
          .flex_grow(1)
          .flex_basis(130)
          .min_w(0)
          .gap(SETTING.textGap)
          .child(div().text_size(TEXT.field).text_color(t.foreground).child(title))
          .when(Boolean(about), (el) => el.child(div().text_size(TEXT.body).line_height(`${SETTING.aboutLine}px`).text_color(t.muted).child(about))),
      )
      .child(div().flex_none().max_w_full().when(column, (el) => el.w(CONTROL_COLUMN).flex().justify_end()).child(control));
  }

  // `ui::Button`'s Secondary at the shell's button height (shell::BUTTON, 28): an outline in `ring`, no fill.
  // `disabled` dims the label and ignores clicks; it keeps its place.
  // `primary` is the filled one of a row's buttons (`ui::Button`'s Primary).
  button(t, id, label, onClick, disabled = false, primary = false) {
    return h_flex()
      .id(id)
      .flex_none()
      .h(28)
      .px(12)
      .items_center()
      .rounded(RADIUS.control)
      .border_1()
      .border_color(primary ? t.solid : t.ring)
      .when(primary, (el) => el.bg(t.solid))
      .text_size(TEXT.field)
      .text_color(primary ? t.solid_foreground : disabled ? t.dim : t.foreground)
      .when(disabled && primary, (el) => el.opacity(FADE.disabled))
      .when(!disabled, (el) => el.cursor_pointer().when(!primary, (b) => b.hover((s) => s.bg(t.hover))).on_click(onClick))
      .child(label);
  }

  // − value +
  stepper(t, id, value, onMinus, onPlus) {
    const b = (k, label, f) =>
      div()
        .id(`${id}-${k}`)
        .w(28)
        .h(28)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(TEXT.title)
        .text_color(t.muted)
        .hover((s) => s.bg(t.hover).text_color(t.foreground))
        .on_click(f)
        .child(label);
    // It hugs its buttons and value, so a wide slot never stretches it (t-nynxhpa4).
    return h_flex()
      .flex_none()
      .items_center()
      .rounded(RADIUS.control)
      .border_1()
      .border_color(t.border)
      .bg(t.raised)
      .overflow_hidden()
      .child(b("minus", "\u2212", onMinus))
      .child(div().w(54).text_size(TEXT.field).text_color(t.foreground).flex().justify_center().child(value))
      .child(b("plus", "+", onPlus));
  }

  // The app's switch (ui::switch): Switch owns the click, Enter, Space and the focus ring.
  toggle(t, id, on, onClick, disabled = false) {
    return Switch.new(id).checked(on).disabled(disabled).on_change((_next, cx) => onClick(null, cx))
      .flex_none().cursor_pointer().rounded_full().border_1().border_color("#00000000")
      .focus((el) => el.border_color(t.blocked))
      .when(disabled, (el) => el.opacity(FADE.disabled))
      .child(SwitchFace.new(`${id}-face`, { on }));
  }

  // Look -----------------------------------------------------------------

  pickerTile(t, selected) {
    return v_flex().gap(4).p(3).rounded(RADIUS.lg).border_2()
      .border_color(selected ? t.focus : "#00000000")
      .cursor_pointer()
      .hover((s) => s.bg(t.hover));
  }

  // Pages are what people switch between, not layouts: Settings shows only
  // the shown page's own options, if it has any.
  pageOptions(t) {
    const options = this.layoutOptionRows(t);
    if (!options) return null;
    const title = layout()?.title?.trim() || shared("layout") || "Page";
    return this.group(t, title, [options]);
  }

  layoutOptionRows(t) {
    const shown = layout();
    const unavailable = unavailableLayoutOptions();
    const entries = Object.entries(shown?.options ?? {}).filter(([, option]) => option.kind === "switch" || option.kind === "choice");
    if (!entries.length) return null;

    const name = shared("layout");
    const title = shown.title?.trim() || name;
    const active = layoutOptions();
    const change = (key, edit, cx) => this.change((p) => {
      const layouts = p.layouts;
      const previous = layouts && Object.hasOwn(layouts, name) ? layouts[name] : undefined;
      const ensureMap = (object, path) => {
        if (object !== undefined && (!object || typeof object !== "object" || Array.isArray(object)))
          throw new Error(`${path} must be an object`);
      };
      ensureMap(layouts, "layouts");
      ensureMap(previous, `layouts.${name}`);
      const saved = previous && Object.hasOwn(previous, key) ? previous[key] : undefined;
      p.layouts = { ...layouts, [name]: { ...previous, [key]: edit(saved) } };
    }, cx);

    return v_flex()
      .w_full()
      .child(h_flex().px(16).pt(10).gap(8).flex_wrap().items_center()
        .child(div().text_size(TEXT.body).font_medium().text_color(t.muted).child(`${title} options`))
        .child(div().text_size(TEXT.body).text_color(t.muted).child(pages().some((p) => p.layout === name) ? "Only affects this page." : "Only affects this layout.")))
      .child(this.rows(t, entries.map(([key, option]) => {
        const id = `st-opt-${key}`;
        const value = Object.hasOwn(active, key) ? active[key] : option.default;
        const availability = Object.hasOwn(unavailable, key) ? unavailable[key] : null;
        const blocked = availability?.blocked ?? {};
        const missing = [...new Set(Object.values(blocked).flat())].join(", ");
        const description = [option.description, missing && `Requires mod: ${missing}.`].filter(Boolean).join(" ");
        const isSwitch = option.kind === "switch";
        const choose = (value, cx) => change(key, () => isSwitch ? value === "on" : value, cx);
        if (isSwitch && !availability) {
          const control = this.toggle(t, id, value, (_e, cx) => change(key, (saved) => !(typeof saved === "boolean" ? saved : option.default), cx));
          return this.row(t, option.label, description, control);
        }
        const choices = isSwitch ? [{ value: "off", label: "Off" }, { value: "on", label: "On" }] : option.choices;
        const control = this.layoutOptionPicker(t, id, choices, availability ? availability.active : value, choose, blocked);
        return this.row(t, option.label, description, control);
      })));
  }

  layoutOptionPicker(t, id, choices, selected, choose, blocked) {
    return h_flex()
      .max_w(256)
      .flex_wrap()
      .p(2)
      .gap(2)
      .rounded(RADIUS.lg)
      .border_1()
      .border_color(t.border)
      .bg(t.background)
      .children(
        choices.map(({ value, label }, index) => {
          const enabled = !Object.hasOwn(blocked, value);
          return div()
            .id(`${id}-${index}`)
            .max_w(240)
            .truncate()
            .tooltip(label)
            .px(12)
            .py(4)
            .rounded(RADIUS.md)
            .text_size(TEXT.field)
            .when(selected === value, (el) => el.bg(t.raised).text_color(t.foreground).border_1().border_color(t.border))
            .when(selected !== value, (el) => el.text_color(enabled ? t.muted : t.dim))
            .when(enabled, (el) => el.cursor_pointer()
              .when(selected !== value, (el) => el.hover((s) => s.text_color(t.foreground)))
              .on_click((_e, cx) => choose(value, cx)))
            .child(label);
        }),
      );
  }

  appearancePicker(t, cx) {
    const now = this.person.appearance ?? null;
    return h_flex()
      .p(2)
      .gap(2)
      .rounded(RADIUS.lg)
      .border_1()
      .border_color(t.border)
      .bg(t.background)
      .children(
        APPEARANCES.map(([value, label]) =>
          div()
            .id(`st-ap-${label}`)
            .px(12)
            .py(4)
            .rounded(RADIUS.md)
            .text_size(TEXT.field)
            .cursor_pointer()
            .when(now === value, (el) => el.bg(t.raised).text_color(t.foreground).border_1().border_color(t.border))
            .when(now !== value, (el) => el.text_color(t.muted).hover((s) => s.text_color(t.foreground)))
            .on_click((_e, cx) =>
              this.change((p) => {
                if (value === null) delete p.appearance;
                else p.appearance = value;
              }, cx),
            )
            .child(label),
        ),
      );
  }

  themePicker(t, light, all) {
    const s = settings();
    const current = light ? s.theme_light : s.theme_dark;
    const shown = shared("layout");
    const layoutNames = new Set(layouts());
    return h_flex()
      .max_w_full()
      .flex_wrap()
      .gap(6)
      .children(
        // A theme named like a layout (themes/win98.json) is that layout's own.
        all
          .filter((x) => Boolean(x.light) === light && (x.name === shown || !layoutNames.has(x.name)))
          .map(({ name, colors: c }) => {
          const on = name === current;
          const label = name.replace(/[-_]+/g, " ").replace(/(^|\s)\p{L}/gu, (initial) => initial.toUpperCase());
          const dot = (color) => div().w(6).h(6).rounded(3).bg(color);
          return this.pickerTile(t, on)
            .id(`st-t-${name}`)
            .role("button")
            .accessibility_label(label)
            .aria_selected(on)
            .tooltip(label)
            .w(90)
            .on_click((_e, cx) => {
              run("app.theme", { name });
              cx.notify();
            })
            .child(
              v_flex()
                .h(30)
                .w_full()
                .p(5)
                .justify_end()
                .gap(3)
                .rounded(RADIUS.md)
                .border_1()
                .border_color(t.border)
                .bg(c.background)
                .child(div().h(3).w(36).rounded(2).bg(c.terminal_foreground))
                .child(h_flex().gap(4).child(dot(c.accent)).child(dot(c.ansi1)).child(dot(c.ansi2)).child(dot(c.ansi3)).child(dot(c.ansi5))),
            )
            .child(
              // Two lines kept for every name, so a long one (Catppuccin Mocha) wraps instead of being cut and the tiles stay one height.
              div().w_full().min_h(THEME_LABEL_HEIGHT).whitespace_normal().text_center().text_size(TEXT.caption).text_color(on ? t.foreground : t.muted).child(label),
            );
        }),
      );
  }

  // The font in use, written in itself; a click opens the list.
  fontButton(t, which, family, def) {
    const open = this.picking === which;
    const trigger = div()
      .id(`st-f-${which}`)
      .w(200)
      .max_w_full()
      .px(12)
      .py(6)
      .rounded(RADIUS.control)
      .border_1()
      .border_color(open ? t.accent : t.border)
      .bg(t.raised)
      .cursor_pointer()
      .hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => {
        this.picking = open ? null : which;
        this.filter = "";
        this.fontInput.set_value("");
        if (this.picking) this.fontInput.focus();
        else this.handle.focus();
        cx.notify();
      })
      .child(div().font_family(family).text_size(TEXT.field).text_color(t.foreground).child(family));
    return Popup.new(`st-fp-${which}`, trigger)
      .when(open, (el) => el.content(this.fontList(t, which, def)));
  }

  fontList(t, which, def) {
    const q = this.filter.toLowerCase();
    const matches = fonts().filter((f) => f.toLowerCase().includes(q)).slice(0, 200);
    const choose = (name, cx) => {
      this.change((p) => {
        if (name === null) delete p[which];
        else p[which] = name;
      }, cx);
      this.picking = null;
      this.handle.focus();
      cx.notify();
    };
    const item = (id, label, family, onClick) =>
      div()
        .id(id)
        .px(10)
        .py(5)
        .rounded(RADIUS.md)
        .cursor_pointer()
        .hover((s) => s.bg(t.hover))
        .on_click(onClick)
        .child(div().font_family(family).text_size(TEXT.field).text_color(t.foreground).child(label));
    return v_flex()
      .id(`st-font-list-${which}`)
      .w(360)
      .on_mouse_down_out((_e, cx) => {
        this.picking = null;
        this.handle.focus();
        cx.notify();
      })
      .rounded(RADIUS.lg)
      .border_1()
      .border_color(t.border)
      .bg(t.background)
      // Let the child's native scroll run before stopping the page's wheel event.
      .on_scroll_wheel((_e, cx) => cx.stop_propagation())
      .child(
        div()
          .px(12)
          .py(8)
          .border_b(1)
          .border_color(t.border)
          .text_size(TEXT.field)
          .child(Input.new(this.fontInput).h(28).text_color(t.foreground)),
      )
      .child(
        div()
          .id(`st-fl-${which}`)
          .h(200)
          .p(4)
          .overflow_y_scrollbar()
          .when(!q, (el) => el.child(item(`st-fd-${which}`, `Default (${def})`, def, (_e, cx) => choose(null, cx))))
          .children(matches.map((f, i) => item(`st-fi-${which}-${i}`, f, f, (_e, cx) => choose(f, cx)))),
      );
  }

  look(t, cx) {
    const s = settings();
    const everyTheme = themes();
    const p = this.person;
    // Numbers come back from the host as 32-bit floats: 1.1 reads as 1.100000023841858.
    const same = (a, b) => (typeof a === "number" && typeof b === "number" ? Math.abs(a - b) < 1e-4 : a === b);
    const own = (key, composed, def) => !same(p[key] ?? def, composed);
    const size = (key, value, d, cx) => this.change((q) => (q[key] = Math.max(8, Math.min(32, (q[key] ?? value) + d))), cx);
    const step = (key, value, d, lo, hi, cx) => this.change((q) => (q[key] = Math.round(Math.max(lo, Math.min(hi, (q[key] ?? value) + d)) * 100) / 100), cx);
    const fontRow = (which, sizeKey, title, family, def, sizeNow) =>
      this.row(
        t,
        title,
        own(which, family, def) ? "This layout sets its own; yours shows in the others." : null,
        h_flex()
          .max_w_full()
          .flex_wrap()
          .gap(8)
          .items_center()
          .child(this.fontButton(t, which, family, def))
          // The panels' text follows zoom: they size their rows to it.
          .when(Boolean(sizeKey), (el) => el.child(this.stepper(t, `st-${sizeKey}`, `${Math.round(sizeNow)}`, (_e, cx) => size(sizeKey, sizeNow, -1, cx), (_e, cx) => size(sizeKey, sizeNow, 1, cx)))),
      );
    const typography = [
      this.row(
        t,
        "Zoom",
        "Everything: terminals, panels, text.",
        h_flex()
          .gap(8)
          .items_center()
          .child(this.stepper(t, "st-zoom", `${Math.round(s.zoom * 100)}%`, () => run("app.zoom_out"), () => run("app.zoom_in")))
          .child(this.button(t, "st-zoom-reset", "Reset", () => run("app.zoom_reset"))),
      ),
      fontRow("font", "font_size", "Terminal font", s.font_family, DEFAULT_FONT, s.font_size),
      this.row(
        t,
        "Terminal font weight",
        own("font_weight", s.font_weight, 500) ? "This layout sets its own; yours shows in the others." : `Bold text is ${s.font_weight_bold ?? 700} (font_weight_bold in settings.json).`,
        this.stepper(t, "st-font_weight", `${s.font_weight}`, (_e, cx) => step("font_weight", s.font_weight, -100, 100, 900, cx), (_e, cx) => step("font_weight", s.font_weight, 100, 100, 900, cx)),
      ),
      ...[
        ["terminal_line_height", "Terminal line height", 0.8, 2, 0.1],
        ["terminal_cell_width", "Terminal cell width", 0.8, 2, 0.05],
        ["terminal_scroll_speed", "Terminal scroll speed", 0.1, 5, 0.1],
      ].map(([key, title, min, max, step]) => {
        const by = (d) => (_e, cx) => this.change((q) => (q[key] = Math.max(min, Math.min(max, Math.round(Math.round(((q[key] ?? s[key]) + d) / step) * step * 100) / 100))), cx);
        return this.row(
          t, title,
          own(key, s[key], 1) ? "This layout sets its own; yours shows in the others." : null,
          this.stepper(t, `st-${key}`, `${Math.round(s[key] * 100)}%`, by(-step), by(step)),
        );
      }),
      fontRow("ui_font", null, "Interface font", s.ui_font_family, DEFAULT_UI_FONT),
    ];
    const markdownRows = this.markdownSizeRows(t);
    return v_flex()
      .w_full()
      .gap(GROUP_GAP)
      .when(Boolean(this.pageOptions(t)), (el) => el.child(this.pageOptions(t)))
      .child(this.group(t, "Theme", [
        this.row(t, "Appearance", "Light or dark, or as your system is now.", this.appearancePicker(t, cx)),
        this.row(t, "Dark", null, this.themePicker(t, false, everyTheme)),
        this.row(t, "Light", null, this.themePicker(t, true, everyTheme)),
      ], pages().some((p) => p.layout === shared("layout")) ? "For every page." : "For the layout you're in: each layout keeps its own light and dark theme."))
      .child(this.group(t, "Size and fonts", typography))
      .when(markdownRows.length > 0, (el) =>
        el.child(this.group(t, "Markdown text size", markdownRows, "The body text of each view; headings and code follow it. The reader's spacing and line length are in Settings > Drive.")))
      .when(features().some((f) => f.id === "conversation" && f.enabled), (el) =>
        el.child(this.group(t, "Conversation", CONVERSATION.map((spec) => this.stepperRow(t, "st-conversation", ["conversation"], spec)), "The conversation view's column. A narrow pane uses its whole width.")));
  }

  // One row per view that renders Markdown, its sample line drawn at the size it will read at.
  markdownSizeRows(t) {
    const on = new Set(features().filter((f) => f.enabled).map((f) => f.id));
    const sizeOf = (key, def) => (key === "drive" ? this.person.drive?.reader?.text_size : this.person.markdown?.[key]) ?? def;
    return MARKDOWN_SIZES.filter((v) => on.has(v.feature)).map(({ key, title, def }) => {
      const now = sizeOf(key, def);
      const by = (d) => (_e, cx) =>
        this.change((q) => {
          const [parent, path] = key === "drive" ? [((q.drive ??= {}).reader ??= {}), "text_size"] : [(q.markdown ??= {}), key];
          const next = Math.max(MARKDOWN_SIZE_MIN, Math.min(MARKDOWN_SIZE_MAX, Math.round((parent[path] ?? def) + d)));
          if (next === def) delete parent[path];
          else parent[path] = next;
          if (q.drive?.reader && Object.keys(q.drive.reader).length === 0) delete q.drive.reader;
          if (q.drive && Object.keys(q.drive).length === 0) delete q.drive;
          if (q.markdown && Object.keys(q.markdown).length === 0) delete q.markdown;
        }, cx);
      const preview = div()
        .h(MARKDOWN_PREVIEW_HEIGHT)
        .flex()
        .items_center()
        .min_w(0)
        .truncate()
        .text_size(now)
        .text_color(t.foreground)
        .child("The quick brown fox reads this line.");
      return this.row(t, title, preview, this.stepper(t, `st-md-${key}`, `${Math.round(now)}`, by(-1), by(1)), COLUMN);
    });
  }

  // One stepper row for the number at `path` + spec.key in settings.json; the default deletes the key and
  // every object it leaves empty, so the file keeps only what the person changed.
  stepperRow(t, id, path, { key, title, about, def, min, max, step, show }) {
    const now = path.reduce((o, k) => o?.[k], this.person)?.[key] ?? def;
    const by = (d) => (_e, cx) =>
      this.change((q) => {
        const parents = [q];
        for (const k of path) parents.push((parents[parents.length - 1][k] ??= {}));
        const parent = parents[parents.length - 1];
        const next = Math.round(Math.max(min, Math.min(max, (parent[key] ?? def) + d)) * 100) / 100;
        if (Math.abs(next - def) < 1e-6) delete parent[key];
        else parent[key] = next;
        for (let i = path.length; i > 0; i--) if (Object.keys(parents[i]).length === 0) delete parents[i - 1][path[i - 1]];
      }, cx);
    return this.row(t, title, about, this.stepper(t, `${id}-${key}`, show(now), by(-step), by(step)), COLUMN);
  }

  // drive.reader in settings.json. Open readers redraw when the file changes, so the document is the preview.
  drive(t) {
    const reader = this.person.drive?.reader ?? {};
    const rows = DRIVE_READER.map((spec) => this.stepperRow(t, "st-drive", ["drive", "reader"], spec));
    const changed = DRIVE_READER.some(({ key }) => reader[key] !== undefined);
    return v_flex()
      .w_full()
      .gap(GROUP_GAP)
      .child(this.group(t, "Reader", rows, "How Drive shows a document. Changes show at once in open documents."))
      .child(
        h_flex().child(
          this.button(t, "st-drive-reset", "Reset to defaults", (_e, cx) => this.change((q) => {
            if (q.drive) delete q.drive.reader;
            if (q.drive && Object.keys(q.drive).length === 0) delete q.drive;
          }, cx), !changed),
        ),
      );
  }

  keyboard(t) {
    const choices = [
      ["auto", "Automatic (Alt on US keyboards)"],
      ["on", "Alt"],
      ["off", "Types characters"],
      ["left", "Left Option is Alt"],
      ["right", "Right Option is Alt"],
    ];
    const rows = choices.map(([value, label], i) => {
      const on = (this.person.option_as_alt ?? "auto") === value;
      return h_flex()
        .id(`st-option-${value}`)
        .gap(10)
        .min_h(52)
        .px(16)
        .py(12)
        .items_center()
        .when(i === 0, (el) => el.rounded_t(10))
        .when(i === choices.length - 1, (el) => el.rounded_b(10))
        .cursor_pointer()
        .hover((s) => s.bg(t.hover))
        .on_click((_e, cx) => this.change((p) => { p.option_as_alt = value; }, cx))
        .child(div().text_color(on ? t.accent : t.muted).child(on ? "◉" : "○"))
        .child(div().text_size(TEXT.field).text_color(t.foreground).child(label));
    });
    return this.group(t, "Option key", rows, "Use Option for terminal shortcuts or to type accents and special characters.");
  }

  // Setup ----------------------------------------------------------------

  // This computer plus every machine whose link is up; the others get no call.
  setupMachines() {
    return ["local", ...daemonMachines().filter((m) => m.link === "connected").map((m) => m.name)];
  }

  // The first read of the section Settings opened on (app.settings {section}); open() reads a picked one.
  readShownSection(cx) {
    if (this.section === "setup") this.runSetupChecks(cx);
    if (this.section === "config") this.loadConfig(this.configMachine, cx);
    if (this.section === "agents") this.loadAgentViews(this.agentsMachine, cx);
    if (this.section === "updates") this.loadReleaseNotes(cx);
    // The nav lists plugins on every page, so they are read whatever page Settings opened on.
    this.loadPlugins(cx);
    if (this.browseAsk) {
      this.readCatalog(this.browseAsk, cx);
      this.browseAsk = null;
    }
  }

  runSetupChecks(cx) {
    for (const machine of this.setupMachines()) this.runSetupCheck(machine, cx);
  }

  // Each check has its own deadline, so one call can take seconds. The last
  // answer stays on screen (faded) until the new one replaces it.
  runSetupCheck(machine, cx, before) {
    const token = (this.setup[machine]?.token ?? 0) + 1;
    this.setup[machine] = { ...this.setup[machine], loading: true, token };
    cx.notify();
    cx.spawn(async (cx) => {
      let next;
      try {
        if (before) {
          const done = await before();
          if (!done.ok) throw new Error(done.error?.message || "It didn't work.");
        }
        const answer = await daemonCall("setup.check", { machine });
        if (!answer.ok) throw new Error(answer.error?.message || "The check didn't run.");
        next = { checks: answer.result.checks, error: null };
      } catch (e) {
        next = { checks: this.setup[machine]?.checks, error: String(e?.message ?? e) };
      }
      if (this.setup[machine]?.token !== token) return;
      this.setup[machine] = { ...next, loading: false, token };
      cx.notify();
    });
  }

  // `marker` is [colour, words]: the dot sits on the title line and its tooltip says the state in words.
  setupRow(t, id, title, about, [color, words], control) {
    return h_flex().id(id).w_full().min_h(52).px(16).py(12).gap(10).items_center().flex_wrap()
      .child(v_flex().flex_grow(1).flex_basis(130).min_w(0).gap(3)
        .child(h_flex().items_center().gap(SETUP_DOT_GAP)
          .child(div().id(`${id}-state`).w(SETUP_DOT).h(17).flex_none().flex().items_center().tooltip(words)
            .child(div().w(SETUP_DOT).h(SETUP_DOT).rounded(RADIUS.sm).bg(color)))
          .child(div().text_size(TEXT.field).text_color(t.foreground).child(title)))
        .when(Boolean(about), (el) => el.child(div().pl(SETUP_DOT + SETUP_DOT_GAP).text_size(TEXT.body).line_height("17px").text_color(t.muted).child(about))))
      .when(Boolean(control), (el) => el.child(div().flex_none().max_w_full().child(control)));
  }

  setupGroup(t, machine, cx) {
    const m = daemonMachines().find((x) => x.name === machine);
    const title = machine === "local" ? "This computer" : machine;
    const heading = h_flex().items_center().gap(8).px(2).pb(8)
      .child(SectionLabel.new(`st-setup-h-${machine}`, { text: title }));
    if (machine !== "local" && m?.link !== "connected") {
      const label = LINK_LABELS[m?.link] ?? m?.link ?? "not linked";
      return v_flex().w_full().child(heading)
        .child(this.card(t, [this.setupRow(t, `st-setup-${machine}-link`, "Not checked", `${label}. Connect it in Machines to check it.`, [t.dim, "Not checked"])]));
    }
    const state = this.setup[machine];
    const loading = !state || state.loading;
    // The spinner's slot is always there, so the heading never moves.
    heading.child(div().w(12).h(12).flex_none().when(loading, (el) => el.child(svg("icons/ui/spinner.svg").size(12).text_color(t.working).spin(900))));
    const states = { ok: [t.ansi2, "Working"], warn: [t.ansi3, "Needs a fix"], fail: [t.danger, "Needs a fix"], skip: [t.dim, "Not set"] };
    const rows = state?.checks
      ? state.checks.map((c) => {
          const control = c.fix
            ? this.button(t, `st-setup-fix-${machine}-${c.key}`, c.fix.label, (_e, cx) =>
                this.runSetupCheck(machine, cx, () => daemonCall(c.fix.op, c.fix.input)), loading)
            : null;
          return this.setupRow(t, `st-setup-${machine}-${c.key}`, c.title, c.detail, states[c.state] ?? states.skip, control).opacity(loading ? 0.5 : 1);
        })
      : [this.setupRow(t, `st-setup-${machine}-first`, "Checking...", null, [t.dim, "Checking"]).opacity(0.5)];
    return v_flex().w_full().child(heading)
      .child(this.card(t, rows))
      .when(Boolean(state?.error), (el) => el.child(div().px(2).pt(8).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(state.error)));
  }

  // Plugins ----------------------------------------------------------------

  // Reads every machine's collections and plugins. The last good read stays on screen while the next one runs
  // and when it fails; a newer read drops an older answer that arrives late.
  loadPlugins(cx) {
    cx.spawn(async (cx) => {
      await this.refreshPlugins();
      cx.notify();
    });
  }

  // The read itself, for a body that must see the new lists before it goes on: a switch keeps showing where it is going until
  // they land, so a second click reads the new state, not the one before the first.
  async refreshPlugins() {
    const token = ++this.pluginToken;
    this.pluginsSeen = plugins().changed;
    {
      let next;
      try {
        const [collections, list, jobs, sources, inputs, bindings] = await Promise.all([
          daemonCall("plugin_collection.list", {}), daemonCall("plugin.list", {}), daemonCall("plugin_job.list", {}), daemonCall("plugin_source.list", {}),
          daemonCall("plugin_input.list", {}), daemonCall("plugin_binding.list", {}),
        ]);
        for (const answer of [collections, list, jobs]) if (!answer.ok) throw new Error(answer.error?.message || "The daemon didn't answer.");
        const machines = [...list.result.machines];
        for (const m of [...collections.result.machines, ...(jobs.result.machines ?? [])]) if (!machines.some((x) => x.name === m.name)) machines.push(m);
        // A daemon without installs answers no sources; the rest of the page still reads.
        next = {
          collections: collections.result.collections, plugins: list.result.plugins, jobs: jobs.result.jobs ?? [], sources: sources.ok ? sources.result.sources ?? [] : [],
          inputs: inputs.ok ? inputs.result.inputs ?? [] : this.pluginData?.inputs ?? [], bindings: bindings.ok ? bindings.result.bindings ?? [] : this.pluginData?.bindings ?? [],
          machines, error: null,
        };
      } catch (e) {
        // A first read that fails has no last good one to keep: draw empty lists under the error.
        next = { collections: [], plugins: [], jobs: [], sources: [], inputs: [], bindings: [], machines: [], ...this.pluginData, error: String(e?.message ?? e) };
      }
      if (token !== this.pluginToken) return;
      this.pluginData = next;
      if (!next.error) this.pieces = {};
      this.landLink();
    }
  }

  // A link to a plugin that no machine has goes to All plugins instead of an empty page.
  landLink() {
    const want = this.reveal;
    if (!want || this.section !== `plugin:${want.id}` || this.pluginData.error || this.pluginRowsOf(this.pluginData, want.id).length) return;
    this.reveal = null;
    this.section = "plugins";
  }

  // Shows a section of a plugin page: the link's target once the page has drawn it, scrolled to the top and marked for a moment.
  goToSection(id, anchor, cx) {
    this.reveal = { id, anchor };
    cx.notify();
  }

  // Called by the page with the sections it drew, in order under its header (the body's first child).
  revealAnchor(id, shown, cx) {
    const want = this.reveal;
    if (want?.id !== id) return;
    this.reveal = null;
    const at = want.anchor ? shown.indexOf(want.anchor) : -1;
    if (at < 0) return;
    this.bodyScroll.scroll_to_item(at + 1, "top");
    const flash = (this.flash = { anchor: want.anchor, fading: false });
    cx.timer.after(MOTION.flash, (cx) => {
      if (this.flash !== flash) return;
      flash.fading = true;
      cx.notify();
    });
    cx.timer.after(MOTION.flash + MOTION.short, (cx) => {
      if (this.flash !== flash) return;
      this.flash = null;
      cx.notify();
    });
  }

  // A ring over the section a link opened, which fades out. It floats over the section, so nothing moves.
  flashed(t, anchor, block) {
    if (this.flash?.anchor !== anchor) return block;
    return div().relative().child(block)
      .child(div().id(`st-flash-${anchor}`).absolute().top(-6).bottom(-6).left(-8).right(-8).rounded(RADIUS.lg).border_2().border_color(t.pane_focus)
        .opacity(this.flash.fading ? 0 : 1).transition("opacity", MOTION.short));
  }

  togglePlugin(row, cx) {
    const key = `${row.machine}/${row.name}`;
    if (key in this.pluginPending) return;
    this.pluginPending[key] = !row.enabled;
    cx.notify();
    cx.spawn(async (cx) => {
      let failure = null;
      try {
        const answer = await daemonCall(row.enabled ? "plugin.disable" : "plugin.enable", { machine: row.machine, plugin: row.name });
        if (!answer.ok) throw new Error(answer.error?.message || "The daemon refused.");
      } catch (e) {
        failure = String(e?.message ?? e);
      }
      if (!failure) await this.refreshPlugins();
      delete this.pluginPending[key];
      if (failure) notify({ title: "Couldn't change the plugin", body: `${/[.!?]$/.test(failure) ? failure : `${failure}.`} Nothing changed.`, level: "needs" });
      cx.notify();
    });
  }

  toggleJob(row, cx) {
    const key = `${row.machine}/${row.job}`;
    if (key in this.jobPending) return;
    this.jobPending[key] = !row.on;
    cx.notify();
    cx.spawn(async (cx) => {
      let failure = null;
      try {
        const answer = await daemonCall("plugin_job.set", { machine: row.machine, job: row.job, on: !row.on });
        if (!answer.ok) throw new Error(answer.error?.message || "The daemon refused.");
      } catch (e) {
        failure = String(e?.message ?? e);
      }
      if (!failure) await this.refreshPlugins();
      delete this.jobPending[key];
      if (failure) notify({ title: "Couldn't change the job", body: `${/[.!?]$/.test(failure) ? failure : `${failure}.`} Nothing changed.`, level: "needs" });
      cx.notify();
    });
  }

  // One entry per job id, with its row on each machine that has it. Jobs of no plugin group under null.
  jobGroups(jobs) {
    const byPlugin = new Map();
    for (const row of jobs ?? []) {
      const plugin = row.plugin ?? null;
      if (!byPlugin.has(plugin)) byPlugin.set(plugin, new Map());
      const byJob = byPlugin.get(plugin);
      if (!byJob.has(row.job)) byJob.set(row.job, { job: row.job, kind: row.kind, title: row.title, plugin, rows: [] });
      byJob.get(row.job).rows.push(row);
    }
    return new Map([...byPlugin].map(([plugin, byJob]) => [plugin, [...byJob.values()]]));
  }

  machineLabel(name) {
    return name === "local" ? "This computer" : name;
  }

  // The machine's name inside a sentence.
  machineInText(name) {
    return name === "local" ? "this computer" : name;
  }

  // Where a job runs now: on and not stopped by its plugin's switch. "No linked machine" only when every machine that has it is out of reach.
  runsOn(entry, down) {
    const where = entry.rows.filter((r) => r.on && !r.stopped && !down.has(r.machine)).map((r) => this.machineInText(r.machine));
    if (where.length) return `Runs on ${where.join(", ")}`;
    if (entry.rows.every((r) => down.has(r.machine))) return "Runs on no linked machine";
    return entry.rows.length === 1 ? `Off on ${this.machineInText(entry.rows[0].machine)}` : "Off everywhere";
  }

  // Why a job waits off, from the daemon's new_reason; a daemon that predates it says nothing more than that.
  jobReason(job) {
    const plugin = job.plugin ? this.pluginLabel(job.plugin) : null;
    const here = this.machineInText(job.machine);
    if (job.new_reason === "plugin_new" && plugin) return `${plugin} is new on ${here}: none of its jobs is switched on there yet.`;
    if (job.new_reason === "folder" && plugin) return `It appeared in ${plugin}'s folder, by a sync or an edit, and nobody has switched it on ${here} yet.`;
    return `Nobody has switched it on ${here} yet.`;
  }

  // `prefix` keeps the ids apart when a job's switch shows twice on one page (Needs you and the jobs table).
  jobSwitch(t, entry, machine, down, prefix = "st-job") {
    const row = entry.rows.find((r) => r.machine === machine);
    const key = `${machine}/${entry.job}`;
    const id = `${prefix}-${key}`;
    const pending = key in this.jobPending;
    const why = !row ? `Not on ${this.machineInText(machine)}` : down.has(machine) ? "This machine isn't reachable now" : null;
    const on = row ? (pending ? this.jobPending[key] : row.on) : false;
    const off = Boolean(why) || pending;
    const sw = Switch.new(id).checked(on).disabled(off)
      .on_change((_next, cx) => this.toggleJob(row, cx))
      .flex_none().rounded_full().border_1().border_color("#00000000")
      .when(!off, (el) => el.cursor_pointer().focus((s) => s.border_color(t.blocked)))
      .child(SwitchFace.new(`${id}-face`, { on }));
    return h_flex().id(`${id}-slot`).flex_none().gap(6).items_center()
      .when(off, (el) => el.opacity(pending ? FADE.inactive : FADE.disabled))
      .when(Boolean(why), (el) => el.tooltip(why))
      .child(sw);
  }

  // One group per collection name, then installed, then built-in. A plugin is one entry per id with its row on each machine,
  // in the order the machines list it; a collection name two machines share is one group, its folder the local one.
  pluginGroups(data) {
    const groups = new Map();
    const group = (name) => {
      if (!groups.has(name)) groups.set(name, { name, collections: [], plugins: [] });
      return groups.get(name);
    };
    const entry = (list, row) => {
      let found = list.find((p) => p.id === row.name);
      if (!found) list.push((found = { id: row.name, rows: [] }));
      found.rows.push(row);
    };
    for (const c of data.collections) group(c.name).collections.push(c);
    const builtIn = [];
    const installed = [];
    for (const p of data.plugins) {
      if (p.origin === "built-in") entry(builtIn, p);
      else if (p.origin === "installed") entry(installed, p);
      else entry(group(p.collection ?? "").plugins, p);
    }
    return { named: [...groups.values()], builtIn, installed };
  }

  // Machines that didn't answer the last read: their rows stay, faded, and take no writes.
  downMachines(data) {
    return new Set(data.machines.filter((m) => m.state !== "connected").map((m) => m.name));
  }

  // The rows of one plugin id, one per machine that has it.
  pluginRowsOf(data, id) {
    return (data?.plugins ?? []).filter((p) => p.name === id);
  }

  // Plugins with a nav entry: on for a reachable machine, or with a problem or a new arrival on any. The built-in plugin has
  // nothing to set, so it gets one only with a problem.
  pluginEntryIds(data) {
    const down = this.downMachines(data);
    const ids = [...new Set(data.plugins.map((p) => p.name))].filter((id) => {
      const rows = this.pluginRowsOf(data, id);
      return rows.some((r) => r.origin !== "built-in" && r.enabled && !down.has(r.machine)) || rows.some((r) => r.problems.length || r.new);
    });
    const label = (id) => this.pluginLabel(id, data);
    return ids.sort((a, b) => label(a).localeCompare(label(b), undefined, { sensitivity: "base" }) || a.localeCompare(b));
  }

  // The nav's plugin entries. The set is fixed at the first good read after Settings opens, so a switch flipped on a page
  // never moves the rows under it; an entry that no longer qualifies stays, faded, until Settings opens again.
  pluginEntries() {
    const data = this.pluginData;
    if (!data) return [];
    const live = this.pluginEntryIds(data);
    if (!this.navPlugins && !data.error) this.navPlugins = live;
    return (this.navPlugins ?? live).map((id) => ({ id, label: this.pluginLabel(id), faded: !live.includes(id) }));
  }

  // Read again once when the daemon says something changed; no timer.
  keepPluginsFresh(cx) {
    if (this.pluginsSeen !== plugins().changed) this.loadPlugins(cx);
  }

  pluginSwitch(t, row, down) {
    const key = `${row.machine}/${row.name}`;
    const id = `st-plugin-${key}`;
    const pending = key in this.pluginPending;
    if (!row.can_toggle && row.origin === "built-in") return div().id(id).flex_none().text_size(TEXT.body).text_color(t.dim).child("Always on");
    const why = down
      ? "This machine isn't reachable now"
      : !row.can_toggle ? `Can't be switched on until its problem is fixed${row.problems[0] ? `: ${row.problems[0].message}` : ""}` : null;
    const on = pending ? this.pluginPending[key] : row.enabled;
    const off = Boolean(why) || pending;
    const sw = Switch.new(id).checked(on).disabled(off)
      .on_change((_next, cx) => this.togglePlugin(row, cx))
      .flex_none().rounded_full().border_1().border_color("#00000000")
      .when(!off, (el) => el.cursor_pointer().focus((s) => s.border_color(t.blocked)))
      .child(SwitchFace.new(`${id}-face`, { on }));
    return div().id(`${id}-slot`).flex_none().when(off, (el) => el.opacity(pending ? FADE.inactive : FADE.disabled)).when(Boolean(why), (el) => el.tooltip(why)).child(sw);
  }

  pluginProblemLine(t, id, problem) {
    return div().id(id).text_size(TEXT.body).line_height("17px").text_color(t.danger)
      .child(problem.piece ? `${problem.piece}: ${problem.message}` : problem.message);
  }

  // An installed copy's source, and the question its Update or Remove asks before it acts.
  installedAbout(t, row) {
    const update = row.installed.update;
    return v_flex().gap(2)
      .child(div().id(`st-plugin-from-${row.machine}-${row.name}`).text_size(TEXT.body).line_height("17px").text_color(t.dim).child(this.installedFrom(row.installed)))
      .when(Boolean(update), (el) => el.child(h_flex().pt(2).child(Chip.new(`st-plugin-avail-${row.machine}-${row.name}`, { label: this.updateText(update), tone: "accent" }))))
      .when(Boolean(this.confirming(row)), (el) => el.child(div().id(`st-plugin-ask-${row.machine}-${row.name}`).text_size(TEXT.body).line_height("17px").text_color(t.foreground).child(this.confirmText(row))));
  }

  // Installed plugins ------------------------------------------------------

  installedFrom(from) {
    const at = from.git_ref ?? (from.commit ? from.commit.slice(0, 7) : null);
    const follows = from.pinned ? `pinned at ${at ?? "its version"}` : "follows the default branch";
    return `From ${from.source} · ${follows}`;
  }

  // What plugin.update would bring, from the machine's last update check.
  updateText(update) {
    if (update.version) return `${update.version} available`;
    if (update.commit) return `Commit ${update.commit.slice(0, 7)} available`;
    return "Newer copy available";
  }

  // Asks every reachable machine to check its installed plugins' sources now; the finds come back on the rows.
  checkUpdates(data, cx) {
    if (this.updatesChecking) return;
    const machines = data.machines.filter((m) => m.state === "connected").map((m) => m.name);
    this.updatesChecking = true;
    cx.notify();
    cx.spawn(async (cx) => {
      const answers = await Promise.all(machines.map((machine) => daemonCall("plugin.check_updates", { machine }).then((answer) => [machine, answer])));
      this.updatesChecking = false;
      const problems = answers.flatMap(([machine, answer]) => answer.ok
        ? (answer.result.failed ?? []).map((f) => `${f.plugin} on ${this.machineInText(machine)}: ${f.error}`)
        : [`${this.machineInText(machine)}: ${answer.error?.message || "The daemon didn't answer."}`]);
      if (problems.length) notify({ title: "Couldn't check every plugin", body: problems.join("\n"), level: "needs" });
      this.loadPlugins(cx);
      cx.notify();
    });
  }

  chatCount(n) {
    return n === 1 ? "1 live chat" : `${n} live chats`;
  }

  confirming(row) {
    return this.installConfirm?.key === `${row.machine}/${row.name}` ? this.installConfirm.action : null;
  }

  confirmText(row) {
    const live = row.installed?.live_chats?.length ?? 0;
    const version = this.installConfirm?.version;
    if (this.confirming(row) === "update") return `${version ? `Moving to ${version}` : "Updating"} stops its ${this.chatCount(live)} on ${this.machineInText(row.machine)}.`;
    const stops = live ? ` Its ${this.chatCount(live)} stop.` : "";
    return `Remove ${row.name} from ${this.machineInText(row.machine)}?${stops} Its inboxes, items and Drive folders stay.`;
  }

  // Update and Remove ask first when they would stop live chats or delete the copy; a refusal is one toast with the daemon's words.
  // `version` moves an installed plugin to that tag, older or newer, and pins it there.
  askInstalled(row, action, cx, version = null) {
    const live = row.installed?.live_chats?.length ?? 0;
    if (action === "remove" || live) {
      this.installConfirm = { key: `${row.machine}/${row.name}`, action, version };
      cx.notify();
      return;
    }
    this.runInstalled(row, action, cx, version);
  }

  runInstalled(row, action, cx, version = null) {
    const key = `${row.machine}/${row.name}`;
    if (key in this.installBusy) return;
    this.installBusy[key] = action;
    this.installConfirm = null;
    cx.notify();
    const stop = (row.installed?.live_chats?.length ?? 0) > 0;
    cx.spawn(async (cx) => {
      const answer = await daemonCall(action === "update" ? "plugin.update" : "plugin.remove", { machine: row.machine, plugin: row.name, stop, ...(version ? { version } : {}) });
      await this.refreshPlugins();
      delete this.installBusy[key];
      if (!answer.ok) {
        const { message = "The daemon refused.", hint = "" } = answer.error ?? {};
        notify({ title: action === "update" ? "Couldn't update the plugin" : "Couldn't remove the plugin", body: [message, hint].filter(Boolean).map((line) => (/[.!?]$/.test(line) ? line : `${line}.`)).join(" "), level: "needs" });
      } else if (action === "update") {
        const r = answer.result;
        const where = row.machine === "local" ? "" : ` on ${row.machine}`;
        notify(r.changed
          ? { title: `Updated ${row.name}${where}`, body: r.from && r.to && r.from !== r.to ? `${r.from} to ${r.to}.` : "It has the source's newest files.", level: "success" }
          : { title: `${row.name} is up to date${where}`, body: r.to ? `It stays at ${r.to}.` : "Nothing changed.", level: "info" });
      }
      cx.notify();
    });
  }

  installedControls(t, row, down, withSwitch = true) {
    const key = `${row.machine}/${row.name}`;
    const busy = this.installBusy[key];
    const asking = this.confirming(row);
    if (asking) {
      return h_flex().flex_none().gap(8).items_center()
        .child(this.button(t, `st-plugin-cancel-${key}`, "Cancel", (_e, cx) => { this.installConfirm = null; cx.notify(); }))
        .child(this.button(t, `st-plugin-go-${key}`, asking === "update" ? "Stop chats and update" : "Remove", (_e, cx) => this.runInstalled(row, asking, cx, this.installConfirm?.version ?? null), false, true));
    }
    const off = down || Boolean(busy);
    return h_flex().flex_none().gap(8).items_center()
      .child(this.versionPicker(t, row, off))
      .child(this.button(t, `st-plugin-update-${key}`, busy === "update" ? "Updating..." : "Update", (_e, cx) => this.askInstalled(row, "update", cx), off))
      .child(this.button(t, `st-plugin-remove-${key}`, busy === "remove" ? "Removing..." : "Remove", (_e, cx) => this.askInstalled(row, "remove", cx), off))
      .when(withSwitch, (el) => el.child(this.pluginSwitch(t, row, down)));
  }

  // Inputs and bindings ----------------------------------------------------

  inputId(i) {
    return `${i.machine}/${i.plugin}/${i.key}`;
  }

  shownValue(v) {
    return typeof v === "string" ? v : JSON.stringify(v);
  }

  // What the input holds on its machine, in words.
  inputState(i) {
    if (i.value !== null && i.value !== undefined) return `Set here: ${this.shownValue(i.value)}`;
    if (i.default !== null && i.default !== undefined) return `Default: ${this.shownValue(i.default)}`;
    return "Not set";
  }

  writeInput(i, value, cx) {
    const id = this.inputId(i);
    if (this.inputBusy[id]) return;
    this.inputBusy[id] = { value };
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin_input.set", { machine: i.machine, plugin: i.plugin, key: i.key, ...(value === undefined ? {} : { value }) });
      if (answer.ok) await this.refreshPlugins();
      delete this.inputBusy[id];
      if (!answer.ok) {
        const { message = "The daemon refused.", hint = "" } = answer.error ?? {};
        notify({ title: "Couldn't change the input", body: [message, hint].filter(Boolean).map((line) => (/[.!?]$/.test(line) ? line : `${line}.`)).join(" "), level: "needs" });
      } else if (this.inputEdit && this.inputId(this.inputEdit) === id) {
        this.inputEdit = null;
        this.handle.focus();
      }
      if (!answer.ok) this.loadPlugins(cx);
      cx.notify();
    });
  }

  editInput(i, cx) {
    this.inputEdit = { machine: i.machine, plugin: i.plugin, key: i.key, type: i.type };
    const now = i.value ?? i.default;
    this.inputField.set_value(now === null || now === undefined ? "" : this.shownValue(now));
    this.inputField.focus();
    cx.notify();
  }

  // A number input refuses text the daemon would refuse too, so the field keeps what was typed.
  saveTypedInput(cx) {
    const edit = this.inputEdit;
    if (!edit) return;
    const text = this.inputField.value();
    if (edit.type === "number") {
      const n = Number(text.trim());
      if (!text.trim() || !Number.isFinite(n)) {
        notify({ title: "Couldn't change the input", body: `${edit.key} takes a number.`, level: "needs" });
        return;
      }
      return this.writeInput(edit, n, cx);
    }
    this.writeInput(edit, text, cx);
  }

  inputControl(t, i, down) {
    const id = this.inputId(i);
    const busy = Boolean(this.inputBusy[id]);
    const off = down || busy;
    const own = i.value !== null && i.value !== undefined;
    const reset = own ? [this.button(t, `st-input-reset-${id}`, i.default !== null && i.default !== undefined ? "Use default" : "Clear", (_e, cx) => this.writeInput(i, undefined, cx), off)] : [];
    const slot = h_flex().id(`st-input-ctl-${id}`).flex_none().gap(8).items_center().when(down, (el) => el.tooltip("This machine isn't reachable now"));
    if (i.type === "bool") {
      const on = Boolean(busy ? this.inputBusy[id].value ?? i.default : i.value ?? i.default);
      const sw = Switch.new(`st-input-sw-${id}`).checked(on).disabled(off)
        .on_change((_next, cx) => this.writeInput(i, !on, cx))
        .flex_none().rounded_full().border_1().border_color("#00000000")
        .when(!off, (el) => el.cursor_pointer().focus((s) => s.border_color(t.blocked)))
        .child(SwitchFace.new(`st-input-sw-${id}-face`, { on }));
      return slot.children(reset).child(div().when(off, (el) => el.opacity(busy ? FADE.inactive : FADE.disabled)).child(sw));
    }
    if (i.options?.length) return slot.children(reset).child(this.optionPicker(t, i, off));
    return slot.children(reset).child(this.button(t, `st-input-edit-${id}`, "Edit", (_e, cx) => this.editInput(i, cx), off));
  }

  // An input with options picks one from plugin.yaml's list, in its order, instead of typing.
  optionPicker(t, i, off) {
    const id = this.inputId(i);
    const pick = `st-input-pick-${id}`;
    const now = i.unused ? i.default : i.value ?? i.default;
    const shown = now === null || now === undefined ? null : this.shownValue(now);
    const label = this.inputBusy[id] ? "Saving..." : shown ?? "Choose";
    const { open, trigger } = this.pickerButton(t, pick, label, off);
    const choices = i.options.map((option, n) => [String(n), this.shownValue(option), (cx) => {
      this.picking = null;
      this.handle.focus();
      if (this.shownValue(option) === shown && !i.unused && i.value !== null && i.value !== undefined) return cx.notify();
      this.writeInput(i, option, cx);
    }, this.shownValue(option) === shown]);
    return Popup.new(`${pick}-popover`, trigger).when(open, (el) => el.content(this.pickerList(t, pick, choices, null)));
  }

  // The input's type in words, with a number's bounds: "number, 1 to 30".
  inputType(i) {
    const has = (n) => n !== null && n !== undefined;
    if (has(i.min) && has(i.max)) return `${i.type}, ${i.min} to ${i.max}`;
    if (has(i.min)) return `${i.type}, at least ${i.min}`;
    if (has(i.max)) return `${i.type}, at most ${i.max}`;
    return i.type;
  }

  inputRow(t, i, down) {
    const id = this.inputId(i);
    const editing = this.inputEdit && this.inputId(this.inputEdit) === id;
    const title = i.title || i.key;
    const line = (color) => div().text_size(TEXT.body).line_height("17px").text_color(color);
    const fallback = i.default !== null && i.default !== undefined ? "the default applies" : "it has no value";
    // The type and env var are for whoever writes the plugin: they wait in the row's tooltip.
    const about = v_flex().gap(2)
      .when(Boolean(i.about), (el) => el.child(line(t.muted).id(`st-input-about-${id}`).child(i.about)))
      .child(line(t.foreground).id(`st-input-value-${id}`).child(this.inputState(i)))
      .when(Boolean(i.unused), (el) => el.child(line(t[LEVEL.needs.token]).id(`st-input-unused-${id}`).child(`Not used: ${i.unused}, so ${fallback}.`)));
    const row = v_flex().id(`st-input-row-${id}`).w_full().tooltip(`${this.inputType(i)} · ${i.env}`).when(down, (el) => el.opacity(FADE.inactive))
      .child(this.row(t, title, about, this.inputControl(t, i, down)));
    if (!editing) return row;
    const busy = Boolean(this.inputBusy[id]);
    return row.child(h_flex().px(SETTING.padX).pb(SETTING.padY).gap(6).items_center()
      .child(Input.new(this.inputField).flex_1().min_w(0).h(32).px(10).rounded(RADIUS.control).border_1().border_color(this.inputFocused ? t.accent : t.input).bg(t.background).text_size(TEXT.field).text_color(t.foreground))
      .child(this.button(t, `st-input-cancel-${id}`, "Cancel", (_e, cx) => { this.inputEdit = null; this.handle.focus(); cx.notify(); }))
      .child(this.button(t, `st-input-save-${id}`, busy ? "Saving..." : "Save", (_e, cx) => this.saveTypedInput(cx), busy, true)));
  }

  inputsBlock(t, inputs, down) {
    if (!inputs.length) return null;
    return v_flex().id("st-ppage-inputs").w_full()
      .child(this.heading(t, "Inputs"))
      .child(div().px(2).pb(8).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("Values from the plugin's plugin.yaml, kept per machine. Its commands and chats get them as env."))
      .child(this.card(t, inputs.map((i) => this.inputRow(t, i, down))));
  }

  bindingId(b) {
    return `${b.machine}/${b.plugin}/${b.binding}`;
  }

  // The line under a key: a Drive folder's path, or what the inbox selector can't say on its own.
  bindingText(b) {
    if (b.binding.startsWith("drive.")) return b.label ? `Folder ${b.label}` : "Not bound here";
    if (!b.target) return "Not bound here";
    if (!b.label) return `Points at ${b.target}, which is gone`;
    return b.adopted ? "Kept with its items" : null;
  }

  // What the closed inbox selector reads: the bound inbox's name, a placeholder while unbound, a warning when the binding is broken.
  bindingChoice(b) {
    if (b.orphaned) return { text: "No longer declared", tone: "warning" };
    if (!b.target) return { text: "Choose an inbox...", tone: "placeholder" };
    if (!b.label) return { text: "Inbox missing", tone: "warning" };
    return { text: b.label, tone: "value" };
  }

  loadInboxes(machine, cx) {
    this.inboxChoices[machine] = { inboxes: this.inboxChoices[machine]?.inboxes ?? null, error: null };
    cx.spawn(async (cx) => {
      const answer = await daemonCall("inbox.list", { machine });
      this.inboxChoices[machine] = answer.ok
        ? { inboxes: (answer.result.inboxes ?? []).filter((i) => i.machine === machine), error: null }
        : { inboxes: [], error: answer.error?.message || "The daemon didn't answer." };
      cx.notify();
    });
  }

  // An inbox id as the binding's machine names it: inbox.list names another machine's ids with the machine in front.
  bareInbox(id) {
    const slash = id.indexOf("/");
    return slash < 0 ? id : id.slice(slash + 1);
  }

  bind(b, to, cx) {
    const id = this.bindingId(b);
    this.picking = null;
    this.handle.focus();
    if (this.inputBusy[id]) return;
    this.inputBusy[id] = true;
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin_binding.set", { machine: b.machine, plugin: b.plugin, binding: b.binding, ...(to ? { to } : {}) });
      await this.refreshPlugins();
      delete this.inputBusy[id];
      if (!answer.ok) {
        const { message = "The daemon refused.", hint = "" } = answer.error ?? {};
        notify({ title: "Couldn't change the inbox", body: [message, hint].filter(Boolean).map((line) => (/[.!?]$/.test(line) ? line : `${line}.`)).join(" "), level: "needs" });
      }
      cx.notify();
    });
  }

  // A popover list under a button, like the WSL picker: `choices` are [key, label, onPick, chosen].
  pickerList(t, id, choices, note) {
    return v_flex().id(`${id}-list`).min_w(200).max_h(280).overflow_y_scroll().mt(4).p(4)
      .rounded(RADIUS.lg).border_1().border_color(t.border).bg(t.popover).shadow_md()
      .when(Boolean(note), (el) => el.child(div().px(10).py(6).text_size(TEXT.body).text_color(t.dim).child(note)))
      .children(choices.map(([key, label, onPick, chosen]) => h_flex().id(`${id}-${key}`).px(10).py(6).gap(12).items_center().justify_between()
        .rounded(RADIUS.md).cursor_pointer().hover((s) => s.bg(t.hover))
        .on_click((_e, cx) => onPick(cx))
        .child(div().text_size(TEXT.field).text_color(chosen ? t.foreground : t.muted).child(label))
        .when(Boolean(chosen), (el) => el.child(svg("icons/ui/check.svg").size(12).text_color(t.accent)))));
  }

  // `color` tints the label (a placeholder or a warning); `maxWidth` cuts a long label, whose whole text shows on hover.
  pickerButton(t, id, label, disabled, onOpen, { color = null, maxWidth = null } = {}) {
    const open = this.picking === id;
    const text = div().min_w(0).truncate().text_color(disabled ? t.dim : color ?? t.foreground).child(label);
    const trigger = h_flex().id(id).flex_none().h(28).px(12).gap(8).items_center()
      .rounded(RADIUS.control).border_1().border_color(open ? t.accent : t.ring)
      .text_size(TEXT.field)
      .when(maxWidth !== null, (el) => el.max_w(maxWidth).tooltip(label))
      .when(!disabled, (el) => el.cursor_pointer().hover((s) => s.bg(t.hover)).on_click((_e, cx) => {
        this.picking = open ? null : id;
        if (open) this.handle.focus();
        else onOpen?.(cx);
        cx.notify();
      }))
      .child(text)
      .child(svg("icons/ui/chevron-down.svg").flex_none().size(12).text_color(t.muted));
    return { open, trigger };
  }

  bindingControl(t, b, down) {
    // plugin.yaml fixes a Drive key's folder; only an inbox key can point elsewhere.
    if (!b.binding.startsWith("inbox.")) return div();
    const id = this.bindingId(b);
    const busy = Boolean(this.inputBusy[id]);
    const pick = `st-bind-pick-${id}`;
    const choice = this.bindingChoice(b);
    const color = { value: null, placeholder: t.muted, warning: t[LEVEL.needs.token] }[choice.tone];
    const { open, trigger } = this.pickerButton(t, pick, busy ? "Changing..." : choice.text, down || busy || b.orphaned, (cx) => this.loadInboxes(b.machine, cx), { color, maxWidth: BINDING_PICKER_WIDTH });
    const known = this.inboxChoices[b.machine];
    const choices = [
      ["new", "A new inbox", (cx) => this.bind(b, null, cx), false],
      ...(known?.inboxes ?? []).map((i) => [this.bareInbox(i.id), i.title, (cx) => this.bind(b, this.bareInbox(i.id), cx), this.bareInbox(i.id) === b.target]),
    ];
    const note = known?.error ? `Couldn't list the inboxes: ${known.error}` : known?.inboxes ? null : "Reading...";
    return div().id(`${pick}-slot`).flex_none().when(down, (el) => el.tooltip("This machine isn't reachable now"))
      .child(Popup.new(`${pick}-popover`, trigger).when(open, (el) => el.content(this.pickerList(t, pick, choices, note))));
  }

  // A key by its plugin.yaml title ("Alerts inbox"), or its key in words for a Drive key, which has no title.
  bindingTitle(b) {
    const [kind, key] = b.binding.split(/\.(.*)/s);
    const name = b.title || key.replace(/[-_]+/g, " ").replace(/^./, (c) => c.toUpperCase());
    return kind === "drive" ? `${name} folder` : `${name} inbox`;
  }

  bindingRow(t, b, down) {
    const id = this.bindingId(b);
    const title = div().id(`st-bind-title-${id}`).tooltip(b.binding).child(this.bindingTitle(b));
    const line = this.bindingText(b);
    const about = v_flex().gap(2)
      .when(line !== null, (el) => el.child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted).child(line)))
      .when(Boolean(b.problem), (el) => el.child(div().id(`st-bind-p-${id}`).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(b.problem)));
    return div().id(`st-bind-row-${id}`).w_full().when(down, (el) => el.opacity(FADE.inactive)).child(this.row(t, title, about, this.bindingControl(t, b, down)));
  }

  bindingsBlock(t, bindings, down) {
    if (!bindings.length) return null;
    return v_flex().id("st-ppage-bindings").w_full()
      .child(this.heading(t, "Inboxes and Drive"))
      .child(div().px(2).pb(8).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("What each of the plugin's inbox and Drive keys points at on this machine."))
      .child(this.card(t, bindings.map((b) => this.bindingRow(t, b, down))));
  }

  loadVersions(row, cx) {
    const key = `${row.machine}/${row.name}`;
    this.versionChoices[key] = { versions: this.versionChoices[key]?.versions ?? null, installed: null, error: null };
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin.versions", { machine: row.machine, plugin: row.name });
      this.versionChoices[key] = answer.ok
        ? { versions: answer.result.versions ?? [], installed: answer.result.installed ?? null, error: null }
        : { versions: [], installed: null, error: answer.error?.message || "The daemon didn't answer." };
      cx.notify();
    });
  }

  pickVersion(row, version, cx) {
    this.picking = null;
    this.handle.focus();
    const known = this.versionChoices[`${row.machine}/${row.name}`];
    if (version === (known?.installed ?? row.version)) return cx.notify();
    this.askInstalled(row, "update", cx, version);
  }

  // The source's tagged versions, newest first; picking one updates or rolls back to it.
  versionPicker(t, row, off) {
    const key = `${row.machine}/${row.name}`;
    const pick = `st-plugin-ver-${key}`;
    const { open, trigger } = this.pickerButton(t, pick, "Version", off, (cx) => this.loadVersions(row, cx));
    const known = this.versionChoices[key];
    const installed = known?.installed ?? row.version;
    const choices = [...(known?.versions ?? [])].reverse().map((v) => [v, v, (cx) => this.pickVersion(row, v, cx), v === installed]);
    const note = known?.error ? `Couldn't list the versions: ${known.error}`
      : !known?.versions ? "Reading..."
      : !known.versions.length ? "Its source has no tagged versions." : null;
    return Popup.new(`${pick}-popover`, trigger).when(open, (el) => el.content(this.pickerList(t, pick, choices, note)));
  }

  // Sources that wait for trust ---------------------------------------------

  listOf(one, many, items) {
    return items.length === 1 ? `${one} ${items[0]}` : `${many} ${items.join(", ")}`;
  }

  // What a waiting install adds, as the daemon words it for trust: counted lines, then what matters for trust with a warning icon.
  trustLines(t, key, adds) {
    const summary = adds.summary ?? {};
    const lines = summary.lines?.length ? summary.lines : ["Adds nothing that runs."];
    const text = (id, s, color) => div().id(id).text_size(TEXT.body).line_height("17px").text_color(color).child(s);
    return [
      ...lines.map((s, i) => text(`${key}-line-${i}`, s, t.muted)),
      ...(summary.risks ?? []).map((s, i) => h_flex().id(`${key}-risk-${i}`).gap(6).items_start()
        .child(svg("icons/ui/alert.svg").flex_none().size(12).mt(2).text_color(t[LEVEL.warning.token]))
        .child(text(`${key}-risk-text-${i}`, s, t.foreground))),
    ];
  }

  // Each workspace's launch command, folded under Details so the card leads with the summary.
  trustDetails(t, key, waiting) {
    const open = Boolean(this.trustOpen[key]);
    const commands = waiting.flatMap((w) => (w.adds?.summary?.commands ?? []).map((c) => ({ ...c, plugin: w.plugin })));
    if (!commands.length) return null;
    const toggle = h_flex().id(`st-src-details-${key}`).mt(4).gap(6).items_center().cursor_pointer()
      .text_size(TEXT.body).text_color(t.dim).hover((s) => s.text_color(t.foreground))
      .child(svg(open ? "icons/ui/chevron-down.svg" : "icons/ui/chevron-right.svg").flex_none().size(12).text_color(t.dim))
      .child(open ? "Hide details" : "Details")
      .on_click((_e, cx) => { this.trustOpen[key] = !open; cx.notify(); });
    const block = v_flex().gap(6).child(toggle);
    if (!open) return block;
    return block.children(commands.map((c, i) => v_flex().id(`st-src-cmd-${key}-${i}`).gap(4)
      .child(div().text_size(TEXT.detail).text_color(t.muted).child(`${waiting.length > 1 ? `${c.plugin}: ` : ""}${c.workspace} runs`))
      .child(div().px(12).py(8).rounded(RADIUS.control).border_1().border_color(t.border).bg(t.code)
        .text_color(t.code_foreground).font_family(mono()).text_size(TEXT.detail).line_height("17px").child(c.command))));
  }

  waitingSources(data) {
    return (data.sources ?? []).filter((s) => !s.trusted && (s.waiting?.length || s.pending?.length));
  }

  sourceAction(s, op, cx) {
    const key = `${s.machine}/${s.key}`;
    if (key in this.installBusy) return;
    this.installBusy[key] = op;
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall(op === "trust" ? "plugin_source.trust" : "plugin_source.untrust", { machine: s.machine, source: s.key });
      await this.refreshPlugins();
      delete this.installBusy[key];
      if (!answer.ok) {
        const message = answer.error?.message || "The daemon refused.";
        notify({ title: op === "trust" ? "Couldn't trust the source" : "Couldn't dismiss the request", body: `${/[.!?]$/.test(message) ? message : `${message}.`} Nothing changed.`, level: "needs" });
      } else {
        for (const f of answer.result?.failed ?? []) notify({ title: `Couldn't install ${f.plugin}`, body: `${f.error}. It still waits; trust the source again to retry.`, level: "needs" });
      }
      cx.notify();
    });
  }

  waitingRow(t, s, down) {
    const key = `${s.machine}/${s.key}`;
    const busy = this.installBusy[key];
    const waiting = s.waiting?.length ? s.waiting : (s.pending ?? []).map((plugin) => ({ plugin, adds: {} }));
    const title = this.needTitle(t, t[LEVEL.needs.token], s.name || s.source, `st-src-m-${key}`, s.machine);
    const several = waiting.length > 1;
    const details = this.trustDetails(t, key, waiting);
    const off = down || Boolean(busy);
    const control = h_flex().flex_none().gap(8).items_center()
      .when(down, (el) => el.tooltip("This machine isn't reachable now"))
      .child(this.button(t, `st-src-dismiss-${key}`, "Dismiss", (_e, cx) => this.sourceAction(s, "untrust", cx), off))
      .child(this.button(t, `st-src-trust-${key}`, busy === "trust" ? "Installing..." : "Trust and install", (_e, cx) => this.sourceAction(s, "trust", cx), off, true));
    // One column: the title and its buttons share the top line, and what the plugin adds runs the card's full width under them, so
    // the summary never wraps in a narrow column beside the buttons (Hayden, t-g8hj4swm) and opening Details only grows the card down.
    const head = h_flex().w_full().gap(SETTING.gap).items_center()
      .child(v_flex().flex_grow(1).min_w(0).gap(2)
        .child(div().text_size(TEXT.field).text_color(t.foreground).child(title))
        .child(div().id(`st-src-from-${key}`).text_size(TEXT.body).line_height("17px").text_color(t.dim).font_family(mono()).tooltip(s.source).child(s.key)))
      .child(control);
    const adds = waiting.map((w, i) => v_flex().gap(4).when(several && i > 0, (el) => el.mt(6))
      .when(several, (el) => el.child(div().text_size(TEXT.detail).font_weight(600).text_color(t.muted).child(w.plugin)))
      .children(this.trustLines(t, `st-src-adds-${key}-${i}`, w.adds ?? {}))
      .when(Boolean(w.adds?.requires?.length), (el) => el.child(div().id(`st-src-needs-${key}-${i}`).text_size(TEXT.body).line_height("17px").text_color(t.muted).child(`${w.plugin} needs ${this.listOf("plugin", "plugins", w.adds.requires)}.`))));
    return v_flex().id(`st-src-row-${key}`).w_full().px(SETTING.padX).py(SETTING.padY).gap(10)
      .when(down, (el) => el.opacity(FADE.inactive))
      .child(head)
      .child(v_flex().w_full().gap(4).children(adds).when(Boolean(details), (el) => el.child(details)));
  }

  // Where a plugin is on and off, in words: "On this computer and box. Off on work-mac."
  pluginWhere(rows, down) {
    const on = rows.filter((r) => r.enabled).map((r) => this.machineInText(r.machine));
    const off = rows.filter((r) => !r.enabled).map((r) => this.machineInText(r.machine));
    const unreachable = rows.filter((r) => down.has(r.machine)).map((r) => this.machineInText(r.machine));
    return [
      on.length ? `On ${on.join(", ")}.` : "Off everywhere.",
      on.length && off.length ? `Off on ${off.join(", ")}.` : null,
      unreachable.length ? `Can't reach ${unreachable.join(", ")}.` : null,
    ].filter(Boolean).join(" ");
  }

  // The name people read: the daemon's title for the id (this machine's row first), else the id itself.
  pluginLabel(id, data = this.pluginData) {
    const rows = this.pluginRowsOf(data, id);
    return (rows.find((r) => r.machine === "local" && r.title) ?? rows.find((r) => r.title))?.title ?? id;
  }

  // Another plugin on any machine reads the same, so both rows add their id.
  pluginLabelShared(id) {
    const label = this.pluginLabel(id).toLowerCase();
    const ids = new Set((this.pluginData?.plugins ?? []).map((p) => p.name));
    return [...ids].some((other) => other !== id && this.pluginLabel(other).toLowerCase() === label);
  }

  // A plugin's name in a row: its title, then its id in dim mono when another plugin has the same title.
  pluginName(t, id) {
    const label = this.pluginLabel(id);
    if (!this.pluginLabelShared(id)) return label;
    // The title is what people look for, so a narrow row cuts the id first.
    return h_flex().min_w(0).gap(6).items_center()
      .child(div().flex_none().child(label))
      .child(div().min_w(0).truncate().font_family(mono()).text_size(TEXT.body).text_color(t.dim).child(id));
  }

  // The nav row's tooltip: the whole label, with the id when the title hides it.
  pluginTip(id) {
    const label = this.pluginLabel(id);
    return label === id ? label : `${label} (${id})`;
  }

  dot(t, color, hollow = false) {
    return div().size(8).flex_none().rounded_full().when(hollow, (el) => el.border_1().border_color(color)).when(!hollow, (el) => el.bg(color));
  }

  // A Needs-you row's title: its dot, its name and the machine it is about.
  needTitle(t, color, name, chipId, machine) {
    return h_flex().gap(8).items_center().flex_wrap()
      .child(this.dot(t, color))
      .child(name)
      .child(Chip.new(chipId, { label: this.machineLabel(machine) }));
  }

  // What waits for the person on any machine, most urgent first: problems, sources to trust, then plugins and jobs that
  // arrived by sync and stay off until someone says yes.
  needs(data) {
    return [
      ...data.plugins.filter((r) => r.problems.length).map((row) => ({ kind: "problem", row })),
      ...data.collections.filter((c) => c.problems.length).map((collection) => ({ kind: "collection", collection })),
      ...this.waitingSources(data).map((source) => ({ kind: "source", source })),
      ...data.plugins.filter((r) => r.new && !r.enabled && !r.problems.length).map((row) => ({ kind: "plugin", row })),
      ...data.jobs.filter((j) => j.new && !j.on).map((job) => ({ kind: "job", job })),
    ];
  }

  openPluginOn(id, machine, cx, anchor = null) {
    this.pluginMachine[id] = machine;
    this.open(`plugin:${id}`, cx);
    if (anchor) this.reveal = { id, anchor };
  }

  needRow(t, need, down) {
    const line = (id, text, color = t.muted) => div().id(id).text_size(TEXT.body).line_height("17px").text_color(color).child(text);
    if (need.kind === "source") return this.waitingRow(t, need.source, down.has(need.source.machine));
    if (need.kind === "collection") {
      const c = need.collection;
      const key = `${c.machine}/${c.name}`;
      return div().id(`st-need-c-${key}`).w_full().child(this.row(t,
        this.needTitle(t, t[LEVEL.error.token], `Collection ${c.name || "Other"}`, `st-need-c-m-${key}`, c.machine),
        v_flex().gap(2).children(c.problems.map((p, i) => line(`st-need-c-p-${key}-${i}`, p.message))), div()));
    }
    if (need.kind === "job") {
      const j = need.job;
      const key = `${j.machine}/${j.job}`;
      const kind = j.kind === "workflow" ? "workflow" : "schedule";
      const about = j.plugin ? `New ${kind} in ${this.pluginLabel(j.plugin)}: off until you turn it on.` : `New ${kind}: off until you turn it on.`;
      return div().id(`st-need-j-${key}`).w_full().when(down.has(j.machine), (el) => el.opacity(FADE.inactive)).child(this.row(t,
        this.needTitle(t, t[LEVEL.needs.token], j.title || j.job, `st-need-j-m-${key}`, j.machine),
        line(`st-need-j-about-${key}`, about).tooltip(this.jobReason(j)),
        this.jobSwitch(t, { job: j.job, rows: [j] }, j.machine, down, "st-need-job")));
    }
    const r = need.row;
    const key = `${r.machine}/${r.name}`;
    if (need.kind === "plugin") {
      return div().id(`st-need-n-${key}`).w_full().when(down.has(r.machine), (el) => el.opacity(FADE.inactive)).child(this.row(t,
        this.needTitle(t, t[LEVEL.needs.token], this.pluginName(t, r.name), `st-need-n-m-${key}`, r.machine),
        line(`st-need-n-about-${key}`, `New on ${this.machineInText(r.machine)}: off until you turn it on.`),
        this.pluginSwitch(t, r, down.has(r.machine))));
    }
    const first = r.problems[0];
    const more = r.problems.length - 1;
    return div().id(`st-need-p-${key}`).w_full().child(this.row(t,
      this.needTitle(t, t[LEVEL.error.token], this.pluginName(t, r.name), `st-need-p-m-${key}`, r.machine),
      v_flex().gap(2)
        .child(line(`st-need-p-about-${key}`, first.piece ? `${first.piece}: ${first.message}` : first.message))
        .when(more > 0, (el) => el.child(line(`st-need-p-more-${key}`, more === 1 ? "1 more problem" : `${more} more problems`, t.dim))),
      this.button(t, `st-need-open-${key}`, "Open", (_e, cx) => this.openPluginOn(r.name, r.machine, cx, first.section))));
  }

  needsBlock(t, data, down) {
    const needs = this.needs(data);
    return v_flex().id("st-pblock-needs").w_full()
      .child(this.heading(t, "Needs you", needs.length || undefined))
      .child(div().px(2).pb(8).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("Problems and things that wait for a yes, on every machine."))
      // It stays when empty, so the sections under it don't move when the last one goes.
      .child(needs.length ? this.card(t, needs.map((n) => this.needRow(t, n, down)))
        : this.card(t, [div().id("st-needs-none").w_full().px(SETTING.padX).py(SETTING.padY).text_size(TEXT.body).text_color(t.dim).child("Nothing needs you.")]));
  }

  // One dot per machine, in the band's columns: on, off (a ring), a problem; a machine without the plugin keeps its column empty.
  machineDots(t, entry, machines, down) {
    return h_flex().id(`st-plugin-dots-${entry.id}`).flex_none().items_center().tooltip(this.pluginWhere(entry.rows, down))
      .children(machines.map((m) => {
        const row = entry.rows.find((r) => r.machine === m);
        const cell = h_flex().id(`st-plugin-dot-${m}-${entry.id}`).w(DOT_COLUMN).flex_none().justify_center();
        if (!row) return cell;
        const color = row.problems.length ? t[LEVEL.error.token] : row.enabled ? t[LEVEL.success.token] : t.dim;
        return cell.when(down.has(m), (el) => el.opacity(FADE.inactive)).child(this.dot(t, color, !row.problems.length && !row.enabled));
      }));
  }

  // One row per plugin, not per machine; its page holds the switch, inputs, bindings and jobs.
  pluginLink(t, entry, machines, down) {
    const first = entry.rows.find((r) => r.machine === "local") ?? entry.rows[0];
    const about = [first.description, first.version].filter(Boolean).join(" · ");
    const behind = entry.rows.filter((r) => r.installed?.update);
    const update = behind.length === 0 ? null
      : Chip.new(`st-plugin-avail-${entry.id}`, { label: this.updateText(behind[0].installed.update), tone: "accent" });
    const where = machines.length > 1 && behind.length ? `On ${behind.map((r) => this.machineInText(r.machine)).join(", ")}` : null;
    return div().id(`st-plugin-open-${entry.id}`).w_full().cursor_pointer().hover((st) => st.bg(t.row_step))
      .on_click((_e, cx) => this.open(`plugin:${entry.id}`, cx))
      .child(this.row(t, this.pluginName(t, entry.id), about || null, h_flex().items_center().gap(8)
        .when(update !== null, (el) => el.child(div().id(`st-plugin-avail-slot-${entry.id}`).flex_none().when(Boolean(where), (d) => d.tooltip(where)).child(update)))
        .child(this.machineDots(t, entry, machines, down))
        .child(svg("icons/ui/chevron-right.svg").size(14).text_color(t.dim))));
  }

  // A group's band in the Installed card; the first one names the machines over the dot columns.
  installedBand(t, id, label, machines) {
    return h_flex().id(id).w_full().px(SETTING.padX).py(8).gap(SETTING.gap).items_center().bg(t.row_step)
      .child(div().flex_1().min_w(0).truncate().text_size(TEXT.body).font_semibold().text_color(t.muted).child(label))
      .when(machines.length > 0, (el) => el.child(h_flex().flex_none().pr(18)
        .children(machines.map((m) => h_flex().w(DOT_COLUMN).flex_none().justify_center()
          .child(div().truncate().text_size(TEXT.caption).text_color(t.dim).child(m === "local" ? "local" : m))))));
  }

  installedBlock(t, data, down) {
    const { named, builtIn, installed } = this.pluginGroups(data);
    const machines = data.machines.map((m) => m.name);
    const groups = [
      ...named.map((g) => ({ id: `st-pband-${g.name}`, label: g.collections.some((c) => c.own) ? `Yours · ${g.name || "Other"}` : `Collection · ${g.name || "Other"}`, plugins: g.plugins })),
      ...(installed.length ? [{ id: "st-pband-installed", label: "Installed", plugins: installed }] : []),
      ...(builtIn.length ? [{ id: "st-pband-built-in", label: "Built-in", plugins: builtIn }] : []),
    ];
    const rows = groups.flatMap((g, i) => [
      this.installedBand(t, g.id, g.label, i === 0 && machines.length > 1 ? machines : []),
      ...(g.plugins.length ? g.plugins.map((e) => this.pluginLink(t, e, machines, down))
        : [div().id(`${g.id}-empty`).w_full().px(SETTING.padX).py(SETTING.padY).text_size(TEXT.body).text_color(t.dim).child("No plugins in this collection.")]),
    ]);
    const anyInstalled = installed.length > 0;
    const check = this.button(t, "st-pinst-check", this.updatesChecking ? "Checking..." : "Check for updates", (_e, cx) => this.checkUpdates(data, cx), this.updatesChecking || !anyInstalled);
    return v_flex().id("st-pblock-installed").w_full()
      .child(h_flex().w_full().items_center().justify_between()
        .child(this.heading(t, "Installed"))
        .child(div().id("st-pinst-check-slot").pb(8).when(!anyInstalled, (el) => el.tooltip("No installed plugins to check. Collections change by their own folders.")).child(check)))
      .child(div().px(2).pb(8).text_size(TEXT.body).line_height("17px").text_color(t.muted)
        .child(machines.length > 1 ? "One row per plugin. The dots are machines: on, off (a ring) and a problem." : "One row per plugin; each opens its page."))
      .child(rows.length ? this.card(t, rows) : div().px(2).text_size(TEXT.body).text_color(t.dim).child("No plugins yet."));
  }

  // Every job, a plugin's under its name and the ones of no plugin last, with a switch per machine.
  jobsBlock(t, data, down) {
    const jobs = this.jobGroups(data.jobs);
    const machines = data.machines.map((m) => m.name);
    const ids = [...jobs.keys()].filter((id) => id !== null).sort((a, b) => this.pluginLabel(a).localeCompare(this.pluginLabel(b), undefined, { sensitivity: "base" }) || a.localeCompare(b));
    const tables = [...ids, ...(jobs.has(null) ? [null] : [])].map((id) => v_flex().id(`st-pjobs-group-${id ?? "none"}`).w_full().gap(6)
      .child(div().px(2).text_size(TEXT.body).font_semibold().text_color(t.muted).child(id === null ? "No plugin" : this.pluginName(t, id)))
      .child(this.jobsTable(t, `st-pjobs-${id ?? "none"}`, jobs.get(id), machines, down)));
    return v_flex().id("st-pblock-jobs").w_full()
      .child(this.heading(t, "Jobs by machine"))
      .child(div().px(2).pb(8).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("What runs where. A job runs on each machine whose switch is on."))
      .child(tables.length ? v_flex().w_full().gap(14).children(tables) : div().px(2).text_size(TEXT.body).text_color(t.dim).child("No jobs."));
  }

  // Collections and install sources, one row per name across machines.
  sourcesBlock(t, data) {
    const down = this.downMachines(data);
    const named = data.machines.length > 1;
    const where = (rows) => named ? `On ${rows.map((r) => this.machineInText(r.machine)).join(", ")}.` : null;
    const collections = new Map();
    for (const c of data.collections) collections.set(c.name, [...(collections.get(c.name) ?? []), c]);
    const sources = new Map();
    for (const s of data.sources ?? []) if (s.trusted || !(s.waiting?.length || s.pending?.length)) sources.set(s.key, [...(sources.get(s.key) ?? []), s]);
    const line = (text, mono_ = false) => div().text_size(TEXT.body).line_height("17px").text_color(mono_ ? t.dim : t.muted).when(mono_, (el) => el.font_family(mono())).child(text);
    const rows = [
      ...[...collections].map(([name, list]) => {
        const local = list.find((c) => c.machine === "local") ?? list[0];
        const title = h_flex().gap(8).items_center().flex_wrap().child(`Collection ${name || "Other"}`)
          .when(list.some((c) => c.own), (el) => el.child(Chip.new(`st-psrc-own-${name}`, { label: "Yours" })));
        return div().id(`st-psrc-c-${name}`).w_full().child(this.row(t, title, v_flex().gap(2).child(line(local.path, true)).when(named, (el) => el.child(line(where(list)))), div()));
      }),
      ...[...sources].map(([key, list]) => {
        const trusted = list.filter((s) => s.trusted).map((s) => this.machineInText(s.machine));
        const installedFrom = [...new Set(list.flatMap((s) => s.installed ?? []))];
        const behind = (data.plugins ?? []).filter((p) => p.installed?.update && list.some((s) => s.machine === p.machine && s.source === p.installed.source))
          .map((p) => `${p.name} ${this.updateText(p.installed.update).replace(/ available$/, "")}${named ? ` on ${this.machineInText(p.machine)}` : ""}`);
        const about = v_flex().gap(2).child(line(list[0].source, true))
          .child(line(trusted.length ? `Trusted on ${trusted.join(", ")}.` : "Not trusted on any machine."))
          .when(installedFrom.length > 0, (el) => el.child(line(`Installed from it: ${installedFrom.join(", ")}.`)))
          .when(behind.length > 0, (el) => el.child(div().id(`st-psrc-avail-${key}`).text_size(TEXT.body).line_height("17px").text_color(t.foreground).child(`Updates available: ${behind.join(", ")}.`)));
        const browse = this.button(t, `st-psrc-browse-${key}`, "Browse", (_e, cx) => this.openBrowse(list[0].machine, list[0].source, cx));
        return div().id(`st-psrc-s-${key}`).w_full().child(this.row(t, list[0].name || list[0].source, about, browse));
      }),
    ];
    return v_flex().id("st-pblock-sources").w_full()
      .child(h_flex().w_full().items_center().justify_between()
        .child(this.heading(t, "Sources"))
        .child(h_flex().pb(8).gap(6)
          .child(this.button(t, "st-psrc-add", "Add collection...", (_e, cx) => this.openCollectionAdd(cx), Boolean(this.collectionAdd)))
          .child(this.button(t, "st-psrc-browse", "Browse sources", (_e, cx) => this.openBrowse(null, null, cx)))))
      .when(Boolean(this.collectionAdd), (el) => el.child(this.collectionAddForm(t, data, down)))
      .child(rows.length ? this.card(t, rows) : div().px(2).text_size(TEXT.body).text_color(t.dim).child("No collections yet. The daemon makes a default one when it starts."))
      .child(this.caption(t, "A collection is a folder of plugins with a ktrlr-plugins.yaml. Browse sources reads what a source offers and installs from it."));
  }

  openCollectionAdd(cx) {
    this.collectionAdd = { machine: "local", busy: false, error: null };
    this.collectionField.set_value("");
    this.collectionField.focus();
    cx.notify();
  }

  closeCollectionAdd() {
    this.collectionAdd = null;
    this.collectionFocused = false;
    this.handle.focus();
  }

  pickCollectionMachine(machine, cx) {
    this.collectionAdd = { ...this.collectionAdd, machine, error: null };
    this.picking = null;
    this.collectionField.focus();
    cx.notify();
  }

  // The system's folder picker shows this computer's folders, so it fills the field only for the local machine.
  chooseCollectionFolder(cx) {
    cx.spawn(async (cx) => {
      const folder = await pickFolder({ prompt: "Add" });
      if (!folder || !this.collectionAdd) return;
      this.collectionField.set_value(folder);
      this.collectionAdd = { ...this.collectionAdd, error: null };
      cx.notify();
    });
  }

  // plugin_collection.add checks the path on the chosen machine; its refusal stays in the form with what was typed.
  addCollection(cx) {
    const form = this.collectionAdd;
    const path = this.collectionField.value().trim();
    if (!form || form.busy || !path) return;
    this.collectionAdd = { ...form, busy: true, error: null };
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin_collection.add", { machine: form.machine, path });
      if (!this.collectionAdd) return;
      if (answer.ok) {
        this.closeCollectionAdd();
        this.loadPlugins(cx);
      } else {
        const { message = "The daemon refused.", hint = "" } = answer.error ?? {};
        this.collectionAdd = { ...this.collectionAdd, busy: false, error: [message, hint].filter(Boolean).join(" ") };
      }
      cx.notify();
    });
  }

  collectionAddForm(t, data, down) {
    const form = this.collectionAdd;
    if (!form) return null;
    const { machine, busy, error } = form;
    const isDown = down.has(machine);
    const typed = this.collectionField.value().trim().length > 0;
    const pick = "st-pcoll-machine";
    const label = `On ${this.machineInText(machine)}`;
    const machinePicker = data.machines.length < 2 ? null : (() => {
      const { open, trigger } = this.pickerButton(t, pick, label, busy);
      const choices = data.machines.map((m) => [m.name, down.has(m.name) ? `${this.machineLabel(m.name)} · unreachable` : this.machineLabel(m.name), (cx) => this.pickCollectionMachine(m.name, cx), m.name === machine]);
      return Popup.new(`${pick}-popover`, trigger).when(open, (el) => el.content(this.pickerList(t, pick, choices, null)));
    })();
    const here = machine === "local";
    const choose = div().id("st-pcoll-choose-slot").flex_none()
      .when(!here, (el) => el.tooltip(`The folder picker shows this computer's folders. Type a path on ${this.machineInText(machine)}.`))
      .child(this.button(t, "st-pcoll-choose", "Choose...", (_e, cx) => this.chooseCollectionFolder(cx), busy || !here));
    const field = h_flex().w_full().gap(6).items_center()
      .child(Input.new(this.collectionField).flex_1().min_w(0).h(32).px(10).rounded(RADIUS.control).border_1().border_color(this.collectionFocused ? t.accent : t.input).bg(t.background).text_size(TEXT.field).text_color(t.foreground))
      .child(choose);
    const actions = h_flex().w_full().gap(6).justify_end()
      .child(this.button(t, "st-pcoll-cancel", "Cancel", (_e, cx) => { this.closeCollectionAdd(); cx.notify(); }, busy))
      .child(this.button(t, "st-pcoll-add", busy ? "Adding..." : "Add collection", (_e, cx) => this.addCollection(cx), busy || !typed || isDown, true));
    return v_flex().id("st-pcoll-form").w_full().gap(8).p(SETTING.padX).rounded(RADIUS.lg).border_1().border_color(t.border).mb(8)
      .child(h_flex().w_full().gap(8).items_center()
        .child(div().flex_1().min_w(0).text_size(TEXT.body).line_height("17px").text_color(t.muted)
          .child("A folder that holds a ktrlr-plugins.yaml. The machine loads the plugins it lists. A path with ~ starts at that machine's home."))
        .when(machinePicker !== null, (el) => el.child(machinePicker)))
      .child(field)
      .when(Boolean(error), (el) => el.child(div().id("st-pcoll-error").text_size(TEXT.body).line_height("17px").text_color(t.danger).child(error)))
      .child(actions);
  }

  // One line under the page for the machines that didn't answer, the errors on hover (the Drive strip's rule).
  unreachableStrip(t, id, data) {
    const lines = data.machines.filter((m) => m.state !== "connected").map((m) => ({ name: m.name, error: m.error || "Not connected." }));
    if (!lines.length) return null;
    return div().id(id).px(2).text_size(TEXT.body).text_color(t.dim).opacity(FADE.inactive)
      .tooltip(lines.map((l) => `Couldn't connect to ${l.name}: ${l.error}`).join("\n"))
      .child(lines.length === 1 ? `Couldn't connect to ${lines[0].name}` : `${lines.length} machines unreachable`);
  }

  pluginsSection(t, cx) {
    this.keepPluginsFresh(cx);
    const data = this.pluginData;
    if (!data) return div().px(2).text_size(TEXT.body).text_color(t.dim).child("Reading...");
    const down = this.downMachines(data);
    return v_flex().w_full().gap(GROUP_GAP)
      .child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.muted)
        .child("What each machine loads, what needs you, and what runs where. Each plugin has its own page with its switch, inputs, inboxes and jobs."))
      .child(this.needsBlock(t, data, down))
      .child(this.installedBlock(t, data, down))
      .child(this.jobsBlock(t, data, down))
      .child(this.sourcesBlock(t, data))
      .when(Boolean(data.error), (el) => el.child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(data.error)))
      .children([this.unreachableStrip(t, "st-plugins-down", data)].filter(Boolean));
  }

  // Browse sources -------------------------------------------------------------

  openBrowse(machine, source, cx) {
    this.browseMachine = machine;
    this.open(BROWSE, cx);
    if (source) this.readCatalog(source, cx);
  }

  // The machine Browse installs on: the one picked while it answers, else this computer, else the first that answers.
  browseOn(data) {
    const up = data.machines.filter((m) => m.state === "connected").map((m) => m.name);
    if (this.browseMachine && data.machines.some((m) => m.name === this.browseMachine)) return this.browseMachine;
    return up.includes("local") || !up.length ? "local" : up[0];
  }

  catalogKey(machine, source, ref) {
    return ref ? `${machine}\n${source}#${ref}` : `${machine}\n${source}`;
  }

  // The branch, tag or commit typed beside the source; empty reads the default branch.
  browseRefText() {
    return String(this.browseRef?.value() ?? "").trim();
  }

  // Reads a source's index on the machine Browse installs on; the last good list stays while a new read runs.
  readCatalog(source, cx) {
    const text = String(source ?? "").trim();
    if (!text) return;
    const machine = this.browseOn(this.pluginData ?? { machines: [] });
    const ref = this.browseRefText();
    this.browseSource = text;
    this.browseReadRef = ref;
    this.catalogConfirm = null;
    if (this.browseField.value() !== text) this.browseField.set_value(text);
    const key = this.catalogKey(machine, text, ref);
    this.catalogs[key] = { ...this.catalogs[key], loading: true, error: null };
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin.catalog", ref ? { machine, source: text, ref } : { machine, source: text });
      this.catalogs[key] = answer.ok
        ? { catalog: answer.result, loading: false, error: null }
        : { ...this.catalogs[key], loading: false, error: answer.error?.message || "The daemon didn't answer." };
      cx.notify();
    });
  }

  pickBrowseMachine(machine, cx) {
    this.browseMachine = machine;
    this.picking = null;
    this.handle.focus();
    if (this.browseSource) this.readCatalog(this.browseSource, cx);
    cx.notify();
  }

  // Installs one plugin of the catalog at the ref it was read at. From a source the machine doesn't trust, Install first asks on the
  // row (catalogConfirm), since the plugin's workflows, schedules and commands run code; the answer installs and trusts in one go.
  // An install that still waits (an agent's, or a trust that failed) shows under "Waiting for trust".
  installFromCatalog(machine, catalog, entry, cx, trust = false) {
    const key = `install:${machine}/${catalog.source}/${entry.name}`;
    if (key in this.installBusy) return;
    this.installBusy[key] = "install";
    this.catalogConfirm = null;
    cx.notify();
    const shout = (title, error) => {
      const { message = "The daemon refused.", hint = "" } = error ?? {};
      notify({ title, body: [message, hint].filter(Boolean).map((line) => (/[.!?]$/.test(line) ? line : `${line}.`)).join(" "), level: "needs" });
    };
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin.install", { machine, spec: entry.spec || `${entry.name}@${catalog.source}` });
      const asked = answer.ok ? answer.result?.needs_trust : null;
      if (!answer.ok) shout(`Couldn't install ${entry.title || entry.name}`, answer.error);
      else if (asked && trust) {
        const trusted = await daemonCall("plugin_source.trust", { machine, source: asked.source_key });
        if (!trusted.ok) shout("Couldn't trust the source", trusted.error);
        for (const f of trusted.result?.failed ?? []) notify({ title: `Couldn't install ${f.plugin}`, body: `${f.error}. It still waits; trust the source again to retry.`, level: "needs" });
      }
      delete this.installBusy[key];
      this.loadPlugins(cx);
      this.readCatalog(catalog.source, cx);
    });
  }

  askCatalogInstall(key, cx) {
    this.catalogConfirm = key;
    cx.notify();
  }

  browseMachinePicker(t, data, machine, down) {
    const label = `Install on ${this.machineInText(machine)}`;
    if (data.machines.length < 2) return div().id("st-browse-machine").flex_none().text_size(TEXT.body).text_color(t.dim).child(label);
    const pick = "st-browse-machine";
    const { open, trigger } = this.pickerButton(t, pick, label, false);
    const choices = data.machines.map((m) => [m.name, down.has(m.name) ? `${this.machineLabel(m.name)} · unreachable` : this.machineLabel(m.name), (cx) => this.pickBrowseMachine(m.name, cx), m.name === machine]);
    return Popup.new(`${pick}-popover`, trigger).when(open, (el) => el.content(this.pickerList(t, pick, choices, null)));
  }

  // The source field, with the sources the machine knows as one-click picks.
  browseSourceBlock(t, data, machine, down) {
    const known = (data.sources ?? []).filter((s) => s.machine === machine);
    const field = h_flex().w_full().gap(6).items_center()
      .child(Input.new(this.browseField).flex_1().min_w(0).h(32).px(10).rounded(RADIUS.control).border_1().border_color(this.browseFocused ? t.accent : t.input).bg(t.background).text_size(TEXT.field).text_color(t.foreground))
      .child(div().id("st-browse-ref").w(170).flex_none().tooltip("Read a branch, tag or commit instead of the default branch. Updates follow it.")
        .child(Input.new(this.browseRef).w_full().h(32).px(10).rounded(RADIUS.control).border_1().border_color(this.browseRefFocused ? t.accent : t.input).bg(t.background).text_size(TEXT.field).text_color(t.foreground)))
      .child(this.button(t, "st-browse-read", "Read", (_e, cx) => this.readCatalog(this.browseField.value(), cx), down.has(machine), true));
    return v_flex().id("st-browse-source").w_full().gap(8)
      .child(this.heading(t, "Source"))
      .child(div().w_full().px(2).child(field))
      .when(known.length > 0, (el) => el.child(h_flex().w_full().px(2).gap(6).flex_wrap()
        .children(known.map((s) => this.button(t, `st-browse-known-${s.key}`, s.name || s.source, (_e, cx) => this.readCatalog(s.source, cx), down.has(machine))))));
  }

  // One plugin the source offers: installed (open its page), waiting for trust, not installable (why), or Install.
  catalogRow(t, machine, catalog, entry, waiting, down) {
    const key = `${machine}/${catalog.source}/${entry.name}`;
    const busy = `install:${key}` in this.installBusy;
    const title = h_flex().gap(8).items_center().flex_wrap()
      .child(entry.title || entry.name)
      .when(Boolean(entry.title) && entry.title !== entry.name, (el) => el.child(div().font_family(mono()).text_size(TEXT.body).text_color(t.dim).child(entry.name)))
      .when(Boolean(entry.version), (el) => el.child(Chip.new(`st-cat-ver-${key}`, { label: entry.version })));
    const asking = this.catalogConfirm === key;
    const about = v_flex().gap(2)
      .when(Boolean(entry.description), (el) => el.child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted).child(entry.description)))
      .when(Boolean(entry.adds), (el) => el.children(this.trustLines(t, `st-cat-adds-${key}`, entry.adds)))
      .when(Boolean(entry.adds?.requires?.length), (el) => el.child(div().id(`st-cat-needs-${key}`).text_size(TEXT.body).line_height("17px").text_color(t.muted).child(`Needs ${this.listOf("plugin", "plugins", entry.adds.requires)}.`)))
      .when(Boolean(entry.adds?.summary?.commands?.length), (el) => el.child(this.trustDetails(t, `cat-${key}`, [{ plugin: entry.name, adds: entry.adds }])))
      .when(Boolean(entry.problem), (el) => el.child(div().id(`st-cat-p-${key}`).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(entry.problem)))
      .when(asking, (el) => el.child(div().id(`st-cat-ask-${key}`).text_size(TEXT.body).line_height("17px").text_color(t.foreground)
        .child(`Installing trusts ${catalog.source} on ${this.machineInText(machine)}, so its plugins install there without asking again. ${entry.title || entry.name} switches on at once, and its workflows, schedules and commands can run code.`)));
    const control = entry.installed
      ? this.button(t, `st-cat-open-${key}`, "Open", (_e, cx) => this.openPluginOn(entry.installed, machine, cx))
      : waiting ? div().id(`st-cat-wait-${key}`).flex_none().text_size(TEXT.body).text_color(t[LEVEL.needs.token]).child("Waiting for trust")
      : entry.problem ? div()
      : asking ? h_flex().flex_none().gap(8).items_center()
        .child(this.button(t, `st-cat-cancel-${key}`, "Cancel", (_e, cx) => { this.catalogConfirm = null; cx.notify(); }, busy))
        .child(this.button(t, `st-cat-trust-${key}`, busy ? "Installing..." : "Trust and install", (_e, cx) => this.installFromCatalog(machine, catalog, entry, cx, true), busy || down.has(machine), true))
      : this.button(t, `st-cat-install-${key}`, busy ? "Installing..." : "Install",
        (_e, cx) => (catalog.trusted ? this.installFromCatalog(machine, catalog, entry, cx) : this.askCatalogInstall(key, cx)), busy || down.has(machine), true);
    return div().id(`st-cat-row-${key}`).w_full().child(this.row(t, title, about, control));
  }

  catalogBlock(t, data, machine, down) {
    if (!this.browseSource) return null;
    const read = this.catalogs[this.catalogKey(machine, this.browseSource, this.browseReadRef)] ?? { loading: true };
    const catalog = read.catalog;
    const block = v_flex().id("st-browse-catalog").w_full();
    if (!catalog) {
      return block.child(this.heading(t, "Plugins"))
        .child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(read.error ? t.danger : t.dim).child(read.error ? `Couldn't read the source: ${read.error}` : "Reading..."));
    }
    const pending = new Set((data.sources ?? []).filter((s) => s.machine === machine && !s.trusted).flatMap((s) => s.pending ?? []));
    const trust = catalog.trusted ? `Trusted on ${this.machineInText(machine)}.` : `Not trusted on ${this.machineInText(machine)} yet: Install asks you to trust the source first.`;
    return block
      .child(h_flex().w_full().gap(8).items_center()
        .child(this.heading(t, catalog.name || catalog.source, catalog.plugins.length))
        .child(div().pb(8).child(Chip.new("st-browse-trust", { label: catalog.trusted ? "Trusted" : "Not trusted", tone: catalog.trusted ? "success" : "neutral" })))
        .when(catalog.kind === "plugin", (el) => el.child(div().pb(8).child(Chip.new("st-browse-kind", { label: "One plugin" })))))
      .child(div().px(2).pb(2).text_size(TEXT.body).line_height("17px").text_color(t.dim).font_family(mono())
        .child(`${catalog.source}${catalog.ref ? `#${catalog.ref}` : ""}${catalog.commit ? ` @ ${catalog.commit.slice(0, 12)}` : ""}`))
      .child(div().px(2).pb(8).text_size(TEXT.body).line_height("17px").text_color(t.muted).child(trust))
      .child(catalog.plugins.length
        ? this.card(t, catalog.plugins.map((entry) => this.catalogRow(t, machine, catalog, entry, pending.has(entry.name), down)))
        : div().px(2).text_size(TEXT.body).text_color(t.dim).child("The source's index lists no plugins."))
      .when(Boolean(read.error), (el) => el.child(this.caption(t, `Couldn't read it again: ${read.error}`)))
      .when(Boolean(read.loading), (el) => el.child(this.caption(t, "Reading...")));
  }

  browsePage(t, cx) {
    this.keepPluginsFresh(cx);
    const data = this.pluginData;
    if (!data) return [div().px(2).text_size(TEXT.body).text_color(t.dim).child("Reading...")];
    const down = this.downMachines(data);
    const machine = this.browseOn(data);
    const waiting = this.waitingSources(data).filter((s) => s.machine === machine);
    const crumb = h_flex().gap(6).items_center().text_size(TEXT.body).text_color(t.dim)
      .child(div().id("st-browse-back").cursor_pointer().text_color(t.muted).hover((st) => st.text_color(t.foreground))
        .on_click((_e, cx) => this.open("plugins", cx)).child("All plugins"))
      .child("/")
      .child("Browse sources");
    const header = v_flex().id("st-browse-header").w_full().gap(8)
      .child(crumb)
      .child(h_flex().w_full().gap(12).items_center().justify_between()
        .child(div().text_size(TEXT.heading).font_semibold().text_color(t.foreground).child("Browse sources"))
        .child(this.browseMachinePicker(t, data, machine, down)))
      .child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted)
        .child("Paste a git URL (https or ssh) or pick a source to see what it offers: a repo that is one plugin, or a collection. Each plugin lists what it adds before you install it, and a source the machine doesn't trust asks first."));
    return [
      header,
      this.browseSourceBlock(t, data, machine, down),
      waiting.length ? v_flex().id("st-browse-waiting").w_full().child(this.heading(t, "Waiting for trust")).child(this.card(t, waiting.map((s) => this.waitingRow(t, s, down.has(machine))))) : null,
      this.catalogBlock(t, data, machine, down),
      this.unreachableStrip(t, "st-browse-down", data),
    ].filter(Boolean);
  }

  // A plugin's page ------------------------------------------------------------

  // The machine a plugin's page shows: the one picked, else the first with a problem on it, else this computer, else the first.
  pageMachine(id, rows) {
    const picked = this.pluginMachine[id];
    if (rows.some((r) => r.machine === picked)) return picked;
    return (rows.find((r) => r.problems.length) ?? rows.find((r) => r.machine === "local") ?? rows[0]).machine;
  }

  pickPluginMachine(id, machine, cx) {
    this.pluginMachine[id] = machine;
    this.picking = null;
    this.installConfirm = null;
    this.inputEdit = null;
    this.handle.focus();
    cx.notify();
  }

  // A word for a machine's row in the picker: what's wrong or off there.
  machineNote(row, down) {
    if (down.has(row.machine)) return "unreachable";
    if (row.problems.length) return row.problems.length === 1 ? "1 problem" : `${row.problems.length} problems`;
    return row.enabled ? "on" : "off";
  }

  // Only the machines the plugin is on; with one there is nothing to pick.
  machinePicker(t, id, rows, machine, down) {
    if (rows.length < 2) return div().id(`st-pmachine-${id}`).flex_none().text_size(TEXT.body).text_color(t.dim).child(`On ${this.machineInText(machine)} only`);
    const pick = `st-pmachine-${id}`;
    const { open, trigger } = this.pickerButton(t, pick, this.machineLabel(machine), false);
    const choices = rows.map((r) => [r.machine, `${this.machineLabel(r.machine)} · ${this.machineNote(r, down)}`, (cx) => this.pickPluginMachine(id, r.machine, cx), r.machine === machine]);
    return Popup.new(`${pick}-popover`, trigger).when(open, (el) => el.content(this.pickerList(t, pick, choices, null)));
  }

  pluginPageHeader(t, id, row, rows, machine, down) {
    const origin = { mine: "Yours", collection: "Collection", installed: "Installed", "built-in": "Built-in" }[row.origin] ?? row.origin;
    const crumb = h_flex().gap(6).items_center().text_size(TEXT.body).text_color(t.dim)
      .child(div().id("st-ppage-back").cursor_pointer().text_color(t.muted).hover((st) => st.text_color(t.foreground))
        .on_click((_e, cx) => this.open("plugins", cx)).child("All plugins"))
      .child("/")
      .child(this.pluginLabel(id));
    const title = h_flex().gap(8).items_center().flex_wrap()
      .child(div().text_size(TEXT.heading).font_semibold().text_color(t.foreground).child(this.pluginLabel(id)))
      .when(this.pluginLabel(id) !== id, (el) => el.child(div().id(`st-ppage-id-${id}`).font_family(mono()).text_size(TEXT.body).text_color(t.dim).child(id)))
      .child(Chip.new(`st-ppage-origin-${id}`, { label: origin }))
      .when(Boolean(row.version), (el) => el.child(Chip.new(`st-ppage-version-${id}`, { label: row.version })));
    return v_flex().w_full().gap(6).px(2)
      .child(crumb)
      .child(h_flex().w_full().gap(12).items_center().flex_wrap()
        .child(div().flex_1().min_w(0).child(title))
        .child(this.machinePicker(t, id, rows, machine, down)))
      .when(Boolean(row.description), (el) => el.child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted).child(row.description)));
  }

  // The picked machine's problems, each with a link to the section that fixes it when the page has one, then one line per other
  // machine that has some; a click there shows that machine.
  pluginProblems(t, id, row, rows, shown, cx) {
    const others = rows.filter((r) => r !== row && r.problems.length);
    if (!row.problems.length && !others.length) return null;
    const line = (p, i) => {
      const key = `st-plugin-p-${row.machine}-${id}-${i}`;
      const text = this.pluginProblemLine(t, key, p);
      if (!shown.includes(p.section) || !PLUGIN_SECTION_TITLES[p.section]) return text;
      return h_flex().w_full().gap(12).items_start()
        .child(div().flex_1().min_w(0).child(text))
        .child(div().id(`${key}-go`).flex_none().cursor_pointer().text_size(TEXT.body).line_height("17px").text_color(t.muted)
          .hover((st) => st.text_color(t.foreground))
          .on_click((_e, cx) => this.goToSection(id, p.section, cx))
          .child(`Go to ${PLUGIN_SECTION_TITLES[p.section]}`));
    };
    return v_flex().id("st-ppage-problems").w_full().gap(2).px(14).py(10).rounded(SETTING.radius).border_1().border_color(t.danger)
      .children(row.problems.map(line))
      .children(others.map((r) => div().id(`st-ppage-more-${r.machine}`).cursor_pointer().text_size(TEXT.body).line_height("17px").text_color(t.muted)
        .on_click((_e, cx) => this.pickPluginMachine(id, r.machine, cx))
        .child(`${r.problems.length === 1 ? "1 problem" : `${r.problems.length} problems`} on ${this.machineInText(r.machine)}`)));
  }

  pluginSwitchBlock(t, id, row, rows, down) {
    const isDown = down.has(row.machine);
    const others = rows.filter((r) => r !== row);
    const about = v_flex().gap(2)
      .when(others.length > 0, (el) => el.child(div().id("st-ppage-where").text_size(TEXT.body).line_height("17px").text_color(t.muted)
        .child(`Elsewhere: ${this.pluginWhere(others, down)}`)))
      .when(row.new, (el) => el.child(div().id(`st-plugin-new-${row.machine}-${id}`).text_size(TEXT.body).line_height("17px").text_color(t.blocked)
        .child(`New on ${this.machineInText(row.machine)}: off until you turn it on.`)));
    return v_flex().id("st-ppage-machine").w_full()
      .child(this.heading(t, "On this machine"))
      .child(this.card(t, [div().w_full().when(isDown, (el) => el.opacity(FADE.inactive))
        .child(this.row(t, `On ${this.machineInText(row.machine)}`, about, this.pluginSwitch(t, row, isDown)))]));
  }

  // Read once per machine and plugin while Settings is open, and again after the plugins change.
  loadPieces(id, machine, cx) {
    const key = `${machine}/${id}`;
    if (this.pieces[key]) return;
    this.pieces[key] = { loading: true };
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin.pieces", { machine, plugin: id });
      if (!this.pieces[key]?.loading) return;
      this.pieces[key] = answer.ok ? { pieces: answer.result.pieces ?? [] } : { error: answer.error?.message || "The daemon didn't answer." };
      cx.notify();
    });
  }

  // What it adds: one row per piece, its kind as a chip. A piece that could open but can't here keeps its Open, faded, and says why.
  addsBlock(t, id, machine, down, cx) {
    if (!down) this.loadPieces(id, machine, cx);
    const read = this.pieces[`${machine}/${id}`];
    if (read?.error) {
      return v_flex().id("st-ppage-adds").w_full()
        .child(this.heading(t, "What it adds"))
        .child(div().id("st-padds-error").px(2).text_size(TEXT.body).text_color(t.danger).child(`Couldn't read what it adds: ${read.error}`));
    }
    const pieces = read?.pieces ?? [];
    if (!pieces.length) return null;
    const rows = pieces.map((p, i) => {
      const rowId = `st-piece-${p.kind}-${i}`;
      const opens = p.kind in { workspace: 1, workflow: 1, mod: 1, layout: 1 };
      const go = (_e, cx) => {
        closeOverlay(props()?.overlay);
        run(p.open.name, p.open.args);
      };
      const control = !opens ? div()
        : p.open ? this.button(t, `${rowId}-open`, "Open", go)
        : div().id(`${rowId}-slot`).flex_none().when(Boolean(p.note), (el) => el.tooltip(p.note)).child(this.button(t, `${rowId}-open`, "Open", () => {}, true));
      return h_flex().id(rowId).w_full().min_w(0).px(SETTING.padX).py(SETTING.padY).gap(10).items_center()
        // One column for the chips, so the ids start at one x.
        .child(h_flex().flex_none().w(PIECE_KIND_COLUMN).child(Chip.new(`${rowId}-kind`, { label: PIECE_KINDS[p.kind] ?? p.kind })))
        .child(v_flex().flex_1().min_w(0).gap(2)
          .child(h_flex().min_w(0).gap(6).items_center()
            .when(Boolean(p.title), (el) => el.child(div().flex_none().text_size(TEXT.field).text_color(t.foreground).child(p.title)))
            .child(div().min_w(0).truncate().font_family(mono()).text_size(TEXT.body).text_color(p.title ? t.dim : t.foreground).child(p.id)))
          .when(Boolean(p.skills?.length), (el) => el.child(div().id(`${rowId}-skills`).text_size(TEXT.body).line_height("17px").text_color(t.muted)
            .child(p.skills.length ? `Selects ${p.skills.join(", ")}` : ""))))
        .child(control);
    });
    return v_flex().id("st-ppage-adds").w_full()
      .child(this.heading(t, "What it adds", pieces.length))
      .child(div().px(2).pb(8).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("What the plugin brings to this machine. Workspaces, workflows, mods and layouts open from here."))
      .child(this.card(t, rows));
  }

  pluginSourceBlock(t, id, row, down) {
    const isDown = down.has(row.machine);
    const rows = [
      div().id("st-ppage-path").w_full().child(this.row(t, row.collection ? `Collection ${row.collection}` : "Folder",
        div().font_family(mono()).child(row.path), div())),
      ...(row.installed ? [div().id(`st-plugin-row-${row.machine}-${id}`).w_full().when(isDown, (el) => el.opacity(FADE.inactive))
        .child(this.row(t, "Installed copy", this.installedAbout(t, row), this.installedControls(t, row, isDown, false)))] : []),
    ];
    return v_flex().id("st-ppage-source").w_full()
      .child(this.heading(t, "Version and source"))
      .child(this.card(t, rows));
  }

  // A job per row with a switch per machine in fixed columns, so each machine's switches line up down the table.
  jobsTable(t, id, entries, machines, down) {
    if (!entries?.length) return null;
    const column = (child) => h_flex().w(JOB_COLUMN).flex_none().justify_center().child(child);
    const head = h_flex().w_full().px(SETTING.padX).py(8).gap(SETTING.gap).items_center().text_size(TEXT.body).text_color(t.dim)
      .child(div().flex_1().min_w(0).child("Job"))
      .children(machines.map((m) => column(div().truncate().child(this.machineLabel(m)))));
    const rows = entries.map((entry) => {
      const fresh = entry.rows.filter((r) => r.new);
      const stopped = entry.rows.filter((r) => r.stopped && r.on);
      const about = v_flex().gap(2)
        .child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted).child(`${entry.kind === "workflow" ? "Workflow" : "Schedule"} · ${this.runsOn(entry, down)}`))
        .children(fresh.map((r) => div().id(`st-job-new-${r.machine}-${entry.job}`).text_size(TEXT.body).line_height("17px").text_color(t.blocked)
          .tooltip(this.jobReason({ ...r, plugin: entry.plugin }))
          .child(`New on ${this.machineInText(r.machine)}: off until you turn it on.`)))
        .children(stopped.map((r) => div().id(`st-job-stop-${r.machine}-${entry.job}`).text_size(TEXT.body).line_height("17px").text_color(t.dim)
          .child(`Not on ${this.machineInText(r.machine)}: ${r.stopped}`)));
      return h_flex().id(`st-job-row-${entry.job}`).w_full().min_h(SETTING.rowMin).px(SETTING.padX).py(SETTING.padY).gap(SETTING.gap).items_center()
        .child(v_flex().flex_1().min_w(0).gap(SETTING.textGap).child(div().text_size(TEXT.field).text_color(t.foreground).child(entry.title || entry.job)).child(about))
        .children(machines.map((m) => column(this.jobSwitch(t, entry, m, down))));
    });
    return v_flex().id(id).w_full().child(this.card(t, [head, ...rows]));
  }

  pluginPage(t, id, cx) {
    this.keepPluginsFresh(cx);
    const data = this.pluginData;
    if (!data) return [div().px(2).text_size(TEXT.body).text_color(t.dim).child("Reading...")];
    const rows = this.pluginRowsOf(data, id);
    if (!rows.length) {
      return [v_flex().w_full().gap(10)
        .child(div().id("st-ppage-back").px(2).cursor_pointer().text_size(TEXT.body).text_color(t.muted).on_click((_e, cx) => this.open("plugins", cx)).child("All plugins"))
        .child(div().id("st-ppage-missing").px(2).text_size(TEXT.body).text_color(t.dim).child(`No machine has a plugin called ${id} now.`))
        .when(Boolean(data.error), (el) => el.child(div().px(2).text_size(TEXT.body).text_color(t.danger).child(data.error)))];
    }
    const down = this.downMachines(data);
    const machine = this.pageMachine(id, rows);
    const row = rows.find((r) => r.machine === machine);
    const mine = (list) => (list ?? []).filter((x) => x.plugin === id && x.machine === machine);
    const jobs = this.jobGroups(data.jobs).get(id) ?? [];
    const sections = {
      machine: () => row.origin === "built-in" ? null : this.pluginSwitchBlock(t, id, row, rows, down),
      inputs: () => this.inputsBlock(t, mine(data.inputs), down.has(machine)),
      bindings: () => this.bindingsBlock(t, mine(data.bindings), down.has(machine)),
      jobs: () => jobs.length ? v_flex().id("st-ppage-jobs").w_full()
        .child(this.heading(t, "Jobs"))
        .child(div().px(2).pb(8).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("Each job's switch on every machine, so you see where it runs."))
        .child(this.jobsTable(t, "st-pjobs", jobs, data.machines.map((m) => m.name), down)) : null,
      adds: () => this.addsBlock(t, id, machine, down.has(machine), cx),
      source: () => this.pluginSourceBlock(t, id, row, down),
    };
    const blocks = Object.fromEntries(Object.entries(sections).map(([anchor, build]) => [anchor, build()]));
    blocks.problems = this.pluginProblems(t, id, row, rows, PLUGIN_ANCHORS.filter((anchor) => blocks[anchor]), cx);
    const shown = PLUGIN_ANCHORS.filter((anchor) => blocks[anchor]);
    // A link to What it adds waits for the pieces: until they come, the section is not on the page.
    if (!(this.reveal?.anchor === "adds" && this.pieces[`${machine}/${id}`]?.loading)) this.revealAnchor(id, shown, cx);
    // The body's direct children, one per section, so a link can scroll one to the top.
    return [
      this.pluginPageHeader(t, id, row, rows, machine, down),
      ...shown.map((anchor) => this.flashed(t, anchor, blocks[anchor])),
      data.error ? div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(data.error) : null,
      this.unreachableStrip(t, "st-ppage-down", data),
    ].filter(Boolean);
  }

  // What the body shows, as its direct children: a plugin page's sections each on their own, so a link can scroll to one.
  pagePieces(t, cx) {
    const id = pluginPageId(this.section);
    if (id) return this.pluginPage(t, id, cx);
    if (this.section === BROWSE) return this.browsePage(t, cx);
    return [
      this.section === "setup" ? this.setupSection(t, cx)
      : this.section === "look" ? this.look(t, cx)
      : this.section === "features" ? this.featureToggles(t)
      : this.section === "drive" ? this.drive(t)
      : this.section === "plugins" ? this.pluginsSection(t, cx)
      : this.section === "keyboard" ? this.keyboard(t)
      : this.section === "machines" ? this.machines(t)
      : this.section === "alerts" ? this.alerts(t, cx)
      : this.section === "config" ? this.configSection(t, cx)
      : this.section === "agents" ? this.agentsSection(t, cx)
      : this.updates(t),
      ...(this.section === "updates" ? [this.releaseNotesBlock(t, cx)] : []),
    ];
  }

  // Config ---------------------------------------------------------------

  // Each machine's daemon answers for its own files (daemon.paths), so a remote machine's rows are its own paths.
  loadConfig(machine, cx) {
    const token = (this.config[machine]?.token ?? 0) + 1;
    this.config[machine] = { ...this.config[machine], loading: true, token };
    cx.notify();
    cx.spawn(async (cx) => {
      let next;
      try {
        const answer = await daemonCall("daemon.paths", { machine });
        if (!answer.ok) throw new Error(answer.error?.message || "The daemon didn't answer.");
        next = { paths: answer.result, error: null };
      } catch (e) {
        next = { paths: this.config[machine]?.paths, error: String(e?.message ?? e) };
      }
      if (this.config[machine]?.token !== token) return;
      this.config[machine] = { ...next, loading: false, token };
      cx.notify();
    });
  }

  configPicker(t, machines) {
    return this.machineTabs(t, "st-cfg-m", machines, this.configMachine, (name, cx) => {
      this.configMachine = name;
      this.loadConfig(name, cx);
    });
  }

  // One segment per machine; `pick` runs with the clicked one.
  machineTabs(t, prefix, machines, current, pick) {
    return h_flex().p(2).gap(2).rounded(RADIUS.lg).border_1().border_color(t.border).bg(t.background).flex_wrap()
      .children(machines.map((name) => {
        const on = name === current;
        return div().id(`${prefix}-${name}`).px(12).py(4).rounded(RADIUS.md).text_size(TEXT.field).cursor_pointer()
          .when(on, (el) => el.bg(t.raised).text_color(t.foreground).border_1().border_color(t.border))
          .when(!on, (el) => el.text_color(t.muted).hover((st) => st.text_color(t.foreground)))
          .on_click((_e, cx) => pick(name, cx))
          .child(name === "local" ? "This computer" : name);
      }));
  }

  // A 24 px icon button that keeps its place: off, it fades and says why.
  configIcon(t, id, icon, tip, onClick) {
    return div().id(id).flex_none().w(24).h(24).flex().items_center().justify_center().rounded(RADIUS.control).tooltip(tip)
      .when(Boolean(onClick), (el) => el.cursor_pointer().hover((st) => st.bg(t.hover)).on_click(onClick))
      .when(!onClick, (el) => el.opacity(FADE.disabled))
      .child(svg(icon).size(14).text_color(t.dim));
  }

  configRow(t, machine, group, row, i) {
    const id = `st-cfg-${group}-${i}`;
    const local = machine === "local";
    const status = !row.exists
      ? div().text_size(TEXT.detail).text_color(t.danger).child("Missing")
      : div().text_size(TEXT.detail).text_color(t.dim).child(row.version ?? (row.size != null ? bytes(row.size) : ""));
    const copy = this.configIcon(t, `${id}-copy`, "icons/ui/files.svg", "Copy path", (_e, cx) => {
      cx.write_to_clipboard(row.path);
      cx.stop_propagation();
    });
    const reveal = this.configIcon(t, `${id}-reveal`, "icons/ui/folder.svg",
      !local ? "Only for this computer's files" : !row.exists ? "It isn't there" : window()?.platform === "macos" ? "Reveal in Finder" : "Show in its folder",
      local && row.exists ? (_e, cx) => { run("app.reveal", { path: row.path }); cx.stop_propagation(); } : null);
    return h_flex().id(id).w_full().min_h(SETTING.rowMin).px(SETTING.padX).py(8).gap(SETTING.gap).items_center()
      .child(v_flex().flex_grow(1).flex_basis(130).min_w(0).gap(SETTING.textGap)
        .child(div().text_size(TEXT.field).text_color(t.foreground).child(row.label))
        .child(div().font_family(mono()).text_size(TEXT.detail).text_color(t.muted).truncate().child(row.path)))
      .child(h_flex().flex_none().gap(4).items_center().child(status).child(copy).child(reveal));
  }

  configSection(t, cx) {
    const machines = this.setupMachines();
    if (!machines.includes(this.configMachine)) this.configMachine = "local";
    const machine = this.configMachine;
    const state = this.config[machine];
    const loading = !state || state.loading;
    const groups = state?.paths?.groups ?? [];
    // This app's own binary is not the daemon's to report: the app adds it for this computer.
    const app = updates().app;
    const appRow = machine === "local" && app?.path ? { label: "Ktrlr app", path: app.path, kind: "binary", exists: true, version: app.version } : null;
    const intro = h_flex().w_full().gap(10).items_center().flex_wrap()
      .child(this.configPicker(t, machines))
      .child(div().w(12).h(12).flex_none().when(loading, (el) => el.child(svg("icons/ui/spinner.svg").size(12).text_color(t.working).spin(900))))
      .child(div().flex_1())
      .child(this.button(t, "st-cfg-again", "Read again", (_e, cx) => this.loadConfig(machine, cx), loading));
    return v_flex().w_full().gap(GROUP_GAP)
      .child(v_flex().w_full().gap(10)
        .child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("Every file, folder, binary and database ktrlr uses on a machine, as its daemon reports them. Read only."))
        .child(intro))
      .when(Boolean(state?.error), (el) => el.child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(state.error)))
      .when(!groups.length && loading, (el) => el.child(this.card(t, [this.setupRow(t, "st-cfg-first", "Reading...", null, [t.dim, "Reading"]).opacity(0.5)])))
      .children(groups.map((g) => {
        const rows = (g.id === "binaries" && appRow ? [appRow, ...g.rows] : g.rows).map((row, i) => this.configRow(t, machine, g.id, row, i));
        return v_flex().w_full().id(`st-cfg-g-${g.id}`).opacity(loading ? 0.5 : 1).child(this.heading(t, g.title)).child(this.card(t, rows));
      }));
  }

  // Agents ---------------------------------------------------------------

  // Each machine's daemon says which agents it has and what its agents.open_in sets (agent.detect), so a remote
  // machine's rows are its own.
  loadAgentViews(machine, cx) {
    const token = (this.agentViews[machine]?.token ?? 0) + 1;
    this.agentViews[machine] = { ...this.agentViews[machine], loading: true, token };
    cx.notify();
    cx.spawn(async (cx) => {
      let next;
      try {
        const catalog = await knownAgents();
        const commands = [...new Set(catalog.map((p) => p.run[0]))];
        const answer = await daemonCall("agent.detect", { machine, commands });
        if (!answer.ok) throw new Error(answer.error?.message || "The daemon didn't answer.");
        const found = new Map(answer.result.agents.filter((a) => a.found).map((a) => [a.command, a]));
        const rows = catalog.filter((p) => found.has(p.run[0])).map((p) => ({ key: p.key, name: p.name, command: p.run[0], view: found.get(p.run[0]).view }));
        next = { rows, error: null };
      } catch (e) {
        next = { rows: this.agentViews[machine]?.rows, error: String(e?.message ?? e) };
      }
      if (this.agentViews[machine]?.token !== token) return;
      this.agentViews[machine] = { ...next, loading: false, token };
      cx.notify();
    });
  }

  setAgentView(machine, row, view, cx) {
    row.pending = view;
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("agent.view", { machine, agent: row.command, view });
      row.pending = undefined;
      if (answer.ok) row.view = { ...row.view, current: answer.result.view };
      else notify({ title: "Couldn't change the view", body: `${answer.error?.message ?? "The daemon didn't answer."} Nothing changed.`, level: "needs" });
      cx.notify();
    });
  }

  // Terminal | Conversation: the view a newly started agent of this program opens in. Agents already started keep theirs.
  agentViewChoice(t, machine, row) {
    const id = `st-agent-view-${machine}-${row.key}`;
    const pending = row.pending !== undefined;
    const why = row.view?.unavailable ?? null;
    const now = pending ? row.pending : row.view?.current;
    const off = Boolean(why) || pending;
    const segment = (view, label) => {
      const on = now === view;
      return div().id(`${id}-${view}`).px(12).py(4).rounded(RADIUS.md).text_size(TEXT.field)
        .when(on, (el) => el.bg(t.raised).text_color(t.foreground).border_1().border_color(t.border))
        .when(!on, (el) => el.text_color(t.muted))
        .when(!off && !on, (el) => el.cursor_pointer().hover((st) => st.text_color(t.foreground)).on_click((_e, cx) => this.setAgentView(machine, row, view, cx)))
        .child(label);
    };
    return h_flex().id(`${id}-slot`).flex_none().p(2).gap(2).rounded(RADIUS.lg).border_1().border_color(t.border).bg(t.background)
      .when(off, (el) => el.opacity(pending ? FADE.inactive : FADE.disabled))
      .when(Boolean(why), (el) => el.tooltip(why))
      .child(segment("terminal", "Terminal"))
      .child(segment("conversation", "Conversation"));
  }

  agentsSection(t, cx) {
    const machines = this.setupMachines();
    if (!machines.includes(this.agentsMachine)) this.agentsMachine = "local";
    const machine = this.agentsMachine;
    const state = this.agentViews[machine];
    const loading = !state || state.loading;
    const rows = state?.rows ?? [];
    const intro = h_flex().w_full().gap(10).items_center().flex_wrap()
      .child(this.machineTabs(t, "st-agents-m", machines, machine, (name, cx) => {
        this.agentsMachine = name;
        this.loadAgentViews(name, cx);
      }))
      .child(div().w(12).h(12).flex_none().when(loading, (el) => el.child(svg("icons/ui/spinner.svg").size(12).text_color(t.working).spin(900))))
      .child(div().flex_1())
      .child(this.button(t, "st-agents-again", "Read again", (_e, cx) => this.loadAgentViews(machine, cx), loading));
    const about = (row) => row.view?.unavailable ?? "The view new sessions and new tabs of this agent open in. Agents already started keep their view.";
    const conversationOn = features().some((f) => f.id === "conversation" && f.enabled);
    const body = !conversationOn
      ? [this.setupRow(t, "st-agents-off", "Conversation View is off", "Turn it on in Settings > Features to pick the view new agents open in.", [t.dim, "Off"])]
      : !rows.length
      ? [this.setupRow(t, "st-agents-none", loading ? "Reading..." : "No agents found on this machine", null, [t.dim, loading ? "Reading" : "None"]).opacity(loading ? 0.5 : 1)]
      : rows.map((row) => this.row(t, `Open new ${row.name} agents in`, about(row), this.agentViewChoice(t, machine, row)));
    return v_flex().w_full().gap(GROUP_GAP)
      .child(v_flex().w_full().gap(10)
        .child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("New agents open in the terminal. Pick Conversation per agent, on each machine, to open new sessions and new tabs of that agent in Conversation View."))
        .child(intro))
      .when(Boolean(state?.error), (el) => el.child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(state.error)))
      .child(v_flex().w_full().id("st-agents-rows").opacity(loading && rows.length ? 0.5 : 1).child(this.card(t, body)));
  }

  setupSection(t, cx) {
    const busy = this.setupMachines().some((m) => !this.setup[m] || this.setup[m].loading);
    const actions = h_flex().gap(8).items_center().flex_wrap()
      .child(this.button(t, "st-setup-again", "Check again", (_e, cx) => this.runSetupChecks(cx), busy))
      .child(this.button(t, "st-setup-welcome", "Run onboarding again", () => { run("app.welcome"); this.close(); }));
    return v_flex().w_full().gap(GROUP_GAP)
      .child(v_flex().w_full().gap(10)
        .child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("Whether each machine has what ktrlr needs. Pick a fix to apply it, then the checks run again."))
        .child(actions))
      .children(this.setupMachines().concat(daemonMachines().filter((m) => m.link !== "connected").map((m) => m.name)).map((name) => this.setupGroup(t, name, cx)));
  }

  // Machines -------------------------------------------------------------

  // The daemon owns the machine list and each link's state (`daemonMachines()`).
  // What it doesn't carry yet is read here: the WSL distros, and core's note
  // that a machine ends its programs at logout.
  async loadHostFacts() {
    await Promise.all([this.loadWsl(), this.loadLinger()]);
  }

  async loadWsl() {
    if (this.wslLoading) return;
    this.wslLoading = true;
    try {
      if (window()?.platform !== "windows") return;
      try {
        const w = await exec("wsl.exe", ["--list", "--quiet"]);
        if (w.code !== 0) throw new Error(w.stderr || w.stdout || `wsl.exe exited with ${w.code}`);
        this.wslListError = null;
        this.wslDistros = w.stdout
          .split(/\r?\n/)
          .map((s) => s.replace(/\0/g, "").trim())
          .filter((s, i, all) => s && !["docker-desktop", "docker-desktop-data"].includes(s.toLowerCase()) && all.findIndex((d) => d.toLowerCase() === s.toLowerCase()) === i);
      } catch (e) { this.wslListError = `Couldn't list WSL distros: ${String(e)}`; }
    } finally {
      this.wslLoading = false;
    }
  }

  // `machine.list` has no linger facts, so this one read of core's list stays.
  async loadLinger() {
    const r = await hc(["machine", "ls", "--json"]).catch(() => null);
    try {
      if (r?.code !== 0) return;
      this.linger = Object.fromEntries((JSON.parse(r.stdout).machines ?? []).filter((m) => m.keeps_running_after_logout === false).map((m) => [m.name, m]));
    } catch {}
  }

  machineAction(machine, action, cx, name) {
    if (this.machineBusy[machine]) return;
    if (action === "rename" && (!name?.trim() || name.trim() === machine)) return;
    this.machineBusy[machine] = action;
    delete this.machineResults[machine];
    this.machineEdit = null;
    this.handle.focus();
    cx.notify();
    cx.spawn(async (cx) => {
      let keepBusy = false;
      try {
        const [op, input] = {
          connect: ["machine.connect", { machine, accept: daemonMachines().find((m) => m.name === machine)?.link === "identity_changed" }],
          update: ["machine.update", { machine }],
          rename: ["machine.rename", { machine, name: name?.trim() }],
        }[action];
        const answer = await daemonCall(op, input);
        if (!answer.ok) throw new Error(answer.error.message || "It didn't work.");
        if (action === "update") {
          this.machineRuns[machine] = { id: answer.result.run_id, step: null };
          keepBusy = true;
        } else if (action === "rename") this.machineNotice = `Renamed ${machine} to ${name.trim()}.`;
      } catch (e) {
        this.machineResults[machine] = { message: String(e.message ?? e), ok: false };
      } finally {
        if (!keepBusy) delete this.machineBusy[machine];
      }
      cx.notify();
    });
  }

  // An update is a run: show its step until it ends, then its outcome.
  async followUpdates() {
    for (const [machine, held] of Object.entries(this.machineRuns)) {
      const answer = await daemonCall("run.show", { run: held.id });
      if (!answer.ok) {
        delete this.machineRuns[machine];
        delete this.machineBusy[machine];
        this.machineResults[machine] = { message: answer.error.message, ok: false, run: held.id };
        continue;
      }
      const { run: r, steps } = answer.result;
      held.step = steps.findLast((x) => x.status === "running")?.title ?? held.step;
      if (!["succeeded", "failed", "cancelled"].includes(r.status)) continue;
      delete this.machineRuns[machine];
      delete this.machineBusy[machine];
      this.machineResults[machine] = r.status === "succeeded"
        ? { message: `Updated ${machine}; its terminals kept running.`, ok: true, run: held.id }
        : { message: r.error || `The update ${r.status}.`, ok: false, run: held.id };
    }
  }

  olderCore(remote, local) {
    const parse = (v) => /^(\d+)\.(\d+)\.(\d+)(?:-([^+]+))?(?:\+.*)?$/.exec(v ?? "");
    const a = parse(remote), b = parse(local);
    if (!a || !b) return false;
    for (let i = 1; i <= 3; i++) {
      if (+a[i] !== +b[i]) return +a[i] < +b[i];
    }
    if (!a[4] || !b[4]) return Boolean(a[4] && !b[4]);
    const x = a[4].split("."), y = b[4].split(".");
    for (let i = 0; i < Math.max(x.length, y.length); i++) {
      if (x[i] === y[i]) continue;
      if (x[i] === undefined || y[i] === undefined) return x[i] === undefined;
      const xn = /^\d+$/.test(x[i]), yn = /^\d+$/.test(y[i]);
      return xn && yn ? +x[i] < +y[i] : xn !== yn ? xn : x[i] < y[i];
    }
    return false;
  }

  // `ssh` as the daemon's link runs it, for a person to answer a host key prompt.
  sshCommand(target) {
    const m = /^(.*):(\d+)$/.exec(target ?? "");
    const quote = (v) => /^[a-z0-9_@%+=:,./-]+$/i.test(v) ? v : "'" + v.replace(/'/g, "'\\''") + "'";
    return m ? `ssh -p ${m[2]} ${quote(m[1])}` : `ssh ${quote(target ?? "")}`;
  }

  // What a person runs in a terminal to fix a link: core's own steps.
  fixFor(m) {
    if (m.link === "needs_login") return { note: "needs a login: run", command: `hc machine login ${m.name}` };
    if (m.link === "host_key") return { note: "ssh doesn't trust this host key: run", command: this.sshCommand(m.target) };
    return null;
  }

  // The update channel of the Ktrlr app that owns a machine's daemon, drawn as the Updates page draws its own.
  channelChip(name, channel) {
    const spec = shell().status.channel[channel];
    return spec ? Chip.new(`st-m-channel-${name}`, { label: spec.label, tone: spec.tone }) : null;
  }

  machineRow(t, m, localVersion) {
    const busy = this.machineBusy[m.name];
    const edit = this.machineEdit?.machine === m.name ? this.machineEdit : null;
    const color = m.link === "connected" ? t.ansi2 : m.link === "connecting" ? t.working : m.link === "offline" ? t.dim : t.blocked;
    const result = this.machineResults[m.name];
    const fix = this.fixFor(m);
    const skew = SKEW_WORDS[m.skew] ? ` (${SKEW_WORDS[m.skew]})` : "";
    const facts = [m.target, LINK_LABELS[m.link] ?? m.link, m.version ? `ktrl ${m.version}${skew}` : null, m.core_version ? `hc ${m.core_version}` : "hc version unknown"].filter(Boolean).join(" · ");
    const canConnect = !busy && !["connected", "connecting"].includes(m.link);
    const appOwned = m.owner === "app";
    const chip = appOwned ? this.channelChip(m.name, m.channel) : null;
    const canUpdate = !busy && !appOwned && (m.outdated || this.olderCore(m.core_version, localVersion));
    const progress = busy === "update" ? (this.machineRuns[m.name]?.step ?? "Starting") : busy === "connect" ? "Connecting" : busy === "rename" ? "Renaming" : null;
    // Every control stays, faded when it can't act: the row never changes size.
    const controls = h_flex().max_w_full().flex_wrap().gap(6).items_center()
      .child(this.button(t, `st-m-connect-${m.name}`, m.link === "identity_changed" ? "Accept and connect" : "Retry", (_e, cx) => this.machineAction(m.name, "connect", cx), !canConnect))
      .child(this.button(t, `st-m-update-${m.name}`, "Update", (_e, cx) => this.machineAction(m.name, "update", cx), !canUpdate)
        .when(appOwned, (el) => el.tooltip(`${m.name} updates itself with its own Ktrlr`))
        .when(!appOwned && m.skew === "newer", (el) => el.tooltip(`${m.name} runs a newer ktrl than this computer: update Ktrlr here to match`)))
      .child(this.button(t, `st-m-rename-${m.name}`, "Rename", (_e, cx) => {
        this.machineEdit = { machine: m.name, action: "rename", name: m.name };
        this.renameInput.set_value(m.name);
        this.renameInput.set_selected_range({ start: 0, end: encodeURIComponent(m.name).replace(/%[0-9A-F]{2}/g, "_").length });
        this.renameFocused = true;
        this.renameInput.focus();
        cx.notify();
      }, Boolean(busy)))
      .child(this.button(t, `st-m-rm-${m.name}`, "Remove", () => run("machine.remove", { machine: m.name }), Boolean(busy)));
    const row = v_flex().w_full().min_h(52).px(16).py(12).gap(8)
      .child(h_flex().gap(10).items_center().flex_wrap()
        .child(div().w(7).h(7).flex_none().rounded(RADIUS.sm).bg(color))
        .child(v_flex().flex_grow(1).flex_basis(130).min_w(0).gap(3)
          .child(h_flex().gap(8).items_center()
            .child(div().text_size(TEXT.field).text_color(t.foreground).child(m.name))
            .when(Boolean(chip), (el) => el.child(chip)))
          .child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted).child(facts))
          .when(appOwned, (el) => el.child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted).child("Updates itself with its own Ktrlr."))))
        .when(this.linger[m.name] !== undefined, el => el.child(div().id(`st-m-logout-${m.name}`)
          .text_color(t.blocked).cursor_pointer().tooltip("Agents stop when you disconnect. Click for the fix.")
          .on_click(() => run("mod.open", { name: "machine-add" })).child("⚠")))
        .child(controls.flex_none()));
    if (m.link !== "connected" && m.error) row.child(div().text_size(TEXT.body).line_height("17px").text_color(t.danger).child(m.error));
    if (m.warning) row.child(div().text_size(TEXT.body).line_height("17px").text_color(t.dim).child(m.warning));
    if (fix) {
      row.child(v_flex().gap(5)
        .child(div().text_size(TEXT.body).text_color(t.blocked).child(fix.note))
        .child(h_flex().gap(8).items_center()
          .child(div().flex_1().min_w(0).text_size(TEXT.body).text_color(t.foreground).child(fix.command))
          .child(this.button(t, `st-m-fix-copy-${m.name}`, this.copiedLogin === fix.command ? "Copied" : "Copy", (_e, cx) => {
            cx.write_to_clipboard(fix.command);
            this.copiedLogin = fix.command;
            cx.notify();
          }))));
    }
    if (progress) row.child(h_flex().gap(8).items_center()
      .child(svg("icons/ui/spinner.svg").size(12).text_color(t.working).spin(900))
      .child(div().text_size(TEXT.body).text_color(t.dim).child(busy === "update" ? `Updating: ${progress}` : `${progress}...`)));
    if (edit && !busy) {
      const cancel = this.button(t, `st-m-cancel-${m.name}`, "Cancel", (_e, cx) => { this.machineEdit = null; this.handle.focus(); cx.notify(); });
      row.child(v_flex().gap(6)
        .child(div().text_size(TEXT.body).text_color(t.dim).child("New name (addresses using the old name stop working)"))
        .child(h_flex().gap(6).items_center()
          .child(Input.new(this.renameInput).flex_1().min_w(0).h(32).px(10).rounded(RADIUS.control).border_1().border_color(this.renameFocused ? t.accent : t.input).bg(t.background).text_size(TEXT.field).text_color(t.foreground))
          .child(cancel).child(this.button(t, `st-m-save-${m.name}`, "Save", (_e, cx) => this.machineAction(m.name, "rename", cx, edit.name)))));
    }
    if (result) row.child(h_flex().gap(8).items_center()
      .child(div().text_size(TEXT.body).text_color(result.ok ? t.ansi2 : t.danger).child(result.message))
      .when(Boolean(result.run), (el) => el.child(this.button(t, `st-m-log-${m.name}`, "Open log", () => run("run.open", { id: result.run })))));
    return row;
  }

  selectWsl(value, cx) {
    const now = this.person.wsl ?? null;
    this.picking = null;
    this.handle.focus();
    if (now === value) {
      cx.notify();
      return;
    }
    // Saved at once: the next start applies it, and Setup installs hc or offers a retry there.
    this.change((p) => {
      if (value === null) delete p.wsl;
      else p.wsl = value;
    }, cx);
  }

  wslButton(t) {
    const open = this.picking === "wsl";
    const label = this.person.wsl ? `${this.person.wsl} (WSL)` : "Windows";
    const trigger = h_flex()
      .id("st-wsl-button")
      .min_w(140)
      .px(12)
      .py(5)
      .gap(8)
      .items_center()
      .justify_between()
      .rounded(RADIUS.control)
      .border_1()
      .border_color(open ? t.accent : t.border)
      .bg(t.raised)
      .cursor_pointer()
      .hover((s) => s.bg(t.hover))
      .child(div().text_size(TEXT.field).text_color(t.foreground).child(label))
      .child(svg("icons/ui/chevron-down.svg").size(12).text_color(t.muted));
    trigger.on_click((_e, cx) => {
      this.picking = open ? null : "wsl";
      if (open) this.handle.focus();
      cx.notify();
    });
    return Popup.new("st-wsl-popover", trigger)
      .when(open, (el) => el.content(this.wslList(t)));
  }

  wslList(t) {
    const now = this.person.wsl ?? null;
    const distros = [...this.wslDistros];
    if (now && !distros.includes(now)) distros.unshift(now);
    const choices = [[null, "Windows"], ...distros.map((d) => [d, `${d} (WSL)`])];
    return v_flex()
      .id("st-wsl-list")
      .min_w(140)
      .mt(4)
      .p(4)
      .rounded(RADIUS.lg)
      .border_1()
      .border_color(t.border)
      .bg(t.popover)
      .shadow_md()
      .children(
        choices.map(([value, label]) => {
          const on = now === value;
          return h_flex()
            .id(`st-wsl-${value ?? "windows"}`)
            .px(10)
            .py(6)
            .gap(12)
            .items_center()
            .justify_between()
            .rounded(RADIUS.md)
            .cursor_pointer()
            .hover((s) => s.bg(t.hover))
            .on_click((_e, cx) => this.selectWsl(value, cx))
            .child(div().text_size(TEXT.field).text_color(on ? t.foreground : t.muted).child(label))
            .when(on, (el) => el.child(svg("icons/ui/check.svg").size(12).text_color(t.accent)));
        }),
      );
  }

  machines(t) {
    const version = updates().core.version;
    const machines = daemonMachines();
    // This computer's channel is this app's own, as the Updates page's Channel card reads it; a build from source has none.
    const localChip = updates().app?.updates ? this.channelChip("local", this.person?.updates?.channel ?? "stable") : null;
    const activeWsl = settings()?.wsl ?? null;
    const selectedWsl = this.person.wsl ?? null;
    const hasWsl = window()?.platform === "windows" && (this.wslDistros.length > 0 || Boolean(selectedWsl) || Boolean(activeWsl));
    const connected = Boolean(version);
    const pendingRestart = hasWsl && selectedWsl !== activeWsl;
    const localAbout = `${activeWsl ? `WSL (${activeWsl}) · ` : ""}${connected || !hasWsl ? "Connected · " : ""}${version ? `hc ${version}` : "hc version unknown"}${pendingRestart ? ` · Restart to switch to ${selectedWsl ?? "Windows"}` : ""}`;
    const restartBtn = div()
      .id("st-wsl-restart")
      .px(12)
      .py(5)
      .rounded(RADIUS.control)
      .cursor_pointer()
      .bg(t.accent)
      .text_color(t.accent_foreground)
      .text_size(TEXT.field)
      .font_semibold()
      .hover((s) => s.opacity(0.9))
      .on_click(() => run("app.restart"))
      .child("Restart");
    const statusDot = div().w(7).h(7).rounded(RADIUS.sm).bg(t.ansi2);
    const localControl = hasWsl
      ? h_flex()
          .gap(8)
          .items_center()
          .child(this.wslButton(t))
          .when(pendingRestart, (el) => el.child(restartBtn))
          .when(connected, (el) => el.child(statusDot))
      : statusDot;
    const rows = [
      this.row(t, localChip ? h_flex().gap(8).items_center().child("This computer").child(localChip) : "This computer", localAbout, localControl).id("st-local-machine"),
      ...(hasWsl && this.wslListError ? [this.row(t, "WSL", this.wslListError, div())] : []),
      ...machines.map((m) => this.machineRow(t, m, version)),
      this.row(
        t,
        "Ask to update machines",
        "After Ktrlr updates, or when a machine connects with another ktrl, ask to update it.",
        this.toggle(t, "st-machine-update-prompt", this.person.machine_update_prompt !== false, (_e, cx) =>
          this.change((p) => {
            if (p.machine_update_prompt === false) delete p.machine_update_prompt;
            else p.machine_update_prompt = false;
          }, cx),
        ),
      ),
    ];
    const daemonState = updates().daemon?.state;
    const footer = v_flex().w_full().min_h(52).px(16).py(12).gap(8).justify_center()
      .when(Boolean(daemonState) && daemonState !== "connected", (el) => el.child(h_flex().gap(8).items_center().child(svg("icons/ui/spinner.svg").size(12).text_color(t.working).spin(900)).child(div().text_size(TEXT.body).text_color(t.muted).child("Waiting for the ktrl daemon..."))))
      .when(machines.length === 0 && (!daemonState || daemonState === "connected"), (el) => el.child(div().text_size(TEXT.body).text_color(t.muted).child("No other machines yet.")))
      .when(Boolean(this.machineNotice), (el) => el.child(div().text_size(TEXT.body).text_color(t.ansi2).child(this.machineNotice)))
      .child(h_flex().child(this.button(t, "st-m-add", "Add a machine", () => run("mod.open", { name: "machine-add" }))));
    return this.group(t, "Machines", [...rows, footer], "Your computers, reached over ssh. Their terminals keep running when you disconnect.");
  }

  // Notifications ---------------------------------------------------------------

  // Changes `notifications` and nothing else in it; drops the old `notify_on`
  // the first save carries over.
  setNotifications(patch, cx) {
    this.change((p) => {
      p.notifications = { ...notificationsOf(p), ...patch };
      delete p.notify_on;
    }, cx);
  }

  quietHoursTyped(cx) {
    const quiet = notificationsOf(this.person).quiet_hours;
    const [from, to] = [this.quietFrom.value(), this.quietTo.value()];
    if (!quiet || !CLOCK.test(from) || !CLOCK.test(to) || (quiet.from === from && quiet.to === to)) return;
    this.setNotifications({ quiet_hours: { from, to } }, cx);
  }

  // A row of boxes, each a yes or no on its own.
  checks(t, id, choices, selected, toggle) {
    return h_flex().flex_wrap().gap(14).children(
      choices.map(([value, label]) => {
        const on = selected.includes(value);
        return h_flex().id(`${id}-${value}`).gap(7).items_center().cursor_pointer().on_click((_e, cx) => toggle(value, !on, cx))
          .child(div().w(16).h(16).rounded(RADIUS.sm).border_1().border_color(on ? t.accent : t.border).bg(on ? t.accent : t.background).flex().items_center().justify_center()
            .when(on, (el) => el.child(svg("icons/ui/check.svg").size(11).text_color(t.accent_foreground))))
          .child(div().text_size(TEXT.field).text_color(t.foreground).child(label));
      }),
    );
  }

  clockField(t, state, faded) {
    return Input.new(state).w(64).h(28).px(8).rounded(RADIUS.control).border_1().border_color(this.quietFocused === state ? t.accent : t.input).bg(t.background)
      .text_size(TEXT.field).text_color(t.foreground).when(faded, (el) => el.opacity(0.4));
  }

  notifications(t, cx) {
    const n = notificationsOf(this.person);
    const set = (patch) => (_e, cx) => this.setNotifications(patch, cx);
    const list = (key) => (value, on, cx) => {
      const have = n[key].filter((v) => v !== value);
      this.setNotifications({ [key]: on ? [...have, value] : have }, cx);
    };
    // TagInput keeps its own state and reports every change in shared state; save what it says once.
    const typed = shared("settings.mute_tags");
    if (this.loaded && Array.isArray(typed) && JSON.stringify(typed) !== JSON.stringify(n.mute_tags) && JSON.stringify(typed) !== this.savedTags) {
      this.savedTags = JSON.stringify(typed);
      this.setNotifications({ mute_tags: typed }, cx);
    }
    const quiet = n.quiet_hours;
    const rows = [
      this.row(t, "Desktop notifications", "An OS notification when you're not looking at the agent. \"In the back\" waits until Ktrlr is not the active window, unless the session or agent is set to Always.",
        this.layoutOptionPicker(t, "st-n-desktop", NOTIFY_DESKTOP, n.desktop, (value, cx) => this.setNotifications({ desktop: value }, cx), {})),
      ...(window()?.platform === "macos"
        ? [this.row(t, "Bounce the Dock", "Once, when an agent needs you and Ktrlr is in the back.", this.toggle(t, "st-n-bounce", n.dock_bounce, set({ dock_bounce: !n.dock_bounce })))]
        : []),
      this.row(t, "Unread count", "The count on the bell in the page bar. It counts only what the events, kinds, muted tags and each item's own setting let through.", this.toggle(t, "st-n-badge", n.badge, set({ badge: !n.badge }))),
      this.row(t, "Events", "Which events tell you. Anything raised by a mod or ktrl notify always does.", this.checks(t, "st-n-event", NOTIFY_EVENTS, n.events, list("events")), BELOW),
      this.row(t, "Kinds", "Where they come from.", this.checks(t, "st-n-kind", NOTIFY_KINDS, n.kinds, list("kinds")), BELOW),
      this.row(t, "Do not disturb", "Only a toast, no sound, desktop notification or Dock bounce.", this.toggle(t, "st-n-dnd", n.do_not_disturb, set({ do_not_disturb: !n.do_not_disturb }))),
      this.row(t, "Quiet hours", "The same as Do not disturb between these times on this computer.",
        h_flex().gap(8).items_center()
          .child(this.clockField(t, this.quietFrom, !quiet))
          .child(div().text_size(TEXT.body).text_color(t.muted).opacity(quiet ? 1 : 0.4).child("to"))
          .child(this.clockField(t, this.quietTo, !quiet))
          .child(this.toggle(t, "st-n-quiet", Boolean(quiet), (_e, cx) => {
            const [from, to] = [this.quietFrom.value(), this.quietTo.value()];
            this.setNotifications({ quiet_hours: quiet ? null : { from: CLOCK.test(from) ? from : DEFAULT_QUIET.from, to: CLOCK.test(to) ? to : DEFAULT_QUIET.to } }, cx);
          }))),
      this.row(t, "Muted tags", "Sessions, chats and terminals with one of these tags never notify.",
        div().w(CONTROL_COLUMN).when(this.loaded, (el) => el.child(TagInput.new("st-n-tags", { tags: n.mute_tags, placeholder: "Add a tag", shared: "settings.mute_tags" })))),
    ];
    return this.group(t, null, rows, "Every notification stays in the history whatever you pick here. Mute one session or agent from its right-click menu.");
  }

  // One sound for every notification: Ktrlr's own, none, or a file the app copies into its home.
  // The frame reads settings.json itself, so it applies the same old-shape fallback the app does.
  soundChoice() {
    const sounds = this.person.sounds ?? {};
    const file = sounds.file ?? sounds.blocked ?? sounds.done ?? null;
    const on = sounds.enabled !== false;
    return { file, value: !on ? "none" : file ? "custom" : "default" };
  }

  pickSound() {
    pickFiles({ prompt: "Use this sound", multiple: false }).then((picked) => {
      if (picked?.[0]) run("sound.set", { path: picked[0] });
    });
  }

  chooseSound(value, cx) {
    const { file, value: current } = this.soundChoice();
    if (value === "default") run("sound.set", { path: null });
    else if (value === "none") this.change((p) => (p.sounds = { ...(p.sounds ?? {}), enabled: false }), cx);
    else if (file && current === "none") this.change((p) => (p.sounds = { ...(p.sounds ?? {}), enabled: true }), cx);
    else this.pickSound();
  }

  alerts(t, cx) {
    const { file, value } = this.soundChoice();
    const problem = value === "custom" ? soundProblem() : null;
    const name = file ? file.split(/[\\/]/).pop() : null;
    const detail = value === "none" ? "No sound." : problem ?? (name && value === "custom" ? name : "Ktrlr's own sounds.");
    const toasts = this.group(t, "Toasts", TOASTS.map((spec) => this.stepperRow(t, "st-toasts", ["notifications", "toasts"], spec)), "The pop-ups in the window's corner. Every notification also stays in the list under the bell.");
    return v_flex().w_full().gap(GROUP_GAP).child(this.notifications(t, cx)).child(toasts).child(this.group(t, "Sounds", [
      this.row(
          t,
          "Sound",
          "One sound for every notification. Do not disturb, quiet hours and muted items stay silent.",
          this.layoutOptionPicker(t, "st-sound", SOUND_CHOICES, value, (choice, cx) => this.chooseSound(choice, cx), {}),
      ),
      this.row(
          t,
          name ? "Custom sound" : "Sound file",
          detail,
          h_flex().gap(8)
            .child(this.button(t, "st-sound-preview", "Preview", () => run("sound.preview"), value === "none"))
            .child(this.button(t, "st-sound-reset", "Reset", () => run("sound.set", { path: null }), !name)),
      ),
    ], "Pick a .wav, .mp3, .m4a, .aiff or .caf file. Ktrlr keeps a copy, so it still plays if the original moves."));
  }

  // Updates --------------------------------------------------------------

  updates(t) {
    const u = updates();
    const at = (secs) => {
      const d = new Date(secs * 1000);
      return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
    };
    const checked = u.checked ? ` Checked at ${at(u.checked)}.` : "";
    const result = u.checking ? "Checking\u2026" : u.checked
      ? `Up to date.${checked}`
      : "No successful check. Check your connection and try again.";
    // Pressed: "Checking\u2026" while it looks, then "Up to date" for a moment
    // (a find changes the row instead). One per row: an element shows once.
    const asked = this.asked && Date.now() - this.asked < 3000;
    const check = (id) =>
      !u.checks
        ? null
        : u.checking && this.asked
          ? div().px(12).py(5).text_size(TEXT.field).text_color(t.dim).child("Checking\u2026")
          : asked && u.checked && !u.checking
            ? div().px(12).py(5).text_size(TEXT.field).text_color(t.ansi2).child("\u2713 Up to date")
            : this.button(t, id, "Check now", (_e, cx) => {
                this.asked = Date.now();
                run("app.check_updates");
                cx.notify();
              });
    const primary = (id, label, f) =>
      div().id(id).px(12).py(5).rounded(RADIUS.control).cursor_pointer().bg(t.accent).text_color(t.accent_foreground).text_size(TEXT.field).font_semibold().hover((s) => s.opacity(0.9)).on_click(f).child(label);
    const app = !u.app.updates
      ? ["A build from source: it updates with git, not here.", null]
      : u.app.ready
        ? [`${u.app.ready} is ready. Restart to switch now; it also switches when you quit.`, primary("st-app-update", "Restart to update", () => run("app.update"))]
        : [withdrawnHere(u) && u.checked && !u.checking ? `Waiting for the next stable.${checked}` : result, check("st-check-app")];
    const c = u.core;
    const core = c.managed
      ? [`Managed by ${c.managed}: update it there.${c.ready ? ` ${c.ready} is available.` : ""}`, u.checks ? check("st-check-core") : null]
      : c.updating
        ? ["Updating\u2026 your terminals keep running.", null]
        : c.error
          ? [`The update failed: ${c.error}`, primary("st-core-retry", "Try again", () => run("app.update_core"))]
          : c.ready
            ? [`${c.ready} is ready. Your terminals keep running through it.`, primary("st-core-update", "Update herdr-core", () => run("app.update_core"))]
            : u.checks
              ? [result, check("st-check-core")]
              : ["Not checked: a build from source looks for no updates.", null];
    const d = u.daemon;
    const daemon = d.state === "connected"
      ? d.newer
        ? `Running ${d.version}, newer than this app. Ktrlr uses it and leaves it running; update Ktrlr to match.`
        : d.replaced
          ? `Running. Ktrlr replaced the older ${d.replaced} when it started.`
          : "Running."
      : d.state === "starting"
        ? "Starting\u2026"
        : `${d.error ?? "Not running."}${d.hint ? ` ${d.hint}` : ""}`;
    return v_flex().w_full().gap(GROUP_GAP)
      .child(this.group(t, "Channel", this.channelRows(t, u)))
      .child(this.group(t, "Versions", [
        this.row(t, `Ktrlr ${u.app.version}`, app[0], h_flex().max_w_full().flex_wrap().gap(8)
          .when(Boolean(app[1]), (el) => el.child(app[1]))),
        this.row(t, `herdr-core ${c.version ?? ""}`, core[0], core[1] ?? div()),
        this.row(t, `ktrl daemon ${d.version ?? ""}`, daemon, div()),
      ], "Ktrlr looks for updates every hour and tells you in the corner. herdr-core runs your terminals, so they keep running through its updates. The ktrl daemon keeps tasks for the app, the ktrl command and agents; Ktrlr starts it and updates it with the app, and it keeps running when Ktrlr quits."))
      .child(this.group(t, "Daily count", [this.dailyCountRow(t, u)]));
  }

  // The daily active count (settings.json `updates.daily_count`, src/daily_count.rs, t-c8v1udtj). On when the key is
  // unset, so turning it back on deletes the key. A build from source never sends: the switch stays, faded.
  dailyCountRow(t, u) {
    const count = u.daily_count ?? { sends: false, off: null };
    const on = this.person?.updates?.daily_count !== false;
    const what = "Once a day, this app's version, OS, architecture and channel go to ktrlr's own Plausible, so we can count active installs. No id, name, path or repo.";
    const state = !u.app.updates
      ? "A build from source never sends it."
      : count.off
          ? `Off for this run: ${count.off}.`
          : null;
    const about = v_flex().gap(2)
      .child(div().child(state ? `${what} ${state}` : what))
      .child(div().id("st-daily-count-doc").text_color(t.accent).cursor_pointer().hover((s) => s.underline()).on_click((_e, cx) => cx.open_url(DAILY_COUNT_DOC)).child("What is sent"));
    const toggle = this.toggle(t, "st-daily-count", on, (_e, cx) =>
      this.change((p) => {
        const updates = { ...(p.updates ?? {}) };
        if (updates.daily_count === false) delete updates.daily_count;
        else updates.daily_count = false;
        if (Object.keys(updates).length) p.updates = updates;
        else delete p.updates;
      }, cx), !u.app.updates);
    const control = u.app.updates ? toggle : div().tooltip("A build from source never sends it").child(toggle);
    return this.row(t, "Send a daily count", about, control).id("st-daily-count");
  }


  // The release channel (settings.json `updates.channel`, t-nularfv5). The app never installs an
  // older version, so a row says when this build is ahead of its channel or the channel has no
  // release yet; nothing to press there, only to wait.
  channelRows(t, u) {
    const chosen = this.person?.updates?.channel ?? "stable";
    const spec = shell().status.channel;
    const pick = "st-channel";
    const { open, trigger } = this.pickerButton(t, pick, spec[chosen].label, !u.app.updates);
    const choices = CHANNELS.map((c) => [c, v_flex().gap(1)
      .child(div().text_size(TEXT.field).child(spec[c].label))
      .child(div().text_size(TEXT.detail).text_color(t.dim).child(CHANNEL_ABOUT[c])), (cx) => this.selectChannel(c, chosen, cx), c === chosen]);
    // An element goes into one parent: a source build wraps the trigger faded, an installed one hangs the list from it.
    const control = u.app.updates
      ? Popup.new(`${pick}-popover`, trigger).when(open, (el) => el.content(this.pickerList(t, pick, choices, null)))
      : div().tooltip("A build from source has no channel").opacity(FADE.disabled).child(trigger);
    const title = h_flex().gap(8).items_center().child("Channel")
      .child(Chip.new("st-channel-chip", { label: spec[chosen].label, tone: spec[chosen].tone }));
    const rows = [this.row(t, title, u.app.updates ? CHANNEL_ABOUT[chosen] : "A build from source: it updates with git, not from a channel.", control)];
    // What the last check found, once it looked at the channel chosen now.
    const seen = u.channel?.name === chosen ? u.channel : null;
    const pulled = u.app.updates ? withdrawnHere(u) : null;
    if (pulled) {
      // Mockup D: nothing to press. stable.json points back at an older build and the app never moves back,
      // so this install takes the next stable when it ships.
      rows.push(this.row(t, `${u.app.version} was withdrawn`, `${pulled.reason} Ktrlr stays on ${u.app.version} and takes the next ${spec[chosen].label.toLowerCase()} release when it ships.`, div())
        .id("st-channel-withdrawn").bg(tint(t[LEVEL.error.token], "wash")));
    } else if (u.app.updates && seen?.missing) {
      rows.push(this.row(t, `No ${spec[chosen].label.toLowerCase()} release yet`, `Ktrlr stays on ${u.app.version} until the first one comes out.`, div()).id("st-channel-missing"));
    } else if (u.app.updates && seen?.version && versionAbove(u.app.version, seen.version)) {
      rows.push(this.row(t, `You're ahead of ${spec[chosen].label.toLowerCase()}`, `Ktrlr stays on ${u.app.version} and takes the first ${spec[chosen].label.toLowerCase()} release after it. ${spec[chosen].label} is ${seen.version} now.`, div()).id("st-channel-ahead"));
    }
    // Mockup A: the problems known in the version this install runs or is about to run.
    const issues = seen?.version && [u.app.version, u.app.ready].includes(seen.version) ? seen.known_issues ?? [] : [];
    if (u.app.updates && issues.length) {
      const open = Boolean(this.issuesOpen);
      const more = issues.length > 1
        ? this.button(t, "st-channel-issues-show", open ? "Hide" : "Show", (_e, cx) => { this.issuesOpen = !open; cx.notify(); })
        : div();
      const about = open
        ? v_flex().gap(2).children(issues.map((issue, i) => div().id(`st-channel-issue-${i}`).child(`${issue.title} (${issue.task})`)))
        : `${issues.length} in ${seen.version}: ${issues[0].title}`;
      rows.push(this.row(t, "Known issues", about, more).id("st-channel-issues"));
    }
    return rows;
  }

  selectChannel(channel, chosen, cx) {
    this.picking = null;
    this.handle.focus();
    if (channel === chosen && this.person?.updates?.channel) return cx.notify();
    // The checker reads the channel from settings.json, so it looks again once the file says so.
    cx.spawn(async (cx) => {
      const failed = await this.save((p) => {
        p.updates = { ...(p.updates ?? {}), channel };
      });
      if (failed) notify({ ...failed, level: "needs" });
      else {
        run("app.check_updates");
        // Stable shows a stable's merged notes and dev each release, so the list follows the channel.
        this.releases = null;
        this.loadReleaseNotes(cx);
      }
      cx.notify();
    });
  }

  // Once per Settings: the notes don't change while it is open. Never blocks the page: it draws a quiet line until they come.
  loadReleaseNotes(cx) {
    if (this.releases) return;
    this.releases = { loading: true };
    cx.spawn(async (cx) => {
      try {
        this.releases = { notes: await releaseNotes() };
      } catch (e) {
        this.releases = { error: String(e?.message ?? e) };
      }
      cx.notify();
    });
  }

  // Every release, newest first: the running one marked, the ones past it (an update waiting) tinted.
  releaseNotesBlock(t, cx) {
    const r = this.releases;
    // After the notes come, not on the first frame: before the page has a layout there is nothing to scroll to.
    if (this.revealNotes && r?.notes) {
      this.revealNotes = false;
      this.bodyScroll.scroll_to_item(1, "top");
    }
    const quiet = (id, text, color = t.dim) => div().id(id).px(2).py(4).text_size(TEXT.body).text_color(color).child(text);
    const block = v_flex().id("st-release-notes").w_full().child(this.heading(t, "Release notes"));
    if (!r || r.loading) return block.child(quiet("st-releases-loading", "Reading the release notes\u2026"));
    if (r.error) return block.child(quiet("st-releases-error", `Couldn't read the release notes: ${r.error}`, t.danger));
    if (!r.notes.length) return block.child(quiet("st-releases-empty", "This build has no release notes."));
    const shown = r.notes.slice(0, this.releasesShown);
    const mark = (note) => note.state === "installed"
      ? Chip.new(`st-release-installed-${note.version}`, { label: "Installed", tone: "success" })
      : note.state === "newer" ? Chip.new(`st-release-newer-${note.version}`, { label: "Newer", tone: "accent" }) : null;
    const onSizeChange = (size, cx) => {
      if (size.width === this.releasesWidth) return;
      this.releasesWidth = size.width;
      cx.notify();
    };
    // The stable releases whose dev releases are unfolded.
    const devOpen = (this.devOpen ??= new Set());
    const rows = shown.map((note) => {
      const dev = devReleases(t, note, { open: devOpen.has(note.version), width: this.releasesWidth, onToggle: (open, cx) => {
        if (open) devOpen.add(note.version);
        else devOpen.delete(note.version);
        cx.notify();
      } });
      return v_flex()
        .id(`st-release-${note.version}`)
        .w_full().px(SETTING.padX).py(16).gap(14)
        .when(note.state === "newer", (el) => el.bg(tint(t.accent, "wash")))
        .child(versionHeader(t, note, mark(note)))
        .child(releaseItems(t, note, { width: this.releasesWidth, onSizeChange }))
        .when(!!dev, (el) => el.child(dev));
    });
    block.child(this.card(t, rows));
    const left = r.notes.length - shown.length;
    if (left > 0) {
      block.child(h_flex().pt(10).child(this.button(t, "st-releases-more", `Show older releases (${left})`, (_e, cx) => {
        this.releasesShown += RELEASES_MORE;
        cx.notify();
      })));
    }
    return block;
  }

  // Features -------------------------------------------------------------

  featureToggles(t) {
    // Experimental features will change: the badge says so next to the name.
    const named = (f) =>
      !f.experimental
        ? f.title
        : h_flex()
            .gap(8)
            .items_center()
            .child(f.title)
            .child(
              div()
                .id(`st-experimental-${f.id}`)
                .flex_none()
                .px(7)
                .h(20)
                .flex()
                .items_center()
                .rounded(RADIUS.md)
                .border_1()
                .border_color(t.border)
                .text_size(TEXT.detail)
                .text_color(t.muted)
                .child("Experimental"),
            );
    const rows = features().map((f) =>
      this.row(t, named(f), f.about, this.toggle(t, `st-feature-${f.id}`, f.enabled, () => run("feature.set", { id: f.id, enabled: !f.enabled }))),
    );
    return this.group(t, "Features", rows, "Turn on what you use. What a feature adds shows or goes at once; agents can use every feature either way.");
  }

  // ----------------------------------------------------------------------

  open(id, cx) {
    this.section = id;
    this.picking = null;
    this.machineEdit = null;
    this.reveal = null;
    this.flash = null;
    this.handle.focus();
    if (id === "setup") this.runSetupChecks(cx);
    if (id === "config") this.loadConfig(this.configMachine, cx);
    if (id === "agents") this.loadAgentViews(this.agentsMachine, cx);
    if (id === "updates") this.loadReleaseNotes(cx);
    if (pluginsShown(id)) {
      this.installConfirm = null;
      this.inputEdit = null;
      this.loadPlugins(cx);
    }
    if (id === "machines") cx.spawn(async (cx) => { await this.loadHostFacts(); cx.notify(); });
    cx.notify();
  }

  // Up and Down walk every shown page across the groups, stopping at the ends, while no field has the keyboard.
  step(by, cx) {
    const ids = this.navIds();
    const at = ids.indexOf(this.section);
    // A page the filter hides: Down starts at the first shown page, Up at the last.
    const next = at < 0 ? ids[by > 0 ? 0 : ids.length - 1] : ids[Math.min(ids.length - 1, Math.max(0, at + by))];
    if (next && next !== this.section) this.open(next, cx);
    cx.stop_propagation();
  }

  // A new filter takes a fresh set of plugin entries; only a switch flipped while it stays keeps a faded one.
  setNavQuery(query, cx) {
    if (query === this.navText()) return;
    this.navQuery = query;
    this.navPlugins = null;
    cx.notify();
  }

  clearNavFilter(cx) {
    this.navFilter?.set_value("");
    this.setNavQuery("", cx);
    this.handle.focus();
  }

  // Views built without init (the script tests) have no query yet.
  navText() {
    return this.navQuery ?? "";
  }

  navMatches(...texts) {
    const q = this.navText().trim().toLowerCase();
    return !q || texts.some((x) => x.toLowerCase().includes(q));
  }

  // The nav's groups with the pages the filter keeps; a group with none goes, heading and all.
  navGroups() {
    const entries = this.pluginEntries();
    return shownGroups().map((g) => ({
      ...g,
      items: g.sections.flatMap((s) => [
        ...(this.navMatches(s.title, s.id) ? [{ id: s.id, section: s }] : []),
        ...(s.id === "plugins" ? entries.filter((e) => this.navMatches(e.label, e.id)).map((e) => ({ id: `plugin:${e.id}`, entry: e })) : []),
      ]),
    })).filter((g) => g.items.length);
  }

  // Every page the nav shows, in its order: a plugin's page comes right after All plugins.
  navIds() {
    return this.navGroups().flatMap((g) => g.items.map((i) => i.id));
  }

  // What a plugin's entry counts: its problems on every machine, and what waits for a yes (new plugin copies and new jobs).
  pluginCounts(id) {
    const data = this.pluginData;
    const rows = this.pluginRowsOf(data, id);
    return {
      problems: rows.reduce((n, r) => n + r.problems.length, 0),
      // A copy with a problem counts once, as a problem, as Needs you lists it.
      waiting: rows.filter((r) => r.new && !r.enabled && !r.problems.length).length + (data?.jobs ?? []).filter((j) => j.plugin === id && j.new && !j.on).length,
    };
  }

  // A count in a status's colour: problems in the error tone, things that wait in the needs tone.
  countBadge(t, id, count, token) {
    const color = t[token];
    return h_flex().id(id).flex_none().h(16).min_w(16).px(5).justify_center().items_center().rounded_full().bg(color)
      .text_size(TEXT.caption).font_semibold().text_color(inkOn(color)).child(String(count));
  }

  countBadges(t, id, { problems, waiting }) {
    return h_flex().flex_none().gap(4).items_center()
      .when(problems > 0, (el) => el.child(this.countBadge(t, `${id}-problems`, problems, LEVEL.error.token)))
      .when(waiting > 0, (el) => el.child(this.countBadge(t, `${id}-waiting`, waiting, LEVEL.needs.token)));
  }

  navRow(t, id, on, label, icon, tip = null) {
    return h_flex()
      .id(`st-s-${id}`)
      .relative()
      .gap(10)
      .px(20)
      .py(7)
      .items_center()
      .cursor_pointer()
      // ui::quiet_selection, as every tree: the focus bar, the row_step surface and focus text.
      .when(on, (el) => el.bg(t.row_step).child(div().absolute().left(0).top(0).bottom(0).w(2).bg(t.focus)))
      .hover((st) => st.bg(t.row_step))
      .on_click((_e, cx) => this.open(id, cx))
      .when(Boolean(tip), (el) => el.tooltip(tip))
      // A plugin's entry has no icon; its name lines up with the page names above it.
      .child(icon ? svg(I(icon)).size(15).flex_none().text_color(on ? t.focus : t.dim) : div().w(15).flex_none())
      .child(div().flex_1().min_w(0).truncate().text_size(TEXT.field).text_color(on ? t.focus : t.muted).child(label));
  }

  // The filter over every page, in the sidebar's row style. It stays put; the page list scrolls under it.
  navFilterRow(t) {
    const typed = this.navText().length > 0;
    return h_flex().id("st-nav-filter").flex_none().w_full().h(BAR).px(16).gap(8).items_center().border_b(1).border_color(t.border)
      .child(svg("icons/ui/search.svg").size(ICON.header).flex_none().text_color(t.dim))
      .child(div().flex_1().min_w(0).text_size(TEXT.field).text_color(t.foreground).child(Input.new(this.navFilter).w_full()))
      // The X keeps its place while there is nothing to clear.
      .child(div().id("st-nav-filter-clear").flex_none().opacity(typed ? 1 : 0)
        .when(typed, (el) => el.cursor_pointer().tooltip("Clear the filter (Esc)").on_click((_e, cx) => this.clearNavFilter(cx)))
        .child(svg("icons/ui/x.svg").size(ICON.header).text_color(t.dim)));
  }

  // The page list: a heading per group, then its pages. The Plugins group lists a page per plugin under All plugins.
  // `pulled`: the running version was withdrawn from its channel, so the Updates dot turns to the error tone.
  navList(t, waiting, pulled = false) {
    const page = pluginPageId(this.section);
    const listed = this.pluginEntries().some((e) => e.id === page);
    const groups = this.navGroups();
    const total = this.pluginEntries().map((e) => this.pluginCounts(e.id)).reduce((a, c) => ({ problems: a.problems + c.problems, waiting: a.waiting + c.waiting }), { problems: 0, waiting: 0 });
    return v_flex()
      .min_h_full()
      .py(10)
      .gap(2)
      .child(div().px(20).pt(6).pb(12).text_size(TEXT.heading).font_semibold().text_color(t.foreground).child("Settings"))
      .when(!groups.length, (el) => el.child(div().id("st-nav-none").px(20).py(7).text_size(TEXT.body).text_color(t.dim).child("No page matches.")))
      .children(groups.map((g) => v_flex()
        .id(`st-g-${g.id}`)
        .gap(2)
        .child(h_flex().px(20).pr(16).pt(10).pb(4).gap(8).items_center()
          .child(div().flex_1().min_w(0).child(SectionLabel.new(`st-gh-${g.id}`, { text: g.title })))
          .when(g.id === "plugins", (el) => el.child(this.countBadges(t, "st-nav-count-plugins", total))))
        .children(g.items.map((item) => {
          if (item.entry) {
            const e = item.entry;
            return this.navRow(t, item.id, e.id === page, this.pluginName(t, e.id), null, this.pluginTip(e.id))
              .pr(16)
              .child(this.countBadges(t, `st-nav-count-${e.id}`, this.pluginCounts(e.id)))
              .when(e.faded, (el) => el.opacity(FADE.inactive).tooltip("Off on every machine now. It leaves this list the next time Settings opens."));
          }
          const s = item.section;
          // Browse sources, and a plugin page with no entry of its own (off everywhere), keep All plugins selected.
          const on = s.id === this.section || (s.id === "plugins" && ((Boolean(page) && !listed) || this.section === BROWSE));
          return this.navRow(t, s.id, on, s.title, s.icon)
            .when(s.id === "updates" && (waiting || pulled), (el) => el.child(div().id("st-nav-updates-dot").w(7).h(7).rounded(RADIUS.sm).bg(pulled ? t[LEVEL.error.token] : t.accent)));
        }))));
  }

  // The nav's own name for the open page, so the strip and the nav entry never differ.
  sectionTitle() {
    const page = pluginPageId(this.section);
    if (page && this.pluginEntries().some((e) => e.id === page)) return this.pluginLabel(page);
    if (this.section === BROWSE) return "Browse sources";
    return SECTIONS.find((s) => s.id === this.section)?.title ?? SECTIONS.find((s) => s.id === "plugins").title;
  }

  headerStrip(t) {
    return h_flex().id("st-header").flex_none().w_full().h(BAR).px(28).items_center().border_b(1).border_color(t.border)
      .child(div().id("st-header-title").min_w(0).truncate().text_size(TEXT.heading).font_semibold().text_color(t.foreground).child(this.sectionTitle()));
  }

  typesIntoFilter(e) {
    const m = e.modifiers ?? {};
    return !this.picking && this.handle.is_focused() && typeof e.key_char === "string" && e.key_char.length === 1 && e.key_char.trim() !== ""
      && !m.control && !m.alt && !m.platform && !m.function;
  }

  render(cx) {
    const t = theme();
    const u = updates();
    const waiting = Boolean(u.app.ready || (u.core.ready && !u.core.managed));
    const pulled = u.app.updates && Boolean(withdrawnHere(u));
    const viewport = globalThis.window.viewport_size();
    const zoom = settings().zoom;
    const compact = viewport.width / zoom < 700;
    this.keepPluginsFresh(cx);
    const nav = this.navList(t, waiting, pulled);
    const pieces = this.pagePieces(t, cx);
    return h_flex()
      .id("settings")
      // The theme's own page colour under Settings, its bars' colour under the list of sections, and the
      // floating surface for the cards, not the dialog frame's popover under everything.
      .bg(t.surface)
      .track_focus(this.handle)
      .when(Boolean(this.picking), (el) => el.on_action("overlay.close", (_e, cx) => {
        this.picking = null;
        this.handle.focus();
        cx.stop_propagation();
        cx.notify();
      }))
      // The dialog's size is the app's (app.settings): a share of the window, held in bounds.
      .size_full()
      .min_h(0)
      .relative()
      .on_size_change(({ width }) => { this.nav.width(width / zoom); })
      .on_window_mouse_move((e, cx) => this.nav.move(e, cx))
      .on_window_mouse_up("left", (_e, cx) => this.nav.up(cx))
      .items_start()
      .on_key_down((e, cx) => {
        const k = e.key;
        if (this.machineEdit || this.inputEdit) {
          if (k === "escape") { this.machineEdit = null; this.inputEdit = null; }
          else return;
          this.handle.focus();
          cx.stop_propagation();
          cx.notify();
          return;
        }
        const navKeys = !this.picking && (this.handle.is_focused() || this.navFilterFocused);
        if (k === "escape") {
          if (this.picking) this.picking = null;
          else if (this.navText() || this.navFilterFocused) this.clearNavFilter(cx);
          else if (this.browseFocused) this.browseFocused = false;
          else if (this.collectionAdd) this.closeCollectionAdd();
          else return this.close();
          this.handle.focus();
        } else if ((k === "up" || k === "down") && navKeys) {
          return this.step(k === "down" ? 1 : -1, cx);
        } else if (this.typesIntoFilter(e)) {
          // Typing while the nav has the keyboard filters it.
          const query = this.navText() + e.key_char;
          this.navFilter.set_value(query);
          this.setNavQuery(query, cx);
          this.navFilter.focus();
        } else return;
        cx.stop_propagation();
        cx.notify();
      })
      .child(v_flex()
        .id("st-nav")
        .flex_none()
        .w(this.nav.width())
        .h_full()
        .min_h(0)
        .border_r(1)
        .border_color(t.border)
        .bg(t.chrome)
        .child(this.navFilterRow(t))
        .child(div().id("st-nav-list").flex_1().min_h(0).overflow_y_scrollbar().child(nav)))
      .child(
        // A bar that always shows: the pages are taller than the dialog and
        // people should see that they scroll.
        v_flex()
          .flex_1()
          .min_w(0)
          .h_full()
          .child(this.headerStrip(t))
          .child(div().relative().flex_1().min_h(0).w_full()
          .child(
            div()
              .id("st-body")
              .size_full()
              .overflow_y_scroll()
              .track_scroll(this.bodyScroll)
              // Padding inside, not on the scroll area: there it counts as
              // content and a page that fits still shows a bar.
              .children(pieces.map((piece, i) =>
                div()
                  // Rows past this width read as two far-apart halves, label and control.
                  .max_w(PAGE_WIDTH)
                  .mx_auto()
                  .px(compact ? 14 : 28)
                  .pt(i === 0 ? (compact ? 16 : 22) : PIECE_GAP)
                  // Room under the last caption, so the end of a page never sits on the panel's edge.
                  .when(i === pieces.length - 1, (el) => el.pb(compact ? 32 : 44))
                  .child(piece))),
          )
          .child(Scrollbar.vertical("st-body").mode("always").absolute().inset_0())),
      )
      .child(this.nav.edge("st-nav-edge"));
  }
}
