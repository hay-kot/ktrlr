import { test, expect } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";

const anything: any = new Proxy(function () {}, { get: () => anything, apply: () => anything });

async function load(file: string, exports: string, extra: Record<string, unknown>, data: Map<string, string>) {
  const source = (await readFile(new URL(`../defaults/mods/${file}`, import.meta.url), "utf8"))
    .replace(/^import .*;\n/gm, "").replace(/export default class (\w+)/, "class $1").replace(/^export /gm, "");
  const globals: Record<string, unknown> = {
    View: class {}, props: () => ({}), spaces: () => [], agents: () => [], ScrollHandle: { new: () => ({}) },
    shell: () => shellStub(), checking: () => false, window: () => null, layoutOptions: () => ({}),
    div: anything, svg: anything, image: anything, h_flex: anything, v_flex: anything,
    GROUP_HEIGHT: 30, ROW_INSET: 16, ROW_RIGHT: 12, ROW_STEP: 16, guides: anything, quietSelection: anything,
    CHEVRON: 12, ROW_BUTTON: 22, ROW_ICON: 14, scopeOf: () => [], allAgents: () => [], machines: () => [], panes: () => [],
    localStorage: { getItem: (key: string) => data.get(key) ?? null, setItem: (key: string, value: string) => data.set(key, value), removeItem: (key: string) => data.delete(key) },
    ...extra,
  };
  return new Function(...Object.keys(globals), `${source}; return ${exports};`)(...Object.values(globals));
}

const cx = { timer: { every() {} } };

async function agentList(values: Record<string, string>) {
  const data = new Map(Object.entries(values));
  const AgentList = await load("sheet-side/agents.js", "AgentList", {}, data);
  return { view: new AgentList(cx, true), data };
}

async function spaceList(values: Record<string, string>) {
  const data = new Map(Object.entries(values));
  const SpaceList = await load("sheet-side/spaces.js", "SpaceList", { checking: () => true }, data);
  return { view: new SpaceList(cx, true), data };
}

async function tabBar(values: Record<string, string>) {
  const data = new Map(Object.entries(values));
  const Tabs = await load("sheet-tabs/main.js", "Tabs", {}, data);
  const view = new Tabs();
  view.init({}, cx);
  return { view, data };
}

for (const raw of ["{{{not json", "null", "42", '"old shape"', "[]"]) {
  test(`agents recover invalid changed state: ${raw}`, async () => {
    const { view, data } = await agentList({ "agents.changed": raw });
    view.track([{ address: "t1", status: "working" }], 123);
    expect(JSON.parse(data.get("agents.changed")!)).toEqual({ t1: { s: "working", at: 123 } });
  });
  test(`tabs recover invalid panel map: ${raw}`, async () => {
    const { view, data } = await tabBar({ panels: raw });
    view.syncPanel({ id: "s1" }, { hidden: true }, {}, [], { timer: { after() {} } });
    expect(JSON.parse(data.get("panels")!)).toEqual({ s1: null });
  });
}

for (const raw of ["{{{not json", "null", "42", '"old shape"', "{}"]) {
  test(`spaces recover invalid folded machines: ${raw}`, async () => {
    const { view } = await spaceList({ "machines.folded": raw });
    expect([...view.folded]).toEqual(raw === '"old shape"' ? [...new Set("old shape")] : []);
  });
}

for (const raw of ["{{{not json", "null", "42", '"old shape"', "[]", '{"cloud":null}', '{"cloud":42}']) {
  test(`spaces recover invalid reconnect state: ${raw}`, async () => {
    const { view } = await spaceList({ "machines.reconnecting": raw });
    expect(view.reconnecting).toEqual({});
  });
}

test("valid saved state is retained and reconnects are ready to retry", async () => {
  const { view: agents } = await agentList({ "agents.changed": '{"t1":{"s":"idle","at":123}}' });
  expect(agents.changed).toEqual({ t1: { s: "idle", at: 123 } });
  const { view: spaces } = await spaceList({ "machines.reconnecting": '{"cloud":{"busy":true,"removed":true}}', "machines.folded": '["cloud"]' });
  expect(spaces.reconnecting).toEqual({ cloud: { busy: false, removed: true } });
  expect([...spaces.folded]).toEqual(["cloud"]);
  const { view: tabs, data } = await tabBar({ panels: '{"s1":"files"}' });
  tabs.syncPanel({ id: "s1" }, { hidden: false }, { active: "files" }, ["files"], { timer: { after() {} } });
  expect(JSON.parse(data.get("panels")!)).toEqual({ s1: "files" });
});
