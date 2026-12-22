// The whole sign-in against a pretend ChatGPT that checks what a real one would.
import { afterEach, beforeEach, expect, test } from "bun:test";
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PLAN_SCOPE, type Server } from "./oauth.js";
import { freshToken, signIn, signOut, status, type System } from "./session.js";
import { Store } from "./store.js";

const HOUR = 3_600_000;
const base64url = (value: string | ArrayBuffer) => Buffer.from(value as string).toString("base64url");
/// Not a real cipher, but the text is not stored as it is.
const cipher = {
  encrypt: (text: string) => Buffer.from(text).map((byte) => byte ^ 0x5a),
  decrypt: (bytes: Uint8Array) => Buffer.from(bytes.map((byte) => byte ^ 0x5a)).toString(),
};
const method = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]) };
const { privateKey, publicKey } = await crypto.subtle.generateKey(method, true, ["sign", "verify"]);
const jwk = { ...(await crypto.subtle.exportKey("jwk", publicKey)), kid: "k1" };

let folder: string;
let store: Store;
let server: ReturnType<typeof Bun.serve>;
let system: System;
/// What the pretend server got.
let asked: URLSearchParams;
let posts: { path: string; fields: URLSearchParams }[];
/// How it misbehaves.
let claims: Record<string, unknown>;
let answer: Record<string, string>;
let failure: { status: number; body: unknown } | undefined;
let scope: string;
/// The page the browser showed in the end.
let page: Promise<Response>;

async function idToken(clientId: string): Promise<string> {
  const now = Date.now() / 1000;
  const body = { iss: system.server.issuer, aud: clientId, sub: "user-1", email: "a@example.com", exp: now + 3600, nonce: asked.get("nonce"), ...claims };
  const text = `${base64url(JSON.stringify({ alg: "RS256", kid: "k1" }))}.${base64url(JSON.stringify(body))}`;
  return `${text}.${base64url(await crypto.subtle.sign(method, privateKey, Buffer.from(text)))}`;
}

beforeEach(async () => {
  folder = await mkdtemp(join(tmpdir(), "glagol-login-"));
  store = new Store(folder, cipher);
  [posts, claims, answer, failure, scope] = [[], {}, {}, undefined, `openid ${PLAN_SCOPE}`];
  server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname;
      if (path === "/keys") return Response.json({ keys: [jwk] });
      const fields = new URLSearchParams(await request.text());
      posts.push({ path, fields });
      if (failure) return Response.json(failure.body, { status: failure.status });
      if (path === "/revoke") return new Response();
      if (fields.get("grant_type") === "authorization_code") {
        const digest = await crypto.subtle.digest("SHA-256", Buffer.from(fields.get("code_verifier")!));
        if (base64url(digest) !== asked.get("code_challenge") || fields.get("redirect_uri") !== asked.get("redirect_uri")) {
          return Response.json({ error: "invalid_grant" }, { status: 400 });
        }
      }
      const number = posts.length;
      return Response.json({
        access_token: `access-${number}`, refresh_token: `refresh-${number}`, token_type: "Bearer", expires_in: 3600, scope,
        id_token: asked && (await idToken(fields.get("client_id")!)),
      });
    },
  });
  const at = `http://127.0.0.1:${server.port}`;
  const urls: Server = { issuer: at, authorize: `${at}/authorize`, token: `${at}/token`, revoke: `${at}/revoke`, keys: `${at}/keys` };
  system = {
    server: urls,
    store,
    alone: (work) => work(),
    openBrowser(url) {
      asked = new URL(url).searchParams;
      const back = new URL(asked.get("redirect_uri")!);
      const isNew = asked.get("client_id") === "dynamic_agent_client";
      const query = { code: "code", state: asked.get("state")!, ...(isNew && { client_id: "app-1" }), ...answer };
      back.search = new URLSearchParams(query).toString();
      page = fetch(back);
    },
  };
});

afterEach(async () => {
  await server.stop(true);
  await rm(folder, { recursive: true, force: true });
});

const saved = (expiresIn: number) => store.save({
  clientId: "app-1", subject: "user-1", email: "a@example.com",
  tokens: { accessToken: "old", refreshToken: "refresh-old", expiresAt: Date.now() + expiresIn, scopes: [PLAN_SCOPE] },
});

test("the first sign-in registers, the token works at once", async () => {
  expect(await signIn(system)).toEqual({ sharing: true });
  expect((await page).status).toBe(200);
  expect(asked.get("client_id")).toBe("dynamic_agent_client");
  expect(asked.get("agent_name_hint")).toBe("GLaGOL");
  expect(asked.get("ext_agent_host_id")).toBe(await store.hostId());
  expect(asked.get("redirect_uri")).toMatch(/^http:\/\/127\.0\.0\.1:\d+\/auth\/callback$/);
  expect(posts[0]!.fields.get("client_id")).toBe("app-1");
  expect((await freshToken(system)).accessToken).toBe("access-1");
  expect(await status(system)).toEqual({ status: "connected", sharing: true });
  for (const name of await readdir(folder)) {
    expect(await readFile(join(folder, name), "utf8")).not.toMatch(/access-1|refresh-1|example\.com/);
  }
});

test("the next sign-in keeps the registration", async () => {
  await saved(HOUR);
  await signIn(system);
  expect(asked.get("client_id")).toBe("app-1");
  expect(asked.has("agent_name_hint")).toBe(false);
  expect(asked.get("login_hint")).toBe("a@example.com");
});

