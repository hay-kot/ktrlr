import { expect, test } from "bun:test";
import { startOrder, testBinaries } from "./test-rust";

const artifact = (pkg: string, kind: string, name: string, test: boolean, executable: string | null) =>
  JSON.stringify({
    reason: "compiler-artifact",
    package_id: `path+file:///repo/crates/${pkg}#${pkg}@0.1.0`,
    manifest_path: `/repo/crates/${pkg}/Cargo.toml`,
    target: { kind: [kind], name },
    profile: { test },
    executable,
  });

test("only test executables count, each run from its package's folder", () => {
  const messages = [
    artifact("ktrlr-daemon", "test", "sessions", true, "/repo/target/debug/deps/sessions-1"),
    artifact("ktrlr-daemon", "lib", "ktrlr_daemon", false, null),
    artifact("ktrl", "bin", "ktrl", false, "/repo/target/debug/ktrl"),
    '{"reason":"build-finished","success":true}',
    "",
  ].join("\n");
  expect(testBinaries(messages)).toEqual([{ name: "ktrlr-daemon test sessions", exe: "/repo/target/debug/deps/sessions-1", dir: "/repo/crates/ktrlr-daemon" }]);
});

test("a package in a folder of its own name has no name in its id", () => {
  const message = JSON.parse(artifact("ktrlr-daemon", "test", "sessions", true, "/x"));
  message.package_id = "path+file:///repo/crates/ktrlr-daemon#0.1.353";
  expect(testBinaries(JSON.stringify(message))[0].name).toBe("ktrlr-daemon test sessions");
});

test("new binaries start first, then the slowest of the last run", () => {
  const binary = (name: string) => ({ name, exe: name, dir: "/" });
  const order = startOrder([binary("fast"), binary("new"), binary("slow")], { fast: 1, slow: 100 });
  expect(order.map(b => b.name)).toEqual(["new", "slow", "fast"]);
});
