import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { shellStub } from "./shell-stub";

// The secret dialog writes the value to plugin_secret.set and nowhere else.
const source = await readFile(new URL("../defaults/mods/plugin-secret/main.js", import.meta.url), "utf8");

function setup(answers: Record<string, any> = {}, given: any = {}) {
  const calls: [string, any][] = [];
  const closed: string[] = [];
  const sharedWrites: [string, unknown][] = [];
  let text = "";
  let masked = false;
  const field = {
    on() {}, focus() {}, value: () => text, set_value: (next: string) => { text = next; },
    set_masked: (on: boolean) => { masked = on; },
  };
  const values = {
    shell: () => shellStub(),
    View: class {}, div() {}, svg() {}, v_flex() {}, h_flex() {}, Input: {},
    InputState: { new: () => field },
    theme: () => ({}),
    props: () => ({ overlay: "o1", machine: "box", plugin: "homelab", key: "token", env: "KTRLR_INPUT_TOKEN", set: true, ...given }),
    closeOverlay: (id: string) => closed.push(id),
    shared: () => 2,
    setShared: (key: string, value: unknown) => sharedWrites.push([key, value]),
    daemonCall: async (method: string, input: any) => {
      calls.push([method, input]);
      return answers[method] ?? { ok: true, result: {} };
    },
  };
  const Dialog = new Function(...Object.keys(values), source.replace(/^import .*;\n/gm, "").replace("export default class PluginSecret", "return class PluginSecret"))(...Object.values(values));
  const view = new Dialog();
  const cx = { notify() {}, focus_handle() {}, timer: { after() {} } };
  view.init({}, cx);
  return { view, cx, calls, closed, sharedWrites, type: (next: string) => { text = next; }, typed: () => text, masked: () => masked };
}

test("Save sends the typed value to the machine's store, clears the field and closes", async () => {
  const d = setup();
  expect(d.masked()).toBe(true);
  d.view.save(d.cx);
  expect(d.calls, "nothing typed, nothing sent").toEqual([]);
  d.type("s3cret");
  await d.view.save(d.cx);
  expect(d.calls).toEqual([["plugin_secret.set", { machine: "box", plugin: "homelab", key: "token", value: "s3cret" }]]);
  expect(d.typed()).toBe("");
  expect(d.closed).toEqual(["o1"]);
  expect(d.sharedWrites).toEqual([["settings.plugin-secret-saved", 3]]);
  expect(JSON.stringify(d.sharedWrites)).not.toContain("s3cret");
});

test("a refusal stays in the dialog with the daemon's words", async () => {
  const d = setup({ "plugin_secret.set": { ok: false, error: { message: "a caller that is an agent's session is refused", hint: "ask the person" } } });
  d.type("s3cret");
  await d.view.save(d.cx);
  expect(d.closed).toEqual([]);
  expect(d.view.error).toBe("a caller that is an agent's session is refused. ask the person.");
  expect(d.sharedWrites).toEqual([]);
});

test("Remove unsets the stored secret without a value", async () => {
  const d = setup();
  await d.view.call("unset", {}, d.cx);
  expect(d.calls).toEqual([["plugin_secret.unset", { machine: "box", plugin: "homelab", key: "token" }]]);
  expect(d.closed).toEqual(["o1"]);
});
