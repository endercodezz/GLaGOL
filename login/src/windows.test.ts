import { expect, test } from "bun:test";
import { alone } from "./windows.js";

test("two copies do not work at the same time", async () => {
  const name = `GLaGOL-test-${crypto.randomUUID()}`;
  const module = JSON.stringify(new URL("./windows.ts", import.meta.url).href);
  const script = `const { alone } = await import(${module});
    await alone(${JSON.stringify(name)}, async () => { console.log("in"); await Bun.sleep(700); console.log("out " + Date.now()); });`;
  const other = Bun.spawn([process.execPath, "-e", script], { stdout: "pipe" });
  const reader = other.stdout.getReader();
  await reader.read();
  const mine = await alone(name, async () => Date.now());
  const theirs = Number(new TextDecoder().decode((await reader.read()).value).split(" ")[1]);
  expect(mine).toBeGreaterThanOrEqual(theirs);
});
