import { describe, expect, test } from "bun:test";
import { exportedFunctions, guards, stripComments, touched, unstubbed } from "./prepush-guards";

describe("stripComments", () => {
  test("matches comment_only_edit_matches_gate_one in tests/api_lock.rs", () => {
    const a = '/** old */\nexport function home(): "/* literal */";\n';
    const b = '// new banner\n/** rewritten\n * multi-line */\nexport function home(): "/* literal */";\n';
    expect(stripComments(a)).toBe(stripComments(b));
    expect(stripComments(a)).not.toBe(stripComments("export function home(): string | null;\n"));
  });

  test("keeps comment markers inside strings and escaped quotes", () => {
    expect(stripComments("const a = 'it\\'s // not a comment';")).toBe("const a = 'it\\'s // not a comment';");
    expect(stripComments("const u = `http://x`; // gone")).toBe("const u = `http://x`;");
  });
});

describe("kitchen-sink stub", () => {
  const dts = "export function home(): string;\n  export function supports(op: string): boolean;\nexport const x: number;\n";

  test("reads exported functions as tests/kitchen_sink.rs does", () => {
    expect(exportedFunctions(dts)).toEqual(["home", "supports"]);
  });

  test("names the functions build_ktrlr_stub does not register", () => {
    const rust = 'fn build_ktrlr_stub(state: S) -> HostModule {\n    ("home", json!("/")),\n}\n\nfn other() { "supports" }\n';
    expect(unstubbed(dts, rust)).toEqual(["supports"]);
  });
});

describe("path mapping", async () => {
  const all = await guards();
  const names = (paths: string[]) => touched(all, paths).map(g => g.name);

  test("a dependency change runs the notices guard", () => {
    expect(names(["Cargo.lock"])).toEqual(["notices"]);
    expect(names(["crates/ktrl/Cargo.toml"])).toEqual(["notices"]);
  });

  test("a mod API change runs the API guard", () => {
    expect(names(["defaults/ktrlr.d.ts"])).toEqual(["mod API lock"]);
    expect(names(["tests/fixtures/kitchen-sink/main.js"])).toEqual(["mod API lock"]);
    expect(names(["api/released/ktrlr.d.ts"])).toEqual(["mod API lock"]);
  });

  test("other paths run no guard", () => {
    expect(names(["src/window.rs", "site/docs/start/install.md", "defaults/ktrlr.d.ts.bak"])).toEqual([]);
  });
});

test("today's tree passes the API lock and stub checks", async () => {
  const api = (await guards()).find(g => g.name === "mod API lock")!;
  expect(await api.check()).toEqual([]);
}, 60_000);
