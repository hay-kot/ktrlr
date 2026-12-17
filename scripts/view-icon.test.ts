import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";
import { loadUi } from "./ktrlr-ui";
import { modFunction } from "./mod-function";

type Item = [string, string, Record<string, unknown>, boolean?];

// The menu mod's items for a target, with these page tabs and saved views.
async function menuItems(target: { tab: string; target: Record<string, unknown> }, pages: unknown[], views: unknown = {}) {
  const url = new URL("../defaults/mods/menu/main.js", import.meta.url);
  const text = (await readFile(url, "utf8")).replace(/^import .*;\n/gm, "").replace("export default class Menu extends View", "class Menu extends View");
  const bindings: Record<string, unknown> = {
    View: class {}, div: () => ({}), svg: () => ({}), shell: () => shellStub(), v_flex: () => ({}), h_flex: () => ({}),
    run() {}, props: () => target, closeOverlay() {}, theme: () => ({}), keys: () => [], window: () => null,
    terminals: () => [], spaces: () => [], panes: () => [], viewKinds: () => [], setShared() {}, shared: () => null,
    pages: () => pages, views: () => views, formatShortcut: (await loadUi()).formatShortcut,
  };
  const { items, menuIcon } = modFunction(bindings, `${text}\nreturn { items, menuIcon };`);
  return { items: items(target) as Item[], menuIcon };
}

const onView = { id: "p2", layout: "code", view: { id: "inbox", name: "Inbox", edited: false, icon: null } };
const plain = { id: "p1", layout: "code", view: null };

test("a page tab on a saved view offers Icon…, and one without a view does not", async () => {
  const viewTab = await menuItems({ tab: "page", target: { id: "p2" } }, [plain, onView]);
  expect(viewTab.items.find(i => i[0] === "Icon…")).toEqual(["Icon…", "saved_view.icon", { id: "p2" }]);
  const plainTab = await menuItems({ tab: "page", target: { id: "p1" } }, [plain, onView]);
  expect(plainTab.items.map(i => i[0])).not.toContain("Icon…");
});

test("the view switcher offers Icon… only while the tab shows a view", async () => {
  const views = { code: [{ id: "inbox", name: "Inbox" }] };
  expect((await menuItems({ tab: "view", target: { id: "p2" } }, [onView], views)).items.map(i => i[0])).toContain("Icon…");
  expect((await menuItems({ tab: "view", target: { id: "p1" } }, [plain], views)).items.map(i => i[0])).not.toContain("Icon…");
});

test("the icon picker lists the app's icons with the view's one checked, after Default", async () => {
  const icons = [["code", "Code"], ["inbox", "Inbox"], ["chats", "Chats"]];
  const { items, menuIcon } = await menuItems({ tab: "icon", target: { id: "p2", icons, current: "inbox" } }, [onView]);
  expect(items).toEqual([
    ["Default", "saved_view.icon", { id: "p2", icon: null }, false],
    ["Code", "saved_view.icon", { id: "p2", icon: "code" }, false],
    ["Inbox", "saved_view.icon", { id: "p2", icon: "inbox" }, true],
    ["Chats", "saved_view.icon", { id: "p2", icon: "chats" }, false],
  ]);
  expect(menuIcon("saved_view.icon", { id: "p2", icon: "inbox" })).toBe("mods/page-bar/inbox.svg");
  const unset = await menuItems({ tab: "icon", target: { id: "p2", icons, current: null } }, [onView]);
  expect(unset.items[0][3]).toBe(true);
});