test("a refused plan is not a working sign-in", async () => {
  scope = "openid";
  expect(await signIn(system)).toEqual({ sharing: false });
  await expect(freshToken(system)).rejects.toMatchObject({ code: "sharing_not_enabled" });
});

test.each([
  ["access_denied", () => { answer = { error: "access_denied" }; }],
  ["invalid_callback", () => { answer = { client_id: "" }; }],
  ["invalid_callback", () => { answer = { client_id: "dynamic_agent_client" }; }],
  ["invalid_callback", () => { answer = { iss: "https://evil.example" }; }],
  ["invalid_id_token", () => { claims = { nonce: "other" }; }],
  ["invalid_id_token", () => { claims = { aud: "app-2" }; }],
  ["invalid_id_token", () => { claims = { iss: "https://evil.example" }; }],
  ["invalid_id_token", () => { claims = { exp: Date.now() / 1000 - 600 }; }],
  ["unavailable", () => { failure = { status: 503, body: {} }; }],
])("%s: nothing is saved", async (code, spoil) => {
  spoil();
  await expect(signIn(system)).rejects.toMatchObject({ code });
  expect(await store.load()).toBeUndefined();
});

test("a token with another signature is refused", async () => {
  const original = jwk.n;
  const other = await crypto.subtle.generateKey(method, true, ["sign", "verify"]);
  jwk.n = (await crypto.subtle.exportKey("jwk", other.publicKey)).n;
  try {
    await expect(signIn(system)).rejects.toMatchObject({ code: "invalid_id_token" });
  } finally {
    jwk.n = original;
  }
});

test("a stranger's request does not end the sign-in", async () => {
  const open = system.openBrowser;
  system.openBrowser = (url) => {
    const back = new URL(new URL(url).searchParams.get("redirect_uri")!);
    back.search = "code=stolen&state=guess&client_id=evil";
    void fetch(back).then((response) => {
      expect(response.status).toBe(400);
      open(url);
    });
  };
  expect(await signIn(system)).toEqual({ sharing: true });
});

test("another account does not replace the saved one", async () => {
  await saved(HOUR);
  claims = { sub: "user-2" };
  await expect(signIn(system)).rejects.toMatchObject({ code: "another_account" });
  expect((await store.load())!.tokens!.accessToken).toBe("old");
});

test("a fresh token is given without the network", async () => {
  await saved(HOUR);
  expect((await freshToken(system)).accessToken).toBe("old");
  expect(posts).toEqual([]);
});

test("an expired token is replaced, and the new refresh token is kept", async () => {
  await saved(-HOUR);
  expect((await freshToken(system)).accessToken).toBe("access-1");
  expect(Object.fromEntries(posts[0]!.fields)).toEqual({
    grant_type: "refresh_token", client_id: "app-1", refresh_token: "refresh-old", resource: "https://api.openai.com/v1",
  });
  expect((await store.load())!.tokens!.refreshToken).toBe("refresh-1");
});

test.each([{ error: "invalid_grant" }, { error: { code: "refresh_token_reused" } }])("a dead sign-in is forgotten: %p", async (body) => {
  await saved(-HOUR);
  failure = { status: 400, body };
  await expect(freshToken(system)).rejects.toMatchObject({ code: "sign_in_required" });
  expect(await store.load()).toEqual({ clientId: "app-1", subject: "user-1", email: "a@example.com" });
});

test("a broken connection does not sign the user out", async () => {
  await saved(-HOUR);
  failure = { status: 503, body: {} };
  await expect(freshToken(system)).rejects.toMatchObject({ code: "unavailable" });
  expect((await store.load())!.tokens!.refreshToken).toBe("refresh-old");
  await saved(3 * 60_000);
  expect((await freshToken(system)).accessToken).toBe("old");
});

test("sign-out revokes the token and forgets the account", async () => {
  await saved(HOUR);
  expect(await signOut(system)).toEqual({ revoked: true });
  expect(posts[0]!.path).toBe("/revoke");
  expect(posts[0]!.fields.get("token")).toBe("refresh-old");
  expect(await store.load()).toBeUndefined();
});

test("sign-out without the server still clears this computer", async () => {
  await saved(HOUR);
  failure = { status: 400, body: {} };
  expect(await signOut(system)).toEqual({ revoked: false });
  expect(await store.load()).toBeUndefined();
});

test("a damaged file asks to sign in and does not prevent it", async () => {
  await writeFile(join(folder, "session.json"), "{");
  await expect(freshToken(system)).rejects.toMatchObject({ code: "session_damaged" });
  expect(await signIn(system)).toEqual({ sharing: true });
});

test("the sign-in of version 0.1.0 is moved", async () => {
  const profile = {
    id: "p", clientId: "app-0", subject: "user-1", identity: { email: "a@example.com" }, scopes: [PLAN_SCOPE],
    credentials: { accessToken: "a", refreshToken: "r", expiresAt: Date.now() + HOUR },
  };
  const ciphertext = Buffer.from(cipher.encrypt(JSON.stringify({ profiles: [profile], activeProfileId: "p" }))).toString("base64");
  await writeFile(join(folder, "chatgpt-auth.json"), JSON.stringify({ version: 3, ciphertext }));
  expect((await freshToken(system)).accessToken).toBe("a");
  expect(await readdir(folder)).toEqual(["session.json"]);
});
