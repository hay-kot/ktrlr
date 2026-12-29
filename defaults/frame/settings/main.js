// App-owned settings mod. Writes changes immediately; no Save step.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, Scrollbar, ScrollHandle, InputState, Input, Popup, Switch } from "gpui-base";
import { hc, exec, run, sharing, daemonMachines, daemonCall, knownAgents, openOverlay, theme, themes, colorProblems, features, fonts, updates, settings, layout, pages, layoutOptions, unavailableLayoutOptions, layouts, shared, appHome, readTextFile, writeTextFile, pickFiles, pickFolder, soundProblem, props, closeOverlay, notify, window, plugins, releaseNotes, tint, TagInput, SwitchFace, SectionLabel, Chip, inkOn, shell } from "ktrlr";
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
const PLUGIN_ANCHORS = ["problems", "jobs", "inputs", "bindings", "adds", "source"];
const PLUGIN_SECTION_TITLES = { inputs: "Inputs", bindings: "Inboxes and Drive", jobs: "Jobs", adds: "What it adds", source: "Version and source" };
// plugin.pieces kinds, in the daemon's order, as a row's chip reads them.
const PIECE_KIND_COLUMN = 96;
const PIECE_KINDS = { workspace: "Workspace", workflow: "Workflow", skill: "Skill", package: "Skill package", mcp: "MCP server", mod: "Mod", layout: "Layout", bin: "Command" };
// The connection strip under a page: shell::FOOTER, as Drive's strip under its tree.
const STRIP_HEIGHT = 32;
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
  { id: "sharing", title: "Sharing", icon: "icons/ui/share.svg", group: "machines" },
  { id: "features", title: "Features", icon: "layers", group: "core" },
  { id: "agents", title: "Agents", icon: "icons/ui/terminal.svg", group: "core" },
  { id: "drive", title: "Drive", icon: "drive", group: "core" },
  { id: "updates", title: "Updates", icon: "refresh", group: "system" },
  { id: "plugins", title: "Plugins", icon: "puzzle", group: "plugins" },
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
// app.settings' section for the Add plugin dialog: it opens over the Plugins page.
const ADD_PLUGIN = "plugins:add";
const ADD_WIDTH = 520;
// The column a plugin's switch has in the dialog's list, so names line up whether a row has a switch or not.
const ADD_SWITCH_SLOT = 40;
// Every page that shows plugin data: Plugins and each plugin's page.
const pluginsShown = (section) => section === "plugins" || pluginPageId(section) !== null;
// A core page's reveal target, so it never meets a plugin's id.
const corePage = (section) => `core:${section}`;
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
    always_show_needs_you: false,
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
    this.section = shownSections().some((s) => s.id === asked) || pluginPageId(asked) ? asked : asked === ADD_PLUGIN ? "plugins" : "setup";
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
    this.titleInput = InputState.new();
    this.titleInput.on("submit", (_e, cx) => this.saveTitle(cx));
    this.titleInput.on("blur", (_e, cx) => this.saveTitle(cx, true));
    this.titleEdit = null; // { machine, plugin, error, busy, refused } while a plugin page's title is a field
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
    this.sharingState = {}; // machine -> { settings, error, loading, token, pending } for the Sharing section
    this.sharingMachine = "local";
    this.sharingSeen = -1;
    // The machine each address field was focused on: a field that loses the keyboard saves to that machine, not to the one the page shows by then.
    this.sharingFocusMachine = {};
    // The two server addresses are typed in place and saved on Enter or when the field loses the keyboard.
    this.relayInput = InputState.new({ placeholder: "https://relay.example.com" });
    this.codeServerInput = InputState.new({ placeholder: "wss://codes.example.com/codes" });
    for (const [field, key] of [[this.relayInput, "relay"], [this.codeServerInput, "code_server"]]) {
      field.on("submit", (_e, cx) => this.saveSharingServer(key, cx));
      field.on("focus", (_e, cx) => this.focusSharingField(key, cx));
      field.on("blur", (_e, cx) => this.blurSharingField(key, cx));
    }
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
    this.pluginsMachine = null; // the machine the Plugins page and the nav speak for, once picked
    // A link into a plugin page: { id, anchor }, until the page has drawn and scrolled to it. A plugin no machine has opens Plugins.
    this.reveal = null;
    this.flash = null; // { anchor, fading } of the section a link scrolled to, marked for a moment
    this.bodyScroll = ScrollHandle.new();
    this.releases = null; // { notes } or { error } once read, { loading } while reading; read when Updates first shows
    this.releasesShown = RELEASES_FIRST;
    this.releasesWidth = 0;
    this.addPlugin = null; // the Add plugin dialog while open: { step, machine, source, ref, catalog, chosen, follow, loading, busy, error, review }
    this.addToken = 0; // a read or install that finishes after the dialog moved on is dropped
    this.addAsk = false; // app.settings' source, read once the lists land
    this.addSourceField = InputState.new({ placeholder: "Git URL (https or ssh), github.com/owner/repo or folder" });
    this.addRefField = InputState.new({ placeholder: "Default branch" });
    for (const [field, focused] of [[this.addSourceField, "addSourceFocused"], [this.addRefField, "addRefFocused"]]) {
      field.on("focus", (_e, cx) => { this[focused] = true; cx.notify(); });
      field.on("blur", (_e, cx) => { this[focused] = false; cx.notify(); });
      field.on("change", (_e, cx) => cx.notify());
      field.on("submit", (_e, cx) => this.runAddPrimary(cx));
    }
    this.openAddFromProps(props());
    this.updatesChecking = false; // Check for updates is waiting on the machines
    const linked = pluginPageId(this.section);
    if (linked) {
      const { anchor, machine } = props() ?? {};
      if (machine) this.pluginMachine[linked] = machine;
      this.reveal = { id: linked, anchor: anchor ?? null };
    } else if (typeof props()?.anchor === "string" && props().anchor) {
      this.reveal = { id: corePage(this.section), anchor: props().anchor };
    }
    this.pieces = {}; // "machine/plugin" -> { pieces } or { error } once read, { loading } while reading; cleared when the plugins change
    this.jobPending = {}; // "machine/job" -> the state a job switch is going to
    this.installBusy = {}; // "machine/plugin" or "machine/source key" -> the action running on it
    this.trustOpen = {}; // "machine/source key" -> its trust card shows the launch commands
    this.installConfirm = null; // { key, action } of the installed plugin whose row asks before it acts
    this.retrust = {}; // "machine/plugin" -> { request, to, version } of an update that waits for its source's trust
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
    const filled = primary && !disabled;
    return h_flex()
      .id(id)
      .flex_none()
      .h(28)
      .px(12)
      .items_center()
      .rounded(RADIUS.control)
      .border_1()
      .border_color(filled ? t.primary : primary ? t.border : t.field_border)
      .when(primary, (el) => el.bg(filled ? t.primary : t.raised))
      .text_size(TEXT.field)
      .text_color(filled ? t.primary_foreground : disabled ? t.dim : t.foreground)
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
      .flex_none().cursor_pointer().rounded_full().p(1).border_1().border_color("#00000000")
      .focus((el) => el.border_color(t.focus))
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
      .border_color(open ? t.focus : t.field_border)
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
    return this.stacked(this.lookBlocks(t, cx));
  }

  // A page as its blocks, [anchor, element]: each is a direct child of the body, so app.settings' anchor can scroll one to the top.
  // An anchor is the group's id (its title as words joined by dashes); a block with none is an intro or a note.
  stacked(blocks) {
    return v_flex().w_full().gap(GROUP_GAP).children(blocks.map(([, el]) => el));
  }

  lookBlocks(t, cx) {
    const s = settings();
    const everyTheme = themes();
    const colorNotes = colorProblems();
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
    const pageOptions = this.pageOptions(t);
    return [
      pageOptions ? ["page", pageOptions] : null,
      ["theme", this.group(t, "Theme", [
        this.row(t, "Appearance", "Light or dark, or as your system is now.", this.appearancePicker(t, cx)),
        this.row(t, "Dark", null, this.themePicker(t, false, everyTheme)),
        this.row(t, "Light", null, this.themePicker(t, true, everyTheme)),
        ...colorNotes.map((note, i) => div().id(`st-color-problem-${i}`).w_full().px(SETTING.padX).py(SETTING.padY).text_size(TEXT.body).line_height(`${SETTING.aboutLine}px`).text_color(t.muted).child(note)),
      ], pages().some((p) => p.layout === shared("layout")) ? "For every page." : "For the layout you're in: each layout keeps its own light and dark theme.")],
      ["size-and-fonts", this.group(t, "Size and fonts", typography)],
      markdownRows.length > 0
        ? ["markdown-text-size", this.group(t, "Markdown text size", markdownRows, "The body text of each view; headings and code follow it. The reader's spacing and line length are in Settings > Drive.")]
        : null,
      features().some((f) => f.id === "conversation" && f.enabled)
        ? ["conversation", this.group(t, "Conversation", CONVERSATION.map((spec) => this.stepperRow(t, "st-conversation", ["conversation"], spec)), "The conversation view's column. A narrow pane uses its whole width.")]
        : null,
    ].filter(Boolean);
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
    return this.stacked(this.driveBlocks(t));
  }

  driveBlocks(t) {
    const reader = this.person.drive?.reader ?? {};
    const rows = DRIVE_READER.map((spec) => this.stepperRow(t, "st-drive", ["drive", "reader"], spec));
    const changed = DRIVE_READER.some(({ key }) => reader[key] !== undefined);
    return [
      ["reader", this.group(t, "Reader", rows, "How Drive shows a document. Changes show at once in open documents.")],
      [null, h_flex().child(
        this.button(t, "st-drive-reset", "Reset to defaults", (_e, cx) => this.change((q) => {
          if (q.drive) delete q.drive.reader;
          if (q.drive && Object.keys(q.drive).length === 0) delete q.drive;
        }, cx), !changed),
      )],
    ];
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
    if (this.section === "sharing") this.loadSharing(this.sharingMachine, cx);
    if (this.section === "features") this.loadSharing("local", cx);
    if (this.section === "updates") this.loadReleaseNotes(cx);
    // The nav lists plugins on every page, so they are read whatever page Settings opened on.
    this.loadPlugins(cx);
    if (this.addAsk) {
      this.addAsk = false;
      this.readCatalog(cx);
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

  // A link to a plugin that no machine has goes to Plugins instead of an empty page.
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

  // Called by the page with the sections it drew, in order. A plugin page has its header as the body's first child (offset 1);
  // a core page's blocks start at the top (offset 0).
  revealAnchor(id, shown, cx, offset = 1) {
    const want = this.reveal;
    if (want?.id !== id) return;
    this.reveal = null;
    // The machine's card is the header now: an old link to it lands at the top.
    if (want.anchor === "machine") {
      this.bodyScroll.scroll_to_item(0, "top");
      return;
    }
    const at = want.anchor ? shown.indexOf(want.anchor) : -1;
    if (at < 0) return;
    this.bodyScroll.scroll_to_item(at + offset, "top");
    // The release notes are ~170 entries tall: a ring around them marks nothing.
    if (want.anchor === "notes") return;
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
      .flex_none().rounded_full().p(1).border_1().border_color("#00000000")
      .when(!off, (el) => el.cursor_pointer().focus((s) => s.border_color(t.focus)))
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

  // Every plugin has a nav entry, on or off, so the nav doesn't change with the machine picker (Hayden, Q9). The built-in plugin has
  // nothing to set, so it gets one only with a problem.
  pluginEntryIds(data) {
    const ids = [...new Set(data.plugins.map((p) => p.name))].filter((id) => {
      const rows = this.pluginRowsOf(data, id);
      return rows.some((r) => r.origin !== "built-in") || rows.some((r) => r.problems.length);
    });
    const label = (id) => this.pluginLabel(id, data);
    return ids.sort((a, b) => label(a).localeCompare(label(b), undefined, { sensitivity: "base" }) || a.localeCompare(b));
  }

  // The nav's plugin entries, faded while off on the machine the Plugins page shows.
  pluginEntries() {
    const data = this.pluginData;
    if (!data) return [];
    const machine = this.pluginsOn(data);
    return this.pluginEntryIds(data).map((id) => {
      const row = this.pluginRowsOf(data, id).find((r) => r.machine === machine);
      return { id, label: this.pluginLabel(id), faded: !row?.enabled };
    });
  }

  // Read again once when the daemon says something changed; no timer.
  keepPluginsFresh(cx) {
    if (this.pluginsSeen !== plugins().changed) this.loadPlugins(cx);
  }

  // `notLoaded`: the page header's switch, which also fades for a plugin that didn't load: can_toggle stays true then (it may still
  // be switched off), but a switch on a plugin that isn't running reads as working when it isn't.
  pluginSwitch(t, row, down, notLoaded = false) {
    const key = `${row.machine}/${row.name}`;
    const id = `st-plugin-${key}`;
    const pending = key in this.pluginPending;
    if (!row.can_toggle && row.origin === "built-in") return div().id(id).flex_none().text_size(TEXT.body).text_color(t.dim).child("Always on");
    const why = down
      ? "This machine isn't reachable now"
      : notLoaded && row.state === "problem" ? "Not loaded: fix the problem first"
      : !row.can_toggle ? (notLoaded ? "Not loaded: fix the problem first" : `Can't be switched on until its problem is fixed${row.problems[0] ? `: ${row.problems[0].message}` : ""}`) : null;
    const on = pending ? this.pluginPending[key] : row.enabled;
    const off = Boolean(why) || pending;
    const sw = Switch.new(id).checked(on).disabled(off)
      .on_change((_next, cx) => this.togglePlugin(row, cx))
      .flex_none().rounded_full().p(1).border_1().border_color("#00000000")
      .when(!off, (el) => el.cursor_pointer().focus((s) => s.border_color(t.focus)))
      .child(SwitchFace.new(`${id}-face`, { on }));
    return div().id(`${id}-slot`).flex_none().when(off, (el) => el.opacity(pending ? FADE.inactive : FADE.disabled)).when(Boolean(why), (el) => el.tooltip(why)).child(sw);
  }

  // An installed copy's source, and the question its Update or Remove asks before it acts.
  installedAbout(t, row) {
    const update = row.installed.update;
    const key = `${row.machine}/${row.name}`;
    const asked = row.installed.untrusted ? this.retrust[key] : null;
    const line = (id, text, color) => div().id(id).text_size(TEXT.body).line_height("17px").text_color(color).child(text);
    return v_flex().gap(2)
      .child(div().id(`st-plugin-from-${row.machine}-${row.name}`).text_size(TEXT.body).line_height("17px").text_color(t.dim).child(this.installedFrom(row.installed)))
      .when(Boolean(update), (el) => el.child(h_flex().pt(2).child(Chip.new(`st-plugin-avail-${row.machine}-${row.name}`, { label: this.updateText(update), tone: "accent" }))))
      .when(Boolean(this.confirming(row)), (el) => el.child(div().id(`st-plugin-ask-${row.machine}-${row.name}`).text_size(TEXT.body).line_height("17px").text_color(t.foreground).child(this.confirmText(row))))
      .when(Boolean(row.installed.untrusted) && !asked, (el) => el.child(line(`st-plugin-untrusted-${key}`, `${this.machineLabel(row.machine)} no longer trusts this source, so updates wait. Review the update to trust it again.`, t.muted)))
      .when(Boolean(asked), (el) => el.child(v_flex().id(`st-plugin-retrust-${key}`).pt(4).gap(2)
        .child(line(`st-plugin-retrust-head-${key}`, `Trusting ${row.installed.source} on ${this.machineInText(row.machine)} updates ${row.name}${asked.to ? ` to ${asked.to}` : ""}. It adds:`, t.foreground))
        .children(this.trustLines(t, `st-plugin-retrust-adds-${key}`, asked.request.adds ?? {}))
        .when(Boolean(asked.request.adds?.summary?.commands?.length), (el) => el.child(this.trustDetails(t, `retrust-${key}`, [{ plugin: row.name, adds: asked.request.adds }])))));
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
    // An update from a source the machine no longer trusts only reads what it would add, so it stops nothing yet.
    const reads = action === "update" && row.installed?.untrusted;
    if (action === "remove" || (live && !reads)) {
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
    const stop = !row.installed?.untrusted && (row.installed?.live_chats?.length ?? 0) > 0;
    cx.spawn(async (cx) => {
      const answer = await daemonCall(action === "update" ? "plugin.update" : "plugin.remove", { machine: row.machine, plugin: row.name, stop, ...(version ? { version } : {}), ...(action === "update" && row.installed?.untrusted ? { review: true } : {}) });
      await this.refreshPlugins();
      delete this.installBusy[key];
      if (!answer.ok) this.refusedToast(action, answer);
      else if (answer.result?.needs_trust) this.retrust[key] = { request: answer.result.needs_trust, to: answer.result.to ?? null, version };
      else if (action === "update") this.updatedToast(row, answer.result);
      cx.notify();
    });
  }

  refusedToast(action, answer) {
    const { message = "The daemon refused.", hint = "" } = answer.error ?? {};
    notify({ title: action === "update" ? "Couldn't update the plugin" : "Couldn't remove the plugin", body: [message, hint].filter(Boolean).map((line) => (/[.!?]$/.test(line) ? line : `${line}.`)).join(" "), level: "needs" });
  }

  updatedToast(row, r) {
    const where = row.machine === "local" ? "" : ` on ${row.machine}`;
    notify(r.changed
      ? { title: `Updated ${row.name}${where}`, body: r.from && r.to && r.from !== r.to ? `${r.from} to ${r.to}.` : "It has the source's newest files.", level: "success" }
      : { title: `${row.name} is up to date${where}`, body: r.to ? `It stays at ${r.to}.` : "Nothing changed.", level: "info" });
  }

  // The person read what the update adds: trust the source and update to exactly that copy (the digest), stopping live chats as the
  // button said. A source that changed since is refused, and the card goes so the next Review reads it again.
  retrustAndUpdate(row, cx) {
    const key = `${row.machine}/${row.name}`;
    const asked = this.retrust[key];
    if (!asked || key in this.installBusy) return;
    this.installBusy[key] = "update";
    cx.notify();
    const stop = (row.installed?.live_chats?.length ?? 0) > 0;
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin.update", { machine: row.machine, plugin: row.name, stop, trust: true, digest: asked.request.digest, ...(asked.version ? { version: asked.version } : {}) });
      delete this.retrust[key];
      await this.refreshPlugins();
      delete this.installBusy[key];
      if (!answer.ok) this.refusedToast("update", answer);
      else this.updatedToast(row, answer.result);
      cx.notify();
    });
  }

  installedControls(t, row, down, withSwitch = true) {
    const key = `${row.machine}/${row.name}`;
    const busy = this.installBusy[key];
    const asking = this.confirming(row);
    // A source trusted elsewhere since the review needs no card: its digest would be old.
    const asked = row.installed?.untrusted ? this.retrust[key] : null;
    if (asked) {
      const live = row.installed?.live_chats?.length ?? 0;
      return h_flex().flex_none().gap(8).items_center()
        .child(this.button(t, `st-plugin-retrust-cancel-${key}`, "Cancel", (_e, cx) => { delete this.retrust[key]; cx.notify(); }, Boolean(busy)))
        .child(this.button(t, `st-plugin-retrust-go-${key}`, busy ? "Updating..." : live ? "Trust, stop chats and update" : "Trust and update", (_e, cx) => this.retrustAndUpdate(row, cx), Boolean(busy), true));
    }
    if (asking) {
      return h_flex().flex_none().gap(8).items_center()
        .child(this.button(t, `st-plugin-cancel-${key}`, "Cancel", (_e, cx) => { this.installConfirm = null; cx.notify(); }))
        .child(this.button(t, `st-plugin-go-${key}`, asking === "update" ? "Stop chats and update" : "Remove", (_e, cx) => this.runInstalled(row, asking, cx, this.installConfirm?.version ?? null), false, true));
    }
    const off = down || Boolean(busy);
    return h_flex().flex_none().gap(8).items_center()
      .child(this.versionPicker(t, row, off))
      .child(this.button(t, `st-plugin-update-${key}`, busy === "update" ? (row.installed?.untrusted ? "Reading..." : "Updating...") : row.installed?.untrusted ? "Review update" : "Update", (_e, cx) => this.askInstalled(row, "update", cx), off))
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
        .flex_none().rounded_full().p(1).border_1().border_color("#00000000")
        .when(!off, (el) => el.cursor_pointer().focus((s) => s.border_color(t.focus)))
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
      .child(Input.new(this.inputField).flex_1().min_w(0).h(32).px(10).rounded(RADIUS.control).border_1().border_color(this.inputFocused ? t.focus : t.field_border).bg(t.background).text_size(TEXT.field).text_color(t.foreground))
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
      .rounded(RADIUS.control).border_1().border_color(open ? t.focus : t.field_border)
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

  // A trusted source too: an install of another plugin can have trusted it, and that answered for nothing else.
  waitingSources(data) {
    return (data.sources ?? []).filter((s) => s.waiting?.length || s.pending?.length);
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

  // A Needs-you line's dot, level with the text's first line, then the sentence, then its one button.
  needLine(t, id, color, text, button, { tip = null, faded = false } = {}) {
    return h_flex().id(id).w_full().px(SETTING.padX).py(8).gap(10).items_start()
      .when(faded, (el) => el.opacity(FADE.inactive))
      .child(div().flex_none().h(SETTING.aboutLine + 2).flex().items_center().child(this.dot(t, color)))
      .child(div().id(`${id}-text`).flex_1().min_w(0).text_size(TEXT.body).line_height(`${SETTING.aboutLine + 2}px`).text_color(t.foreground)
        .when(Boolean(tip), (el) => el.tooltip(tip)).child(text))
      .when(Boolean(button), (el) => el.child(div().flex_none().child(button)));
  }

  // " on box" when the page spans several machines; one machine needs no name.
  onMachine(data, machine) {
    return data.machines.length > 1 ? ` on ${this.machineInText(machine)}` : "";
  }

  // One line per item, each with the one button that deals with it. A job's switch lives on its plugin's page, so its line says Show.
  needRow(t, need, data) {
    const down = this.downMachines(data);
    if (need.kind === "source") {
      const s = need.source;
      const key = `${s.machine}/${s.key}`;
      const count = (s.waiting?.length || s.pending?.length || 0);
      const text = `${s.name || s.key} wants to add ${count === 1 ? "a plugin" : `${count} plugins`}${this.onMachine(data, s.machine)}.`;
      return this.needLine(t, `st-need-s-${key}`, t[LEVEL.needs.token], text,
        this.button(t, `st-need-review-${key}`, "Review...", (_e, cx) => this.reviewSource(s, cx), down.has(s.machine)), { faded: down.has(s.machine) });
    }
    if (need.kind === "collection") {
      const c = need.collection;
      const key = `${c.machine}/${c.name}`;
      return this.needLine(t, `st-need-c-${key}`, t[LEVEL.error.token], `The ${c.name || "other"} folder${this.onMachine(data, c.machine)} has a problem: ${c.problems.map((p) => p.message).join(" ")}`, null);
    }
    if (need.kind === "job") {
      const j = need.job;
      const key = `${j.machine}/${j.job}`;
      const kind = j.kind === "workflow" ? "workflow" : "schedule";
      const text = j.plugin ? `${this.pluginLabel(j.plugin)} has a new ${kind}${this.onMachine(data, j.machine)}, ${j.title || j.job}: off until you turn it on.`
        : `New ${kind}${this.onMachine(data, j.machine)}, ${j.title || j.job}: off until you turn it on.`;
      const show = j.plugin ? this.button(t, `st-need-show-${key}`, "Show", (_e, cx) => this.openPluginOn(j.plugin, j.machine, cx, "jobs")) : null;
      return this.needLine(t, `st-need-j-${key}`, t[LEVEL.needs.token], text, show, { tip: this.jobReason(j), faded: down.has(j.machine) });
    }
    const r = need.row;
    const key = `${r.machine}/${r.name}`;
    if (need.kind === "plugin") {
      return this.needLine(t, `st-need-n-${key}`, t[LEVEL.needs.token], `${this.pluginLabel(r.name)} is new${this.onMachine(data, r.machine) || " here"}: off until you turn it on.`,
        this.button(t, `st-need-show-${key}`, "Show", (_e, cx) => this.openPluginOn(r.name, r.machine, cx)), { faded: down.has(r.machine) });
    }
    const first = r.problems[0];
    const more = r.problems.length - 1;
    const what = r.can_toggle ? "has a problem" : "doesn't load";
    const text = `${this.pluginLabel(r.name)} ${what}${this.onMachine(data, r.machine)}: ${first.piece ? `${first.piece}: ` : ""}${first.message}${more > 0 ? ` (${more} more)` : ""}`;
    return this.needLine(t, `st-need-p-${key}`, t[LEVEL.error.token], text,
      this.button(t, `st-need-open-${key}`, "Open", (_e, cx) => this.openPluginOn(r.name, r.machine, cx, first.section)));
  }

  // Gone, heading and all, when nothing waits (Hayden asked for the banner to leave when empty).
  needsBlock(t, data) {
    const needs = this.needs(data);
    if (!needs.length) return null;
    return v_flex().id("st-pblock-needs").w_full()
      .child(this.heading(t, "Needs you", needs.length))
      .child(this.card(t, needs.map((n) => this.needRow(t, n, data))));
  }

  // The machine the Plugins page, its switches and the nav's fading speak for: the one picked while the list has it, else this
  // computer, else the first machine that answers.
  pluginsOn(data) {
    const names = data.machines.map((m) => m.name);
    if (this.pluginsMachine && names.includes(this.pluginsMachine)) return this.pluginsMachine;
    const up = data.machines.filter((m) => m.state === "connected").map((m) => m.name);
    return names.includes("local") || !up.length ? "local" : up[0];
  }

  pickPluginsMachine(machine, cx) {
    this.pluginsMachine = machine;
    this.picking = null;
    this.handle.focus();
    cx.notify();
  }

  // "4 of 6 on" for a machine that answers, "Couldn't connect" for one that doesn't.
  machineCount(data, machine) {
    const m = data.machines.find((x) => x.name === machine);
    if (m && m.state !== "connected") return "Couldn't connect";
    const rows = data.plugins.filter((p) => p.machine === machine && p.origin !== "built-in");
    return `${rows.filter((r) => r.enabled).length} of ${rows.length} on`;
  }

  // One menu scopes every switch on the page; with one machine there is nothing to pick.
  pluginsMachinePicker(t, data) {
    if (data.machines.length < 2) return null;
    const machine = this.pluginsOn(data);
    const pick = "st-plugins-machine";
    const { open, trigger } = this.pickerButton(t, pick, this.machineLabel(machine), false);
    const choices = data.machines.map((m) => [m.name, `${this.machineLabel(m.name)} · ${this.machineCount(data, m.name)}`, (cx) => this.pickPluginsMachine(m.name, cx), m.name === machine]);
    return Popup.new(`${pick}-popover`, trigger).when(open, (el) => el.content(this.pickerList(t, pick, choices, null)));
  }

  pluginsHeader(t, data) {
    const machine = this.pluginsOn(data);
    return v_flex().id("st-plugins-header").w_full().gap(8).px(2)
      .child(h_flex().w_full().gap(8).items_center()
        .child(div().flex_1().min_w(0).text_size(TEXT.heading).font_semibold().text_color(t.foreground).child("Plugins"))
        .children([this.pluginsMachinePicker(t, data)].filter(Boolean))
        .child(this.button(t, "st-plugins-add", "Add plugin...", (_e, cx) => this.openAddPlugin(cx), false, true)))
      .child(div().id("st-plugins-rule").text_size(TEXT.body).line_height("17px").text_color(t.muted)
        .child(`Plugins from a source you haven't trusted stay off on ${this.machineInText(machine)}.`));
  }

  // The two words people see for where a plugin lives. Files, the CLI and the ops keep mine, collection and installed.
  originWord(origin) {
    return origin === "installed" ? "Git" : origin === "built-in" ? null : "Folder";
  }

  // One row per plugin id across machines; the row speaks for the picked machine.
  installedEntries(data) {
    const ids = [...new Set(data.plugins.map((p) => p.name))];
    const label = (id) => this.pluginLabel(id, data);
    const builtIn = (id) => this.pluginRowsOf(data, id).every((r) => r.origin === "built-in");
    return ids.sort((a, b) => Number(builtIn(a)) - Number(builtIn(b)) || label(a).localeCompare(label(b), undefined, { sensitivity: "base" }) || a.localeCompare(b))
      .map((id) => ({ id, rows: this.pluginRowsOf(data, id) }));
  }

  // The switch for the picked machine, top-aligned with the title. A plugin that machine lacks keeps its row and its switch, faded.
  installedSwitch(t, entry, machine, down) {
    const row = entry.rows.find((r) => r.machine === machine);
    if (row) return this.pluginSwitch(t, row, down.has(machine));
    const id = `st-plugin-${machine}/${entry.id}`;
    return div().id(`${id}-slot`).flex_none().opacity(FADE.disabled).tooltip(`Not on ${this.machineInText(machine)}`)
      .child(Switch.new(id).checked(false).disabled(true).flex_none().rounded_full().p(1).border_1().border_color("#00000000").child(SwitchFace.new(`${id}-face`, { on: false })));
  }

  installedRow(t, entry, machine, down) {
    const row = entry.rows.find((r) => r.machine === machine);
    const shown = row ?? entry.rows.find((r) => r.machine === "local") ?? entry.rows[0];
    const update = row?.installed?.update;
    const about = !row ? `Not on ${this.machineInText(machine)}.` : !row.can_toggle && row.origin !== "built-in" ? "Doesn't load. See Needs you." : shown.description;
    const title = h_flex().min_w(0).gap(8).items_center().flex_wrap()
      .child(div().text_size(TEXT.field).text_color(t.foreground).child(this.pluginName(t, entry.id)))
      .when(Boolean(shown.version), (el) => el.child(div().text_size(TEXT.body).text_color(t.dim).child(shown.version)))
      .when(Boolean(update), (el) => el.child(Chip.new(`st-plugin-avail-${entry.id}`, { label: this.updateText(update), tone: "accent" })))
      .when(Boolean(row?.installed?.untrusted), (el) => el.child(Chip.new(`st-plugin-untrusted-${entry.id}`, { label: "Source not trusted", tone: "neutral" })));
    const gear = div().id(`st-plugin-gear-${entry.id}`).flex_none().size(28).flex().items_center().justify_center().rounded(RADIUS.control)
      .cursor_pointer().hover((s) => s.bg(t.hover)).tooltip(`${this.pluginLabel(entry.id)} settings`)
      .on_click((_e, cx) => this.openPluginOn(entry.id, row ? machine : shown.machine, cx))
      .child(svg("icons/ui/settings.svg").size(ICON.row).text_color(t.muted));
    return h_flex().id(`st-plugin-row-${entry.id}`).w_full().min_h(SETTING.rowMin).px(SETTING.padX).py(SETTING.padY).gap(SETTING.gap).items_start()
      .child(v_flex().flex_1().min_w(0).gap(SETTING.textGap).when(!row || down.has(machine), (el) => el.opacity(FADE.inactive))
        .child(title)
        .when(Boolean(about), (el) => el.child(div().id(`st-plugin-about-${entry.id}`).truncate().text_size(TEXT.body).line_height(`${SETTING.aboutLine}px`).text_color(t.muted).child(about))))
      .child(h_flex().flex_none().gap(8).items_center().child(gear).child(this.installedSwitch(t, entry, machine, down)));
  }

  // Updates every installed plugin on the machine that has one waiting, one call each; a refusal (live chats) is one toast.
  updateAll(machine, rows, cx) {
    if (this.updatesChecking) return;
    this.updatesChecking = true;
    cx.notify();
    cx.spawn(async (cx) => {
      const answers = await Promise.all(rows.map((r) => daemonCall("plugin.update", { machine, plugin: r.name }).then((answer) => [r, answer])));
      this.updatesChecking = false;
      const failed = answers.filter(([, a]) => !a.ok).map(([r, a]) => `${this.pluginLabel(r.name)}: ${a.error?.message || "The daemon refused."}`);
      if (failed.length) notify({ title: "Couldn't update every plugin", body: failed.join("\n"), level: "needs" });
      await this.refreshPlugins();
      cx.notify();
    });
  }

  // The band an entry sits in: its row on the picked machine, else the first machine that has it.
  bandOf(entry, machine) {
    const row = entry.rows.find((r) => r.machine === machine) ?? entry.rows[0];
    return row.origin === "installed" ? "git" : row.origin === "built-in" ? "built-in" : "folder";
  }

  // The Folder bands: one per collection with a plugin on the picked machine, in the order that machine reads them.
  folderBands(data, machine, entries) {
    const nameOf = (e) => (e.rows.find((r) => r.machine === machine) ?? e.rows[0]).collection ?? "";
    const order = data.collections.filter((c) => c.machine === machine).map((c) => c.name);
    const names = [...new Set(entries.map(nameOf))].sort((a, b) => (order.indexOf(a) + 1 || 1e9) - (order.indexOf(b) + 1 || 1e9));
    return names.map((name) => ({
      name,
      key: name || "other",
      collection: data.collections.find((c) => c.machine === machine && c.name === name) ?? null,
      entries: entries.filter((e) => nameOf(e) === name),
    }));
  }

  // The Git band's sources on the picked machine, each once.
  bandSources(entries, machine) {
    const sources = entries.flatMap((e) => e.rows.filter((r) => r.machine === machine && r.installed).map((r) => r.installed.source));
    return [...new Set(sources)];
  }

  // A band: its head on the left and its own actions on the right, an optional line under them, then a card of rows.
  installedBand(t, id, head, entries, about, actions, machine, down) {
    return v_flex().id(`st-pband-${id}`).w_full()
      .child(h_flex().w_full().items_start().justify_between().gap(8)
        .child(div().flex_1().min_w(0).child(head))
        .child(h_flex().id(`st-pband-${id}-actions`).flex_none().gap(8).pb(8).children(actions)))
      .when(Boolean(about), (el) => el.child(div().id(`st-pband-${id}-about`).px(2).pb(8).text_size(TEXT.body).line_height("17px").text_color(t.muted).child(about)))
      .child(this.card(t, entries.map((e) => this.installedRow(t, e, machine, down))));
  }

  installedBlock(t, data) {
    const down = this.downMachines(data);
    const machine = this.pluginsOn(data);
    const entries = this.installedEntries(data);
    const inBand = (band) => entries.filter((e) => this.bandOf(e, machine) === band);
    const bands = [];

    const folder = inBand("folder");
    const here = machine === "local";
    this.folderBands(data, machine, folder).forEach((band, i) => {
      const id = `folder-${band.key}`;
      const path = band.collection?.path;
      if (i === 0) bands.push(div().id("st-pband-folder-about").px(2).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("Edits apply at once. Run git pull in the folder to get changes."));
      const head = v_flex()
        .child(h_flex().items_center().gap(6).px(2).pb(path ? 2 : 8)
          .child(SectionLabel.new(`st-h-${id}`, { text: "Folder" }))
          .child(div().text_size(TEXT.field).text_color(t.foreground).child(band.name || "Other"))
          .child(div().text_size(TEXT.detail).text_color(t.muted).child(String(band.entries.length))))
        .when(Boolean(path), (el) => el.child(div().id(`st-pband-${id}-path`).px(2).pb(8).truncate().font_family(mono()).text_size(TEXT.detail).text_color(t.dim).tooltip(path).child(path)));
      const open = path ? [div().id(`st-pband-${id}-open-slot`).flex_none().when(!here, (el) => el.tooltip("Only for this computer's folders"))
        .child(this.button(t, `st-pband-${id}-open`, "Open folder", () => run("app.reveal", { path }), !here || down.has(machine)))] : [];
      bands.push(this.installedBand(t, id, head, band.entries, null, open, machine, down));
    });

    const git = inBand("git");
    if (git.length) {
      const behind = data.plugins.filter((p) => p.machine === machine && p.installed?.update);
      const action = behind.length
        ? this.button(t, "st-pinst-update-all", this.updatesChecking ? "Updating..." : `Update all ${behind.length}`, (_e, cx) => this.updateAll(machine, behind, cx), this.updatesChecking || down.has(machine))
        : this.button(t, "st-pinst-check", this.updatesChecking ? "Checking..." : "Check for updates", (_e, cx) => this.checkUpdates(data, cx), this.updatesChecking);
      const sources = this.bandSources(git, machine);
      bands.push(this.installedBand(t, "git", this.heading(t, "Git", git.length), git, sources.length ? `From ${sources.join(", ")}.` : null, [action], machine, down));
    }

    const builtIn = inBand("built-in");
    if (builtIn.length) bands.push(this.installedBand(t, "built-in", this.heading(t, "Built-in", builtIn.length), builtIn, null, [], machine, down));

    return v_flex().id("st-pblock-installed").w_full().gap(16)
      .child(this.heading(t, "Installed", entries.length))
      .children(bands.length ? bands : [div().px(2).text_size(TEXT.body).text_color(t.dim).child("No plugins yet. Add plugin... installs one.")]);
  }

  // The strip under the page for the machines that didn't answer, outside the scroll as Drive's is, the errors on hover.
  unreachableStrip(t, id, data) {
    const lines = data.machines.filter((m) => m.state !== "connected").map((m) => ({ name: m.name, error: m.error || "Not connected." }));
    if (!lines.length) return null;
    return h_flex().id(id).flex_none().w_full().h(STRIP_HEIGHT).px(16).gap(8).items_center().border_t(1).border_color(t.border)
      .text_size(TEXT.detail).text_color(t.dim)
      .tooltip(lines.map((l) => `Couldn't connect to ${l.name}: ${l.error}`).join("\n"))
      .child(svg("icons/ui/alert.svg").flex_none().size(ICON.row).text_color(t.warning))
      .child(div().flex_1().min_w(0).truncate().child(lines.length === 1 ? `Couldn't connect to ${lines[0].name}` : `${lines.length} machines unreachable`));
  }

  // The strip of the open page, when it shows plugin data.
  pageStrip(t) {
    if (!pluginsShown(this.section) || !this.pluginData) return null;
    return this.unreachableStrip(t, "st-plugins-down", this.pluginData);
  }

  pluginsSection(t, cx) {
    this.keepPluginsFresh(cx);
    const data = this.pluginData;
    if (!data) return div().px(2).text_size(TEXT.body).text_color(t.dim).child("Reading...");
    return this.stacked(this.pluginsBlocks(t, data, cx));
  }

  pluginsBlocks(t, data) {
    const needs = this.needsBlock(t, data);
    return [
      [null, this.pluginsHeader(t, data)],
      needs ? ["needs", needs] : null,
      ["installed", this.installedBlock(t, data)],
      data.error ? [null, div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(data.error)] : null,
    ].filter(Boolean);
  }

  // Add plugin -----------------------------------------------------------------

  freshAdd(machine, over = {}) {
    return { step: "source", machine, source: "", ref: "", catalog: null, chosen: new Set(), follow: false, loading: false, busy: false, error: null, review: null, ...over };
  }

  // app.settings {section: "plugins:add", machine?, source?}: the dialog opens over the Plugins page, and a source is read once the lists land.
  openAddFromProps(p) {
    if (p?.section !== ADD_PLUGIN) return;
    this.addPlugin = this.freshAdd(typeof p.machine === "string" ? p.machine : null);
    if (typeof p.source === "string" && p.source.trim()) {
      this.addSourceField.set_value(p.source.trim());
      this.addAsk = true;
    }
  }

  // Add plugin... starts at the source step on the machine the Plugins page shows.
  openAddPlugin(cx) {
    this.addToken++;
    this.addPlugin = this.freshAdd(this.pluginData ? this.pluginsOn(this.pluginData) : null);
    this.addSourceField.set_value("");
    this.addRefField.set_value("");
    this.picking = null;
    this.addSourceField.focus();
    cx.notify();
  }

  // Review... starts at the pick step with what the waiting source would add. Its installs wait as one unit on the daemon, so
  // every one is listed with no switch and the primary takes them together.
  reviewSource(s, cx) {
    this.addToken++;
    this.addPlugin = this.freshAdd(s.machine, { step: "pick", source: s.source, ...this.reviewOf(s) });
    this.picking = null;
    this.handle.focus();
    cx.notify();
  }

  reviewOf(s) {
    const waiting = s.waiting?.length ? s.waiting : (s.pending ?? []).map((plugin) => ({ plugin, adds: {} }));
    const plugins = waiting.map((w) => ({ name: w.plugin, spec: w.spec, adds: w.adds, commit: w.commit, digest: w.digest, description: "", version: null, installed: null }));
    return { review: s, chosen: new Set(plugins.map((p) => p.name)), catalog: { source: s.source, name: s.name || s.key, trusted: Boolean(s.trusted), commit: null, plugins } };
  }

  closeAddPlugin() {
    this.addToken++;
    this.addPlugin = null;
    this.addSourceFocused = false;
    this.addRefFocused = false;
    this.picking = null;
    this.handle.focus();
  }

  // The machine the dialog reads and installs on: the one asked for while it is listed, else this computer, else the first that answers.
  addOn(data) {
    const names = data.machines.map((m) => m.name);
    const asked = this.addPlugin?.machine;
    if (asked && (!names.length || names.includes(asked))) return asked;
    const up = data.machines.filter((m) => m.state === "connected").map((m) => m.name);
    return names.includes("local") || !up.length ? "local" : up[0];
  }

  pickAddMachine(machine, cx) {
    this.addPlugin = { ...this.addPlugin, machine, error: null };
    this.picking = null;
    this.addSourceField.focus();
    cx.notify();
  }

  // A path on the machine, not a git URL: only a folder can be followed. Pass the catalog's resolved source, so a known source's name counts too.
  isFolderSource(text) {
    return /^(\/|~|\.{1,2}[\\/]|[A-Za-z]:[\\/])/.test(String(text ?? "").trim());
  }

  addErrorText(error) {
    const { message = "The daemon didn't answer.", hint = "" } = error ?? {};
    return [message, hint].filter(Boolean).map((line) => (/[.!?]$/.test(line) ? line : `${line}.`)).join(" ");
  }

  // Reads the typed source's index on the dialog's machine. A refusal stays in the error band and keeps what was typed.
  readCatalog(cx, source = null) {
    const d = this.addPlugin;
    if (!d || d.loading || d.busy) return;
    if (source !== null) this.addSourceField.set_value(source);
    const text = this.addSourceField.value().trim();
    if (!text) return;
    const ref = this.addRefField.value().trim();
    const machine = this.addOn(this.pluginData ?? { machines: [] });
    const token = ++this.addToken;
    this.addPlugin = { ...d, machine, source: text, ref, loading: true, error: null };
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin.catalog", ref ? { machine, source: text, ref } : { machine, source: text });
      if (token !== this.addToken || !this.addPlugin) return;
      if (answer.ok) {
        const catalog = answer.result;
        const installable = catalog.plugins.filter((p) => !p.installed && !p.problem);
        // One plugin to pick is the answer already; with several, the person chooses, since each one runs code.
        this.addPlugin = { ...this.addPlugin, step: "pick", catalog, chosen: new Set(installable.length === 1 ? [installable[0].name] : []), loading: false };
        this.handle.focus();
      } else {
        this.addPlugin = { ...this.addPlugin, loading: false, error: this.addErrorText(answer.error) };
      }
      cx.notify();
    });
  }

  addBack(cx) {
    this.addPlugin = { ...this.addPlugin, step: "source", error: null, follow: false };
    this.addSourceField.focus();
    cx.notify();
  }

  toggleChosen(name, cx) {
    const chosen = new Set(this.addPlugin.chosen);
    if (!chosen.delete(name)) chosen.add(name);
    this.addPlugin = { ...this.addPlugin, chosen, error: null };
    cx.notify();
  }

  toggleFollow(cx) {
    this.addPlugin = { ...this.addPlugin, follow: !this.addPlugin.follow, error: null };
    cx.notify();
  }

  // What the primary says and does at this step; the footer and the keys read it, so they never differ.
  addPrimary(down) {
    const d = this.addPlugin;
    const gone = down.has(this.addOn(this.pluginData ?? { machines: [] }));
    if (d.step === "source") {
      return { label: d.loading ? "Reading..." : "Read", disabled: d.loading || gone || !this.addSourceField.value().trim(), run: (cx) => this.readCatalog(cx) };
    }
    const verb = d.catalog.trusted ? "Install" : "Trust and install";
    if (d.review) {
      const n = d.catalog.plugins.length;
      return { label: d.busy ? "Installing..." : `${verb} ${n}`, disabled: d.busy || gone || n === 0, run: (cx) => this.trustReview(cx) };
    }
    if (d.follow) return { label: d.busy ? "Adding..." : "Add folder", disabled: d.busy || gone, run: (cx) => this.followFolder(cx) };
    const n = d.chosen.size;
    return { label: d.busy ? "Installing..." : `${verb} ${n}`, disabled: d.busy || gone || n === 0, run: (cx) => this.installChosen(cx) };
  }

  runAddPrimary(cx) {
    const primary = this.addPrimary(this.pluginData ? this.downMachines(this.pluginData) : new Set());
    if (!primary.disabled) primary.run(cx);
  }

  // The dialog's keys: Esc goes back from the pick step and closes at the first, Enter runs the primary unless a switch has the keyboard
  // (it takes Enter itself), Cmd+Enter runs it from anywhere. Returns whether the key was used.
  addPluginKey(e, cx) {
    const d = this.addPlugin;
    const m = e.modifiers ?? {};
    if (e.key === "escape") {
      if (d.busy) return true;
      if (d.step === "pick" && !d.review) this.addBack(cx);
      else this.closeAddPlugin();
      return true;
    }
    if (e.key === "enter" || e.key === "return") {
      if (m.platform || m.control || d.step === "source" || this.handle.is_focused()) this.runAddPrimary(cx);
      return true;
    }
    return false;
  }

  async installOne(machine, catalog, entry, trust) {
    const label = entry.title || entry.name;
    const answer = await daemonCall("plugin.install", { machine, spec: entry.spec || `${entry.name}@${catalog.source}`, ...(trust ? { trust: true, ...(entry.digest ? { digest: entry.digest } : {}) } : {}) });
    if (!answer.ok) return `${label}: ${this.addErrorText(answer.error)}`;
    if (answer.result?.needs_trust) return `${label}: ${catalog.source} is not trusted on ${this.machineInText(machine)} yet.`;
    return null;
  }

  // One plugin.install per chosen plugin, one after the other so the first trusts the source for the rest. What failed stays chosen
  // in the error band; what installed is marked, and the dialog closes only when every call went through.
  installChosen(cx) {
    const d = this.addPlugin;
    const { machine, catalog } = d;
    const picks = catalog.plugins.filter((p) => d.chosen.has(p.name));
    const trust = !catalog.trusted;
    const token = ++this.addToken;
    this.addPlugin = { ...d, busy: true, error: null };
    cx.notify();
    cx.spawn(async (cx) => {
      const failures = [];
      const installed = new Set();
      for (const entry of picks) {
        const failure = await this.installOne(machine, catalog, entry, trust);
        if (failure) failures.push(failure);
        else installed.add(entry.name);
      }
      await this.refreshPlugins();
      if (token === this.addToken && this.addPlugin) {
        if (!failures.length) this.closeAddPlugin();
        else {
          const chosen = new Set([...this.addPlugin.chosen].filter((name) => !installed.has(name)));
          const plugins = catalog.plugins.map((p) => (installed.has(p.name) ? { ...p, installed: p.name } : p));
          this.addPlugin = { ...this.addPlugin, busy: false, chosen, catalog: { ...catalog, plugins, trusted: catalog.trusted || installed.size > 0 }, error: failures.join("\n") };
        }
      }
      cx.notify();
    });
  }

  // A folder followed in place is a collection: the machine loads what its index lists and edits apply at once.
  followFolder(cx) {
    const d = this.addPlugin;
    const token = ++this.addToken;
    this.addPlugin = { ...d, busy: true, error: null };
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin_collection.add", { machine: d.machine, path: d.catalog.source });
      await this.refreshPlugins();
      if (token === this.addToken && this.addPlugin) {
        if (answer.ok) this.closeAddPlugin();
        else this.addPlugin = { ...this.addPlugin, busy: false, error: this.addErrorText(answer.error) };
      }
      cx.notify();
    });
  }

  // A waiting source's installs are the daemon's to run once it trusts the source (plugin_source.trust), so they go together.
  trustReview(cx) {
    const d = this.addPlugin;
    const s = d.review;
    const token = ++this.addToken;
    this.addPlugin = { ...d, busy: true, error: null };
    cx.notify();
    cx.spawn(async (cx) => {
      // What the dialog shows is what the person says yes to: the daemon refuses when anything else waits by now.
      // A request from before digests were kept has none; without the list the daemon reads that request again and refuses once.
      const digests = d.catalog.plugins.map((p) => p.digest);
      const answer = await daemonCall("plugin_source.trust", { machine: s.machine, source: s.key, ...(digests.every(Boolean) ? { digests } : {}) });
      await this.refreshPlugins();
      if (token === this.addToken && this.addPlugin) {
        const now = (this.pluginData?.sources ?? []).find((row) => row.machine === s.machine && row.key === s.key);
        if (now?.waiting?.length) this.addPlugin = { ...this.addPlugin, ...this.reviewOf(now) };
        const failed = answer.ok ? answer.result?.failed ?? [] : [];
        if (!answer.ok) this.addPlugin = { ...this.addPlugin, busy: false, error: `${s.trusted ? "Couldn't install" : "Couldn't trust the source"}: ${this.addErrorText(answer.error)}` };
        else if (failed.length) this.addPlugin = { ...this.addPlugin, busy: false, error: failed.map((f) => `Couldn't install ${f.plugin}: ${f.error}. It still waits: try again or dismiss it.`).join("\n") };
        else this.closeAddPlugin();
      }
      cx.notify();
    });
  }

  dismissReview(cx) {
    const d = this.addPlugin;
    const s = d.review;
    if (!s || d.busy) return;
    const token = ++this.addToken;
    this.addPlugin = { ...d, busy: true, error: null };
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("plugin_source.dismiss", { machine: s.machine, source: s.key, plugins: d.catalog.plugins.map((p) => p.name) });
      await this.refreshPlugins();
      if (token === this.addToken && this.addPlugin) {
        if (answer.ok) this.closeAddPlugin();
        else this.addPlugin = { ...this.addPlugin, busy: false, error: `Couldn't dismiss the request: ${this.addErrorText(answer.error)} Nothing changed.` };
      }
      cx.notify();
    });
  }

  addField(t, id, input, focused, tip = null) {
    return div().id(id).w_full().when(Boolean(tip), (el) => el.tooltip(tip))
      .child(Input.new(input).w_full().h(32).px(10).rounded(RADIUS.control).border_1().border_color(focused ? t.focus : t.field_border).bg(t.background).text_size(TEXT.field).text_color(t.foreground));
  }

  addLabel(t, text) {
    return div().text_size(TEXT.detail).text_color(t.dim).child(text);
  }

  addMachinePicker(t, data, machine, down, disabled) {
    const pick = "st-add-machine";
    const { open, trigger } = this.pickerButton(t, pick, this.machineLabel(machine), disabled);
    const choices = data.machines.map((m) => [m.name, down.has(m.name) ? `${this.machineLabel(m.name)} · unreachable` : this.machineLabel(m.name), (cx) => this.pickAddMachine(m.name, cx), m.name === machine]);
    return Popup.new(`${pick}-popover`, trigger).when(open, (el) => el.content(this.pickerList(t, pick, choices, null)));
  }

  // Step 1: where the plugin comes from.
  addSourceBody(t, data, machine, down) {
    const d = this.addPlugin;
    const known = (data.sources ?? []).filter((s) => s.machine === machine);
    return v_flex().id("st-add-source").w_full().gap(12)
      .when(data.machines.length > 1, (el) => el.child(v_flex().gap(6).child(this.addLabel(t, "Machine")).child(h_flex().child(this.addMachinePicker(t, data, machine, down, d.loading)))))
      .child(v_flex().gap(6)
        .child(this.addLabel(t, "Source"))
        .child(this.addField(t, "st-add-source-field", this.addSourceField, this.addSourceFocused))
        .child(div().id("st-add-source-hint").text_size(TEXT.detail).line_height("17px").text_color(t.dim)
          .child(`A git URL (https or ssh), github.com/owner/repo, or a folder on ${this.machineInText(machine)}.`)))
      .child(v_flex().gap(6)
        .child(this.addLabel(t, "Ref (optional)"))
        .child(this.addField(t, "st-add-ref-field", this.addRefField, this.addRefFocused, "A branch, tag or commit instead of the default branch. Updates follow it.")))
      .when(known.length > 0, (el) => el.child(v_flex().gap(6).child(this.addLabel(t, "Known sources"))
        .child(h_flex().w_full().gap(6).flex_wrap()
          .children(known.map((s) => this.button(t, `st-add-known-${s.key}`, s.name || s.source, (_e, cx) => this.readCatalog(cx, s.source), d.loading || down.has(machine)))))));
  }

  // One plugin the source offers: a switch level with its name, then its version and description, and under them what it adds, as
  // the daemon words it for the trust card. Installed ones, and ones that can't install, have no switch.
  addPluginRow(t, d, entry, down) {
    const key = entry.name;
    const picking = !d.review && !d.follow && !entry.installed && !entry.problem;
    const title = h_flex().gap(8).items_center().flex_wrap()
      .child(div().text_size(TEXT.field).text_color(t.foreground).child(entry.title || entry.name))
      .when(Boolean(entry.title) && entry.title !== entry.name, (el) => el.child(div().font_family(mono()).text_size(TEXT.body).text_color(t.dim).child(entry.name)))
      .when(Boolean(entry.version), (el) => el.child(div().id(`st-add-ver-${key}`).text_size(TEXT.body).text_color(t.dim).child(entry.version)))
      .when(Boolean(entry.commit), (el) => el.child(div().id(`st-add-commit-${key}`).font_family(mono()).text_size(TEXT.body).text_color(t.dim).child(entry.commit.slice(0, 12))))
      .when(Boolean(entry.installed), (el) => el.child(div().id(`st-add-installed-${key}`).text_size(TEXT.body).text_color(t.dim).child("Installed")));
    const about = v_flex().gap(2)
      .when(Boolean(entry.description), (el) => el.child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted).child(entry.description)))
      .when(Boolean(entry.adds) && !entry.installed, (el) => el.children(this.trustLines(t, `st-add-adds-${key}`, entry.adds)))
      .when(Boolean(entry.adds?.requires?.length) && !entry.installed, (el) => el.child(div().id(`st-add-needs-${key}`).text_size(TEXT.body).line_height("17px").text_color(t.muted).child(`Needs ${this.listOf("plugin", "plugins", entry.adds.requires)}.`)))
      .when(Boolean(entry.adds?.summary?.commands?.length) && !entry.installed, (el) => el.child(this.trustDetails(t, `add-${key}`, [{ plugin: entry.name, adds: entry.adds }])))
      .when(Boolean(entry.problem), (el) => el.child(div().id(`st-add-problem-${key}`).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(entry.problem)));
    return h_flex().id(`st-add-row-${key}`).w_full().py(10).gap(12).items_start()
      .child(div().flex_none().w(ADD_SWITCH_SLOT).when(picking, (el) => el.child(this.toggle(t, `st-add-sw-${key}`, d.chosen.has(entry.name), (_e, cx) => this.toggleChosen(entry.name, cx), d.busy || down.has(d.machine)))))
      .child(v_flex().flex_1().min_w(0).gap(2).child(title).child(about));
  }

  // Step 2: what the source offers and what each plugin adds.
  addPickBody(t, down) {
    const d = this.addPlugin;
    const { catalog, machine } = d;
    const where = `on ${this.machineInText(machine)}`;
    const line = d.review ? `${catalog.source} · ${where}`
      : `${catalog.source}${d.ref ? `#${d.ref}` : ""}${catalog.commit ? ` @ ${catalog.commit.slice(0, 12)}` : ""} · ${where}`;
    const folder = !d.review && this.isFolderSource(catalog.source);
    return v_flex().id("st-add-pick").w_full().gap(12)
      .child(div().id("st-add-from").text_size(TEXT.body).line_height("17px").text_color(t.dim).font_family(mono()).child(line))
      .when(folder, (el) => el.child(h_flex().id("st-add-follow-row").w_full().gap(12).items_start()
        .child(div().flex_none().w(ADD_SWITCH_SLOT).child(this.toggle(t, "st-add-follow", d.follow, (_e, cx) => this.toggleFollow(cx), d.busy)))
        .child(v_flex().flex_1().min_w(0).gap(2)
          .child(div().text_size(TEXT.field).text_color(t.foreground).child("Follow edits in this folder"))
          .child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted).child(d.follow
            ? "The folder is added as a collection: every plugin in it starts on and edits apply at once."
            : "Off: each plugin you pick is installed as a copy.")))))
      .child(catalog.plugins.length
        ? v_flex().id("st-add-list").w_full().max_h(320).overflow_y_scroll().child(this.rows(t, catalog.plugins.map((entry) => this.addPluginRow(t, d, entry, down))))
        : div().id("st-add-none").text_size(TEXT.body).text_color(t.dim).child("The source's index lists no plugins."))
      .when(!catalog.trusted && !d.follow, (el) => el.child(div().id("st-add-trust-note").text_size(TEXT.body).line_height("17px").text_color(t.muted)
        .child(`${this.machineLabel(machine)} doesn't trust this source yet. Its workflows, schedules and commands run there once installed.`)));
  }

  // The layer over the settings frame: a scrim, and the 520 px panel with a header, the body of the step, an error band and a footer.
  // Cancel (Back at the pick step) is on the left and the primary on the right; a Dismiss for a reviewed source sits beside the primary.
  addPluginLayer(t) {
    const d = this.addPlugin;
    const data = this.pluginData;
    if (!d) return null;
    if (!data) return null;
    const down = this.downMachines(data);
    const machine = this.addOn(data);
    const primary = this.addPrimary(down);
    const left = d.step === "pick" && !d.review
      ? this.button(t, "st-add-back", "Back", (_e, cx) => this.addBack(cx), d.busy)
      : this.button(t, "st-add-cancel", "Cancel", (_e, cx) => { this.closeAddPlugin(); cx.notify(); }, d.busy);
    const header = h_flex().id("st-add-header").w_full().px(20).py(16).gap(12).items_center()
      .child(div().flex_1().min_w(0).text_size(TEXT.heading).font_semibold().text_color(t.foreground).child("Add plugin"))
      .child(div().id("st-add-x").flex_none().size(24).flex().items_center().justify_center().rounded(RADIUS.md).cursor_pointer().hover((s) => s.bg(t.hover))
        .on_click((_e, cx) => { if (!d.busy) { this.closeAddPlugin(); cx.notify(); } })
        .child(svg("icons/ui/x.svg").size(ICON.header).text_color(t.dim)));
    const band = d.error
      ? v_flex().id("st-add-error").w_full().px(20).py(10).gap(2).bg(tint(t[LEVEL.error.token], "wash"))
        .children(String(d.error).split("\n").map((text, i) => div().id(`st-add-error-${i}`).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(text)))
      : null;
    const footer = h_flex().id("st-add-footer").w_full().px(20).py(16).gap(8).items_center().border_t(1).border_color(t.border)
      .child(left)
      .child(div().flex_1())
      .when(Boolean(d.review), (el) => el.child(this.button(t, "st-add-dismiss", "Dismiss", (_e, cx) => this.dismissReview(cx), d.busy || down.has(d.review.machine))))
      .child(this.button(t, "st-add-primary", primary.label, (_e, cx) => primary.run(cx), primary.disabled, true));
    const panel = v_flex().id("st-add-panel").w(ADD_WIDTH).max_w_full().rounded(RADIUS.dialog).border_1().border_color(t.border).bg(t.popover).shadow_lg()
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .child(header)
      .child(div().id("st-add-body").w_full().px(20).pb(16).child(d.step === "pick" ? this.addPickBody(t, down) : this.addSourceBody(t, data, machine, down)))
      .children([band].filter(Boolean))
      .child(footer);
    return div().id("st-add").absolute().inset_0().flex().items_center().justify_center().bg(t.scrim)
      .on_mouse_down("left", (_e, cx) => {
        if (!d.busy) this.closeAddPlugin();
        cx.stop_propagation();
        cx.notify();
      })
      .child(panel);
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

  // Only the machines the plugin is on; the header draws it only when there are two or more.
  machinePicker(t, id, rows, machine, down) {
    const pick = `st-pmachine-${id}`;
    const { open, trigger } = this.pickerButton(t, pick, this.machineLabel(machine), false);
    const choices = rows.map((r) => [r.machine, `${this.machineLabel(r.machine)} · ${this.machineNote(r, down)}`, (cx) => this.pickPluginMachine(id, r.machine, cx), r.machine === machine]);
    return Popup.new(`${pick}-popover`, trigger).when(open, (el) => el.content(this.pickerList(t, pick, choices, null)));
  }

  // One line: the title with its id and chips, the machine picker when more than one machine has the plugin, and the plugin's
  // switch on the picked machine. The notes under it say what the switch does not show.
  pluginPageHeader(t, id, row, rows, machine, down, hasJobs) {
    const origin = this.originWord(row.origin);
    const note = (key, color, text) => div().id(key).text_size(TEXT.body).line_height("17px").text_color(color).child(text);
    const label = this.pluginLabel(id);
    const editing = this.titleEdit?.plugin === id && this.titleEdit.machine === row.machine ? this.titleEdit : null;
    // Only a plugin of the machine's own collection has a title to change; the daemon refuses the rest too.
    const renamable = row.origin === "mine" && !down.has(row.machine);
    const heading = editing
      // The title stays in the slot, unseen, so the slot keeps its width and the chips beside it stay put; the field fills it.
      ? div().relative().child(div().opacity(0).text_size(TEXT.heading).font_semibold().child(label))
        .child(Input.new(this.titleInput).absolute().inset_0().min_w(0).text_size(TEXT.heading).font_semibold().text_color(t.foreground))
      : div().id(`st-ppage-title-${id}`).text_size(TEXT.heading).font_semibold().text_color(t.foreground).child(label)
        .when(renamable, (el) => el.cursor_pointer().tooltip("Rename").on_click((_e, cx) => this.editTitle(row, cx)));
    const title = h_flex().gap(8).items_center().flex_wrap()
      .child(heading)
      .when(this.pluginLabel(id) !== id, (el) => el.child(div().id(`st-ppage-id-${id}`).font_family(mono()).text_size(TEXT.body).text_color(t.dim).child(id)))
      .when(Boolean(origin), (el) => el.child(Chip.new(`st-ppage-origin-${id}`, { label: origin, tone: "neutral" })))
      .when(Boolean(row.version), (el) => el.child(Chip.new(`st-ppage-version-${id}`, { label: row.version })));
    const switchable = row.origin !== "built-in";
    return v_flex().id("st-ppage-header").w_full().gap(6).px(2)
      .child(h_flex().w_full().gap(12).items_center().flex_wrap()
        .child(div().flex_1().min_w(0).child(title))
        .when(rows.length > 1, (el) => el.child(this.machinePicker(t, id, rows, machine, down)))
        .when(switchable, (el) => el.child(this.pluginSwitch(t, row, down.has(row.machine), true))))
      .when(Boolean(editing?.error), (el) => el.child(note("st-ppage-title-error", t.danger, editing.error)))
      .when(Boolean(row.description), (el) => el.child(div().text_size(TEXT.body).line_height("17px").text_color(t.muted).child(row.description)))
      .when(row.new, (el) => el.child(note(`st-plugin-new-${row.machine}-${id}`, t.info, `New on ${this.machineInText(row.machine)}: off until you turn it on.`)))
      .when(switchable && hasJobs && !row.enabled, (el) => el.child(note("st-ppage-jobs-stop", t.muted, "Its jobs stop too while it's off.")));
  }

  // The title becomes a field with its text selected. Clearing it and saving takes the title away, so the id shows again.
  editTitle(row, cx) {
    if (this.titleEdit?.busy) return;
    const text = row.title ?? "";
    this.titleEdit = { machine: row.machine, plugin: row.name, error: null, busy: false };
    this.titleInput.set_value(text);
    this.titleInput.set_selected_range({ start: 0, end: encodeURIComponent(text).replace(/%[0-9A-F]{2}/g, "_").length });
    this.titleInput.focus();
    cx.notify();
  }

  cancelTitle(cx) {
    this.titleEdit = null;
    this.handle.focus();
    cx.notify();
  }

  // `fromBlur`: a click elsewhere saves, but not the text the daemon just refused, so a refusal cannot loop.
  saveTitle(cx, fromBlur = false) {
    const edit = this.titleEdit;
    if (!edit || edit.busy) return;
    const row = this.pluginRowsOf(this.pluginData, edit.plugin).find((r) => r.machine === edit.machine);
    const title = this.titleInput.value().trim();
    if (title === (row?.title ?? "") || (!row?.title && title === edit.plugin)) return this.cancelTitle(cx);
    if (fromBlur && title === edit.refused) return;
    edit.busy = true;
    edit.error = null;
    cx.notify();
    cx.spawn(async (cx) => {
      let failure = null;
      try {
        const answer = await daemonCall("plugin.set_title", { machine: edit.machine, plugin: edit.plugin, title });
        if (!answer.ok) failure = answer.error?.message || "The daemon refused.";
      } catch (e) {
        failure = String(e?.message ?? e);
      }
      edit.busy = false;
      if (this.titleEdit !== edit) return;
      if (failure) {
        edit.error = /[.!?]$/.test(failure) ? failure : `${failure}.`;
        edit.refused = title;
      } else {
        this.titleEdit = null;
        this.handle.focus();
        this.loadPlugins(cx);
      }
      cx.notify();
    });
  }

  // The button that fixes a problem, or null when nothing on the page does. A file opens in the editor on the row's machine
  // (`file.edit` takes the machine); it fades there while the machine is out of reach, so the row keeps its size.
  problemAction(t, key, id, row, p, shown, down) {
    const goTo = (label) => this.button(t, `${key}-go`, label, (_e, cx) => this.goToSection(id, p.section, cx));
    if (p.section === "bindings" && shown.includes("bindings")) return goTo("Pick inbox");
    if (p.section === "inputs" && shown.includes("inputs")) return goTo("Set input");
    if (p.file) {
      const label = `Open ${p.file.split(/[\\/]/).pop()}`;
      if (down.has(row.machine)) {
        return div().id(`${key}-file-slot`).flex_none().tooltip("This machine isn't reachable now").child(this.button(t, `${key}-file`, label, () => {}, true));
      }
      return this.button(t, `${key}-file`, label, () => {
        closeOverlay(props()?.overlay);
        run("file.edit", { file: p.file, machine: row.machine });
      });
    }
    if (shown.includes(p.section) && PLUGIN_SECTION_TITLES[p.section]) return goTo("Show");
    return null;
  }

  // The picked machine's problems, a dot level with each one's first line and the button that fixes it, then one line per other
  // machine that has some; a click there shows that machine.
  pluginProblems(t, id, row, rows, shown, down, cx) {
    const others = rows.filter((r) => r !== row && r.problems.length);
    if (!row.problems.length && !others.length) return null;
    const dot = (color, key) => div().id(key).flex_none().mt(5).w(7).h(7).rounded_full().bg(color);
    const line = (p, i) => {
      const key = `st-plugin-p-${row.machine}-${id}-${i}`;
      const action = this.problemAction(t, key, id, row, p, shown, down);
      return h_flex().w_full().gap(10).items_start()
        .child(dot(t[LEVEL.error.token], `${key}-dot`))
        .child(div().id(key).flex_1().min_w(0).text_size(TEXT.body).line_height("17px").text_color(t.danger)
          .child(p.piece ? `${p.piece}: ${p.message}` : p.message))
        .when(Boolean(action), (el) => el.child(action));
    };
    return v_flex().id("st-ppage-problems").w_full().gap(8).px(2)
      .children(row.problems.map(line))
      .children(others.map((r) => h_flex().w_full().gap(10).items_start()
        .child(dot(t[LEVEL.error.token], `st-ppage-more-${r.machine}-dot`))
        .child(div().id(`st-ppage-more-${r.machine}`).flex_1().min_w(0).cursor_pointer().text_size(TEXT.body).line_height("17px").text_color(t.muted)
          .on_click((_e, cx) => this.pickPluginMachine(id, r.machine, cx))
          .child(`${r.problems.length === 1 ? "1 problem" : `${r.problems.length} problems`} on ${this.machineInText(r.machine)}`))));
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
    const rows = row.installed
      ? [div().id(`st-plugin-row-${row.machine}-${id}`).w_full().when(isDown, (el) => el.opacity(FADE.inactive))
        .child(this.row(t, "Git", this.installedAbout(t, row), this.installedControls(t, row, isDown, false)))]
      : [div().id("st-ppage-path").w_full().child(this.row(t, this.originWord(row.origin) ?? "Built-in", div().font_family(mono()).child(row.path), div()))];
    return v_flex().id("st-ppage-source").w_full()
      .child(this.heading(t, "Version and source"))
      .child(this.card(t, rows));
  }

  // One row per job with its switch on the picked machine, level with the job's name; a job that machine doesn't have keeps its
  // switch, faded, with the reason as its tooltip. The second line says what the job is and, when it waits, why.
  jobsList(t, id, entries, machine, down) {
    if (!entries?.length) return null;
    const rows = entries.map((entry) => {
      const row = entry.rows.find((r) => r.machine === machine);
      const waiting = row?.new;
      const stopped = row?.on && row.stopped;
      const trigger = row?.trigger ?? entry.rows.find((r) => r.trigger)?.trigger;
      const second = [entry.kind === "workflow" ? "Workflow" : "Schedule", trigger, waiting ? `New on ${this.machineInText(machine)}: off until you turn it on` : null, stopped ? `Stopped: ${row.stopped}` : null].filter(Boolean).join(" · ");
      return h_flex().id(`st-job-row-${entry.job}`).w_full().min_h(SETTING.rowMin).px(SETTING.padX).py(SETTING.padY).gap(SETTING.gap).items_start()
        .child(h_flex().flex_none().h(20).items_center().child(this.jobSwitch(t, entry, machine, down)))
        .child(v_flex().flex_1().min_w(0).gap(SETTING.textGap)
          .child(div().text_size(TEXT.field).line_height("20px").text_color(t.foreground).child(entry.title || entry.job))
          .child(div().id(`st-job-about-${entry.job}`).text_size(TEXT.body).line_height("17px").text_color(t.muted)
            .when(Boolean(waiting), (el) => el.tooltip(this.jobReason({ ...row, plugin: entry.plugin })))
            .child(second)));
    });
    return v_flex().id(id).w_full().child(this.card(t, rows));
  }

  pluginPage(t, id, cx) {
    this.keepPluginsFresh(cx);
    const data = this.pluginData;
    if (!data) return [div().px(2).text_size(TEXT.body).text_color(t.dim).child("Reading...")];
    const rows = this.pluginRowsOf(data, id);
    if (!rows.length) {
      return [v_flex().w_full().gap(10)
        .child(div().id("st-ppage-back").px(2).cursor_pointer().text_size(TEXT.body).text_color(t.muted).on_click((_e, cx) => this.open("plugins", cx)).child("Plugins"))
        .child(div().id("st-ppage-missing").px(2).text_size(TEXT.body).text_color(t.dim).child(`No machine has a plugin called ${id} now.`))
        .when(Boolean(data.error), (el) => el.child(div().px(2).text_size(TEXT.body).text_color(t.danger).child(data.error)))];
    }
    const down = this.downMachines(data);
    const machine = this.pageMachine(id, rows);
    const row = rows.find((r) => r.machine === machine);
    const mine = (list) => (list ?? []).filter((x) => x.plugin === id && x.machine === machine);
    const jobs = this.jobGroups(data.jobs).get(id) ?? [];
    const sections = {
      jobs: () => jobs.length ? v_flex().id("st-ppage-jobs").w_full()
        .child(this.heading(t, "Jobs"))
        .child(this.jobsList(t, "st-pjobs", jobs, machine, down)) : null,
      inputs: () => this.inputsBlock(t, mine(data.inputs), down.has(machine)),
      bindings: () => this.bindingsBlock(t, mine(data.bindings), down.has(machine)),
      adds: () => this.addsBlock(t, id, machine, down.has(machine), cx),
      source: () => this.pluginSourceBlock(t, id, row, down),
    };
    const blocks = Object.fromEntries(Object.entries(sections).map(([anchor, build]) => [anchor, build()]));
    blocks.problems = this.pluginProblems(t, id, row, rows, PLUGIN_ANCHORS.filter((anchor) => blocks[anchor]), down, cx);
    const shown = PLUGIN_ANCHORS.filter((anchor) => blocks[anchor]);
    // A link to What it adds waits for the pieces: until they come, the section is not on the page.
    if (!(this.reveal?.anchor === "adds" && this.pieces[`${machine}/${id}`]?.loading)) this.revealAnchor(id, shown, cx);
    // The body's direct children, one per section, so a link can scroll one to the top.
    return [
      this.pluginPageHeader(t, id, row, rows, machine, down, jobs.length > 0),
      ...shown.map((anchor) => this.flashed(t, anchor, blocks[anchor])),
      data.error ? div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(data.error) : null,
    ].filter(Boolean);
  }

  // What the body shows, as its direct children: a plugin page's sections each on their own, so a link can scroll to one.
  pagePieces(t, cx) {
    const id = pluginPageId(this.section);
    if (id) return this.pluginPage(t, id, cx);
    const blocks = this.coreBlocks(t, cx);
    // A block's anchor reveals it once its page has what it names: the daemon's groups and the release notes come later.
    if (!blocks.loading) this.revealAnchor(corePage(this.section), blocks.map(([anchor]) => anchor), cx, 0);
    return blocks.map(([anchor, block]) => anchor ? this.flashed(t, anchor, block) : block);
  }

  // The anchors app.settings takes on each core page.
  coreBlocks(t, cx) {
    switch (this.section) {
      case "setup": return this.setupBlocks(t, cx);
      case "look": return this.lookBlocks(t, cx);
      case "features": return [["features", this.featureToggles(t, cx)]];
      case "drive": return this.driveBlocks(t);
      case "plugins": {
        if (!this.pluginData) return Object.assign([[null, this.pluginsSection(t, cx)]], { loading: true });
        this.keepPluginsFresh(cx);
        return this.pluginsBlocks(t, this.pluginData, cx);
      }
      case "keyboard": return [["option-key", this.keyboard(t)]];
      case "machines": return [["machines", this.machines(t)]];
      case "alerts": return this.alertsBlocks(t, cx);
      case "config": return this.configBlocks(t, cx);
      case "agents": return this.agentsBlocks(t, cx);
      case "sharing": return this.sharingBlocks(t, cx);
      default: {
        const blocks = [...this.updatesBlocks(t), ["notes", this.releaseNotesBlock(t, cx)]];
        // Before the notes come there is nothing to scroll to; the groups above them are there at once.
        blocks.loading = this.reveal?.anchor === "notes" && (!this.releases || Boolean(this.releases.loading));
        return blocks;
      }
    }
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
    return this.stacked(this.configBlocks(t, cx));
  }

  configBlocks(t, cx) {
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
    const blocks = [
      [null, v_flex().w_full().gap(10)
        .child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("Every file, folder, binary and database ktrlr uses on a machine, as its daemon reports them. Read only."))
        .child(intro)],
      state?.error ? [null, div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(state.error)] : null,
      !groups.length && loading ? [null, this.card(t, [this.setupRow(t, "st-cfg-first", "Reading...", null, [t.dim, "Reading"]).opacity(0.5)])] : null,
      ...groups.map((g) => {
        const rows = (g.id === "binaries" && appRow ? [appRow, ...g.rows] : g.rows).map((row, i) => this.configRow(t, machine, g.id, row, i));
        return [g.id, v_flex().w_full().id(`st-cfg-g-${g.id}`).opacity(loading ? 0.5 : 1).child(this.heading(t, g.title)).child(this.card(t, rows))];
      }),
    ].filter(Boolean);
    // The groups come from the daemon: an anchor waits for them.
    blocks.loading = loading;
    return blocks;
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
    return this.stacked(this.agentsBlocks(t, cx));
  }

  agentsBlocks(t, cx) {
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
    return [
      [null, v_flex().w_full().gap(10)
        .child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("New agents open in the terminal. Pick Conversation per agent, on each machine, to open new sessions and new tabs of that agent in Conversation View."))
        .child(intro)],
      state?.error ? [null, div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(state.error)] : null,
      ["views", v_flex().w_full().id("st-agents-rows").opacity(loading && rows.length ? 0.5 : 1).child(this.card(t, body))],
    ].filter(Boolean);
  }

  // Sharing --------------------------------------------------------------

  // Each machine's daemon says whether it hosts shared conversations and which servers a share pairs through (share.settings),
  // and its daemon.json is the only place that is kept, so an edit by hand shows here too: the page reads again when sharing().changed
  // moves (this computer's file and every connect) and whenever the page or a machine tab is opened (a remote machine's file has no signal).
  loadSharing(machine, cx) {
    const token = (this.sharingState[machine]?.token ?? 0) + 1;
    this.sharingSeen = sharing().changed;
    this.sharingState[machine] = { ...this.sharingState[machine], loading: true, token };
    cx.notify();
    cx.spawn(async (cx) => {
      let next;
      try {
        const answer = await daemonCall("share.settings", { machine });
        if (!answer.ok) throw new Error(answer.error?.message || "The daemon didn't answer.");
        next = { settings: answer.result, error: null };
      } catch (e) {
        next = { settings: this.sharingState[machine]?.settings, error: String(e?.message ?? e) };
      }
      const held = this.sharingState[machine];
      if (held?.token !== token) return;
      this.sharingState[machine] = { ...next, loading: false, token, pending: held.pending, queued: held.queued };
      this.syncSharingFields(machine);
      cx.notify();
    });
  }

  // The fields show the machine's saved addresses, except the one being typed in.
  syncSharingFields(machine) {
    if (machine !== this.sharingMachine) return;
    const settings = this.sharingState[machine]?.settings;
    if (!settings) return;
    if (this.sharingFocused !== "relay" && this.relayInput.value() !== settings.relay) this.relayInput.set_value(settings.relay);
    if (this.sharingFocused !== "code_server" && this.codeServerInput.value() !== settings.code_server) this.codeServerInput.set_value(settings.code_server);
  }

  // One write of share.settings. A change made while another is on its way waits and goes out after it, so no edit is dropped. A refusal
  // puts the page back to what the daemon holds and says why.
  writeSharing(machine, change, cx) {
    const state = this.sharingState[machine];
    if (!state) return;
    const held = { ...state.pending, ...state.queued };
    if (Object.entries(change).every(([key, value]) => held[key] === value)) return;
    if (state.pending) {
      state.queued = { ...state.queued, ...change };
      cx.notify();
      return;
    }
    this.sendSharing(machine, change, cx);
  }

  sendSharing(machine, change, cx) {
    this.sharingState[machine].pending = change;
    cx.notify();
    cx.spawn(async (cx) => {
      const answer = await daemonCall("share.settings", { machine, ...change });
      const state = this.sharingState[machine];
      state.pending = undefined;
      if (answer.ok) state.settings = answer.result;
      else notify({ title: "Couldn't change sharing", body: `${answer.error?.message ?? "The daemon didn't answer."} Nothing changed.`, level: "needs" });
      const queued = state.queued;
      state.queued = undefined;
      if (queued) this.sendSharing(machine, queued, cx);
      else this.syncSharingFields(machine);
      cx.notify();
    });
  }

  focusSharingField(key, cx) {
    this.sharingFocused = key;
    this.sharingFocusMachine[key] = this.sharingMachine;
    cx.notify();
  }

  blurSharingField(key, cx) {
    if (this.sharingFocused === key) this.sharingFocused = null;
    this.saveSharingServer(key, cx);
    delete this.sharingFocusMachine[key];
  }

  // An address saves to the machine it was typed for. Emptied, it goes back to what the daemon holds, since a server can't be unset here.
  saveSharingServer(key, cx) {
    const machine = this.sharingFocusMachine[key];
    const settings = machine && this.sharingState[machine]?.settings;
    if (!settings) return;
    const field = key === "relay" ? this.relayInput : this.codeServerInput;
    const typed = field.value().trim();
    if (!typed) {
      if (machine === this.sharingMachine) field.set_value(settings[key]);
      return;
    }
    if (typed === settings[key]) return;
    this.writeSharing(machine, { [key]: typed }, cx);
  }

  // The address as a field: a field while sharing is on, the same box faded in place with the reason while it is off.
  sharingField(t, id, key, input, settings, on) {
    const box = (el) => el.w_full().h(32).px(10).rounded(RADIUS.control).border_1().bg(t.background).text_size(TEXT.field).text_color(t.foreground);
    if (on) return box(Input.new(input)).border_color(this.sharingFocused === key ? t.focus : t.field_border);
    return box(div().id(id).flex().items_center().overflow_hidden().border_color(t.field_border).opacity(FADE.disabled).tooltip("Turn on sharing to change this")).child(settings?.[key] ?? "");
  }

  sharingBlocks(t, cx) {
    const machines = this.setupMachines();
    if (!machines.includes(this.sharingMachine)) this.sharingMachine = "local";
    const machine = this.sharingMachine;
    const state = this.sharingState[machine];
    if (!state?.loading && this.sharingSeen !== sharing().changed) this.loadSharing(machine, cx);
    const loading = !state || state.loading;
    const settings = state?.settings;
    const place = machine === "local" ? "this computer" : machine;
    const enabled = state?.pending && "enabled" in state.pending ? state.pending.enabled : settings?.enabled === true;
    const queuedChange = { ...state?.pending, ...state?.queued };
    // An older daemon's reply has no relay_only: it reads as off.
    const relayOnly = "relay_only" in queuedChange ? queuedChange.relay_only : settings?.relay_only === true;
    const intro = h_flex().w_full().gap(10).items_center().flex_wrap()
      .child(this.machineTabs(t, "st-sharing-m", machines, machine, (name, cx) => {
        // What was typed belongs to the machine being left: it saves there before the fields show the next machine's.
        for (const key of Object.keys(this.sharingFocusMachine)) this.saveSharingServer(key, cx);
        this.sharingFocusMachine = {};
        this.sharingMachine = name;
        this.sharingFocused = null;
        this.syncSharingFields(name);
        this.loadSharing(name, cx);
      }))
      .child(div().w(12).h(12).flex_none().when(loading, (el) => el.child(svg("icons/ui/spinner.svg").size(12).text_color(t.working).spin(900))));
    const rows = settings
      ? [
        this.row(t, this.experimentalTitle(t, "sharing", `Allow sharing from ${place}`),
          `Off: ${place} accepts no connections. On: while a share is waiting or live, ktrlr opens an encrypted connection point for the guests you let in, and closes it when the last share ends.`,
          this.toggle(t, "st-sharing-enabled", enabled, (_e, cx) => this.writeSharing(machine, { enabled: !enabled }, cx), Boolean(state?.pending))),
        this.row(t, "Relay server", "Carries encrypted traffic when two computers can't connect directly. It can't read it.",
          this.sharingField(t, "st-sharing-relay", "relay", this.relayInput, settings, enabled), { below: true }),
        this.row(t, "Use the relay only",
          "Every connection goes through the relay server, also when you join someone's share, so nobody sees your LAN or VPN addresses. The link is slower. Applies the next time the connection point opens, not to shares already live.",
          div().id("st-sharing-relay-only-slot").flex_none().when(!enabled, (el) => el.tooltip("Turn on sharing to change this"))
            .child(this.toggle(t, "st-sharing-relay-only", relayOnly, (_e, cx) => this.writeSharing(machine, { relay_only: !relayOnly }, cx), !enabled))),
        this.row(t, "Code server", "Where a code finds its host. It sees a number and sealed messages, never the code's words.",
          this.sharingField(t, "st-sharing-code-server", "code_server", this.codeServerInput, settings, enabled), { below: true }),
      ]
      : [this.setupRow(t, "st-sharing-first", loading ? "Reading..." : "Not read", null, [t.dim, loading ? "Reading" : "None"]).opacity(loading ? FADE.inactive : 1)];
    return [
      [null, v_flex().w_full().gap(10)
        .child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("Share a conversation with guests who join with an invite link. Off by default and not usable yet."))
        .child(intro)],
      state?.error ? [null, div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(state.error)] : null,
      ["sharing", v_flex().w_full().id("st-sharing-rows").opacity(loading && settings ? FADE.inactive : 1).child(this.card(t, rows))],
    ].filter(Boolean);
  }

  setupSection(t, cx) {
    return this.stacked(this.setupBlocks(t, cx));
  }

  setupBlocks(t, cx) {
    const busy = this.setupMachines().some((m) => !this.setup[m] || this.setup[m].loading);
    const actions = h_flex().gap(8).items_center().flex_wrap()
      .child(this.button(t, "st-setup-again", "Check again", (_e, cx) => this.runSetupChecks(cx), busy))
      .child(this.button(t, "st-setup-welcome", "Run onboarding again", () => { run("app.welcome"); this.close(); }));
    return [
      [null, v_flex().w_full().gap(10)
        .child(div().px(2).text_size(TEXT.body).line_height("17px").text_color(t.muted).child("Whether each machine has what ktrlr needs. Pick a fix to apply it, then the checks run again."))
        .child(actions)],
      ...this.setupMachines().concat(daemonMachines().filter((m) => m.link !== "connected").map((m) => m.name)).map((name) => [name, this.setupGroup(t, name, cx)]),
    ];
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
          .text_color(t.warning).cursor_pointer().tooltip("Agents stop when you disconnect. Click for the fix.")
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
          .child(Input.new(this.renameInput).flex_1().min_w(0).h(32).px(10).rounded(RADIUS.control).border_1().border_color(this.renameFocused ? t.focus : t.field_border).bg(t.background).text_size(TEXT.field).text_color(t.foreground))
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
      .border_color(open ? t.focus : t.field_border)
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
      .bg(t.primary)
      .text_color(t.primary_foreground)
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
      .child(h_flex().gap(8)
        .child(this.button(t, "st-m-add", "Add a machine", () => run("mod.open", { name: "machine-add" })))
        .child(this.button(t, "st-m-pair-phone", "Pair a phone", () => { run("phone.pair", { machine: "local" }); this.close(); })
          .tooltip("A code the Ktrlr iPhone app scans to add this computer")));
    return this.group(t, "Machines", [...rows, footer], "Your computers, reached over ssh. Their terminals keep running when you disconnect.");
  }

  // Notifications ---------------------------------------------------------------

  // Changes `notifications` and nothing else in it; drops the old `notify_on`
  // the first save carries over.
  setNotifications(patch, cx) {
    this.change((p) => {
      p.notifications = { ...notificationsOf(p), ...patch };
      // A build before v0.1.362 refuses a settings.json that has this key, so only a person who turned it on has it.
      if (!p.notifications.always_show_needs_you) delete p.notifications.always_show_needs_you;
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
          .child(div().w(16).h(16).rounded(RADIUS.sm).border_1().border_color(on ? t.accent : t.field_border).bg(on ? t.accent : t.background).flex().items_center().justify_center()
            .when(on, (el) => el.child(svg("icons/ui/check.svg").size(11).text_color(t.accent_foreground))))
          .child(div().text_size(TEXT.field).text_color(t.foreground).child(label));
      }),
    );
  }

  clockField(t, state, faded) {
    return Input.new(state).w(64).h(28).px(8).rounded(RADIUS.control).border_1().border_color(this.quietFocused === state ? t.focus : t.field_border).bg(t.background)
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
      this.row(t, "Always show Needs you", "Keep the button in the page bar when nothing waits.", this.toggle(t, "st-n-needs-you", n.always_show_needs_you, set({ always_show_needs_you: !n.always_show_needs_you }))),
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
    return this.stacked(this.alertsBlocks(t, cx));
  }

  alertsBlocks(t, cx) {
    const { file, value } = this.soundChoice();
    const problem = value === "custom" ? soundProblem() : null;
    const name = file ? file.split(/[\\/]/).pop() : null;
    const detail = value === "none" ? "No sound." : problem ?? (name && value === "custom" ? name : "Ktrlr's own sounds.");
    const toasts = this.group(t, "Toasts", TOASTS.map((spec) => this.stepperRow(t, "st-toasts", ["notifications", "toasts"], spec)), "The pop-ups in the window's corner. Every notification also stays in the list under the bell.");
    return [["notifications", this.notifications(t, cx)], ["toasts", toasts], ["sounds", this.group(t, "Sounds", [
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
    ], "Pick a .wav, .mp3, .m4a, .aiff or .caf file. Ktrlr keeps a copy, so it still plays if the original moves.")]];
  }

  // Updates --------------------------------------------------------------

  updates(t) {
    return this.stacked(this.updatesBlocks(t));
  }

  updatesBlocks(t) {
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
      div().id(id).px(12).py(5).rounded(RADIUS.control).cursor_pointer().bg(t.primary).text_color(t.primary_foreground).text_size(TEXT.field).font_semibold().hover((s) => s.opacity(0.9)).on_click(f).child(label);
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
    return [
      ["channel", this.group(t, "Channel", this.channelRows(t, u))],
      ["versions", this.group(t, "Versions", [
        this.row(t, `Ktrlr ${u.app.version}`, app[0], h_flex().max_w_full().flex_wrap().gap(8)
          .when(Boolean(app[1]), (el) => el.child(app[1]))),
        this.row(t, `herdr-core ${c.version ?? ""}`, core[0], core[1] ?? div()),
        this.row(t, `ktrl daemon ${d.version ?? ""}`, daemon, div()),
      ], "Ktrlr looks for updates every hour and tells you in the corner. herdr-core runs your terminals, so they keep running through its updates. The ktrl daemon keeps tasks for the app, the ktrl command and agents; Ktrlr starts it and updates it with the app, and it keeps running when Ktrlr quits.")],
      ["daily-count", this.group(t, "Daily count", [this.dailyCountRow(t, u)])],
    ];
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
      .child(div().id("st-daily-count-doc").text_color(t.accent_text).cursor_pointer().hover((s) => s.underline()).on_click((_e, cx) => cx.open_url(DAILY_COUNT_DOC)).child("What is sent"));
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

  // Experimental features will change: the badge says so next to the name.
  experimentalTitle(t, id, title) {
    return h_flex()
      .gap(8)
      .items_center()
      .child(title)
      .child(
        div()
          .id(`st-experimental-${id}`)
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
  }

  // Sharing is a daemon setting of this computer, not a feature record: the switch reads and writes share.enabled like the Sharing page does.
  sharingFeatureRow(t, cx) {
    const state = this.sharingState.local;
    if (!state?.loading && this.sharingSeen !== sharing().changed) this.loadSharing("local", cx);
    const settings = state?.settings;
    const unread = !settings;
    const enabled = state?.pending && "enabled" in state.pending ? state.pending.enabled : settings?.enabled === true;
    const sw = this.toggle(t, "st-feature-sharing", enabled, (_e, cx) => this.writeSharing("local", { enabled: !enabled }, cx), unread || Boolean(state?.pending));
    const row = this.row(t, this.experimentalTitle(t, "sharing", "Session sharing"),
      "Lets guests join a conversation on this computer with an invite link. Other machines: Settings > Sharing.",
      unread ? sw.opacity(FADE.inactive) : sw);
    if (!(unread && state?.error)) return row;
    return v_flex().w_full().child(row)
      .child(div().id("st-feature-sharing-error").px(SETTING.padX).pb(SETTING.padY).text_size(TEXT.body).line_height("17px").text_color(t.danger).child(state.error));
  }

  featureToggles(t, cx) {
    const rows = features().map((f) =>
      this.row(t, f.experimental ? this.experimentalTitle(t, f.id, f.title) : f.title, f.about, this.toggle(t, `st-feature-${f.id}`, f.enabled, () => run("feature.set", { id: f.id, enabled: !f.enabled }))),
    );
    rows.push(this.sharingFeatureRow(t, cx));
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
    if (id === "sharing") this.loadSharing(this.sharingMachine, cx);
    if (id === "features") this.loadSharing("local", cx);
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

  setNavQuery(query, cx) {
    if (query === this.navText()) return;
    this.navQuery = query;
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

  // Every page the nav shows, in its order: a plugin's page comes right after Plugins.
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

  // The page list: a heading per group, then its pages. The Plugins group lists a page per installed plugin under Plugins.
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
              .when(e.faded, (el) => el.opacity(FADE.inactive).tooltip(`Off on ${this.machineInText(this.pluginsOn(this.pluginData))}`));
          }
          const s = item.section;
          // A plugin page with no entry of its own keeps Plugins selected.
          const on = s.id === this.section || (s.id === "plugins" && Boolean(page) && !listed);
          return this.navRow(t, s.id, on, s.title, s.icon)
            .when(s.id === "updates" && (waiting || pulled), (el) => el.child(div().id("st-nav-updates-dot").w(7).h(7).rounded(RADIUS.sm).bg(pulled ? t[LEVEL.error.token] : t.accent)));
        }))));
  }

  // The nav's own name for the open page, so the strip and the nav entry never differ. A plugin's page sits under Plugins and
  // keeps its name for its own heading.
  sectionTitle() {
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
        if (this.addPlugin && !this.picking) {
          if (this.addPluginKey(e, cx)) {
            cx.stop_propagation();
            cx.notify();
          }
          return;
        }
        if (this.machineEdit || this.inputEdit || this.titleEdit) {
          if (k === "escape") { this.machineEdit = null; this.inputEdit = null; this.titleEdit = null; }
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
          .child(Scrollbar.vertical("st-body").mode("always").absolute().inset_0()))
          .children([this.pageStrip(t)].filter(Boolean)),
      )
      .child(this.nav.edge("st-nav-edge"))
      .children([this.addPluginLayer(t)].filter(Boolean));
  }
}
