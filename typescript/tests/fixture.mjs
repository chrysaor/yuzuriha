// Only the compiled repository fixture belongs here. This is a test, not a sandbox.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const js = execFileSync("cargo", [
  "run", "--locked", "--quiet", "--manifest-path",
  fileURLToPath(new URL("../Cargo.toml", import.meta.url)), "--example", "prepare"
], { maxBuffer: 128 * 1024, timeout: 120_000 });
const { default: execute } = await import("data:text/javascript;base64," + js.toString("base64"));
const calls = [];
const result = await execute({
  input: { id: "demo" },
  tools: { async lookup(id) { calls.push(id); return 41; } },
});
assert.deepEqual(calls, ["demo"]);
assert.equal(result, 42);
const denied = new Error("denied");
await assert.rejects(execute({
  input: { id: "demo" },
  tools: { async lookup() { throw denied; } },
}), error => error === denied);
console.log("Trusted TypeScript fixture returned 42 and propagated a tool rejection.");
