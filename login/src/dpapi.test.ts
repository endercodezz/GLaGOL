import { expect, test } from "bun:test";
import { dpapi } from "./dpapi.js";

test("round-trips text and does not store it in the clear", async () => {
  const secret = JSON.stringify({ token: "secret-value", имя: "Говорун", long: "x".repeat(20_000) });
  const sealed = await dpapi.encrypt(secret);
  expect(Buffer.from(sealed).includes("secret-value")).toBe(false);
  expect(await dpapi.decrypt(sealed)).toBe(secret);
});

test("rejects damaged data", async () => {
  const sealed = await dpapi.encrypt("secret");
  sealed[sealed.length - 1]! ^= 0xff;
  expect(() => dpapi.decrypt(sealed)).toThrow();
});
