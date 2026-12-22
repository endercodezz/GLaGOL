// Sign in with ChatGPT, written from the public description of the protocol:
// https://developers.openai.com/siwc/token-sharing-open-source/sign-in
// It is OAuth 2.0 with PKCE (RFC 7636), a loopback redirect (RFC 8252) and an OpenID Connect ID token.

export class LoginError extends Error {
  constructor(readonly code: string, message: string) {
    super(message);
  }
}

/// From https://auth.openai.com/.well-known/openid-configuration. Fixed here, so nothing can redirect the tokens.
export const OPENAI = {
  issuer: "https://auth.openai.com",
  authorize: "https://auth.openai.com/api/accounts/authorize",
  token: "https://auth.openai.com/api/accounts/oauth/token",
  revoke: "https://auth.openai.com/api/accounts/oauth/revoke",
  keys: "https://auth.openai.com/.well-known/jwks.json",
};
export type Server = typeof OPENAI;

/// The first sign-in goes under this name, and the answer brings the real client ID.
const NEW_CLIENT = "dynamic_agent_client";
const RESOURCE = "https://api.openai.com/v1";
/// The permission to spend the user's ChatGPT plan.
export const PLAN_SCOPE = "chatgpt.tokens.use.direct";
const SCOPE = `openid profile email offline_access resource.invoke ${PLAN_SCOPE}`;
/// The saved sign-in is of no use after these; anything else can pass by itself.
const DEAD_TOKEN = new Set([
  "invalid_grant", "invalid_refresh_token", "token_expired",
  "refresh_token_expired", "refresh_token_invalidated", "refresh_token_reused",
]);
const TIMEOUT_MS = 30_000;
/// The clock of the computer may be a little wrong.
const CLOCK_SKEW_S = 300;

export interface Tokens {
  accessToken: string;
  refreshToken: string;
  /// Milliseconds since 1970.
  expiresAt: number;
  scopes: string[];
}

export interface Identity {
  subject: string;
  email?: string;
}

export interface Attempt {
  state: string;
  nonce: string;
  verifier: string;
  redirectUri: string;
  /// Missing in the first sign-in.
  clientId?: string;
}

const base64url = (bytes: ArrayBuffer | Uint8Array) => Buffer.from(bytes as Uint8Array).toString("base64url");
const random = () => base64url(crypto.getRandomValues(new Uint8Array(32)));

export function newAttempt(redirectUri: string, clientId?: string): Attempt {
  return { state: random(), nonce: random(), verifier: random(), redirectUri, clientId };
}

export async function authorizeUrl(server: Server, attempt: Attempt, hostId: string, email?: string): Promise<string> {
  const url = new URL(server.authorize);
  const challenge = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(attempt.verifier));
  const query: Record<string, string | undefined> = {
    client_id: attempt.clientId ?? NEW_CLIENT,
    agent_name_hint: attempt.clientId ? undefined : "GLaGOL",
    ext_agent_host_id: hostId,
    // `id_token_hint` is not used: the address goes to the browser as a launch parameter.
    login_hint: attempt.clientId ? email : undefined,
    response_type: "code",
    redirect_uri: attempt.redirectUri,
    scope: SCOPE,
    resource: RESOURCE,
    state: attempt.state,
    nonce: attempt.nonce,
    code_challenge_method: "S256",
    code_challenge: base64url(challenge),
  };
  for (const [name, value] of Object.entries(query)) if (value !== undefined) url.searchParams.set(name, value);
  return url.href;
}

/// Turns the answer from the browser into tokens. `state` is already checked by the listener.
export async function finish(server: Server, attempt: Attempt, answer: URLSearchParams) {
  const issuer = answer.get("iss");
  if (issuer !== null && issuer !== server.issuer) throw new LoginError("invalid_callback", "Ответ пришёл не от ChatGPT.");
  const error = answer.get("error");
  if (error === "access_denied") throw new LoginError("access_denied", "Ты не разрешил вход.");
  if (error) throw new LoginError("sign_in_failed", "ChatGPT не завершил вход. Попробуй ещё раз.");
  const code = answer.get("code");
  const issued = answer.get("client_id");
  const clientId = attempt.clientId ?? issued;
  if (!code || !clientId || clientId === NEW_CLIENT) throw new LoginError("invalid_callback", "ChatGPT вернул неполный ответ. Попробуй ещё раз.");
  if (issued && issued !== clientId) throw new LoginError("invalid_callback", "ChatGPT вернул ответ для другого приложения.");

  const reply = await post(server.token, {
    grant_type: "authorization_code",
    client_id: clientId,
    code,
    code_verifier: attempt.verifier,
    redirect_uri: attempt.redirectUri,
    resource: RESOURCE,
  });
  const tokens = readTokens(reply);
  if (typeof reply.id_token !== "string") throw badReply();
  const identity = await verifyIdToken(server, reply.id_token, clientId, attempt.nonce);
  return { clientId, tokens, identity };
}

/// `undefined` when the user has to sign in again.
export async function refresh(server: Server, clientId: string, old: Tokens): Promise<Tokens | undefined> {
  try {
    const reply = await post(server.token, {
      grant_type: "refresh_token",
      client_id: clientId,
      refresh_token: old.refreshToken,
      resource: RESOURCE,
    });
    return readTokens(reply, old);
  } catch (error) {
    if (error instanceof LoginError && DEAD_TOKEN.has(error.code)) return undefined;
    throw error;
  }
}

/// True when the server confirmed that the tokens do not work any more.
export async function revoke(server: Server, clientId: string, refreshToken: string, pauseMs = 500): Promise<boolean> {
  const fields = { token: refreshToken, token_type_hint: "refresh_token", client_id: clientId };
  for (let attempt = 0; attempt < 3; attempt++) {
    if (attempt) await Bun.sleep(pauseMs * attempt);
    try {
      const response = await send(server.revoke, fields, 10_000);
      if (response.ok) return true;
      if (response.status < 500) return false;
    } catch { /* No connection: try again. */ }
  }
  return false;
}

function send(url: string, fields: Record<string, string>, timeout: number): Promise<Response> {
  return fetch(url, {
    method: "POST",
    headers: { accept: "application/json" },
    body: new URLSearchParams(fields),
    // A redirect would carry the tokens to another address.
    redirect: "error",
    signal: AbortSignal.timeout(timeout),
  });
}

const badReply = () => new LoginError("invalid_reply", "Сервер ChatGPT вернул непонятный ответ. Попробуй позже.");

async function post(url: string, fields: Record<string, string>): Promise<Record<string, unknown>> {
  let response: Response;
  let body: any;
  try {
    response = await send(url, fields, TIMEOUT_MS);
    body = await response.json().catch(() => undefined);
  } catch {
    throw new LoginError("network", "Нет связи с сервером ChatGPT. Проверь интернет.");
  }
  if (response.ok) {
    if (typeof body !== "object" || body === null) throw badReply();
    return body;
  }
  const code = typeof body?.error === "string" ? body.error : body?.error?.code;
  if (response.status < 500 && DEAD_TOKEN.has(code)) throw new LoginError(code, "ChatGPT не принял вход. Войди ещё раз.");
  if (response.status >= 500 || response.status === 429) throw new LoginError("unavailable", "Сервер ChatGPT сейчас недоступен. Попробуй позже.");
  // The text of the server is not shown: it may repeat what was sent.
  throw new LoginError("rejected", `Сервер ChatGPT отклонил запрос (${response.status}).`);
}

function readTokens(reply: Record<string, unknown>, old?: Tokens): Tokens {
  const { access_token, refresh_token = old?.refreshToken, expires_in, token_type, scope } = reply;
  if (typeof access_token !== "string" || !access_token || typeof refresh_token !== "string" || !refresh_token
    || typeof expires_in !== "number" || !(expires_in > 0) || String(token_type).toLowerCase() !== "bearer") throw badReply();
  return {
    accessToken: access_token,
    refreshToken: refresh_token,
    expiresAt: Date.now() + expires_in * 1000,
    scopes: typeof scope === "string" ? scope.split(" ").filter(Boolean) : old?.scopes ?? [],
  };
}

export async function verifyIdToken(server: Server, token: string, clientId: string, nonce: string): Promise<Identity> {
  const wrong = () => new LoginError("invalid_id_token", "Не удалось проверить, что вход подтвердил ChatGPT. Проверь время на компьютере и попробуй ещё раз.");
  const parts = token.split(".");
  if (parts.length !== 3) throw wrong();
  const read = (part: string) => JSON.parse(Buffer.from(part, "base64url").toString("utf8"));
  let header: any, claims: any;
  try {
    [header, claims] = [read(parts[0]!), read(parts[1]!)];
  } catch { throw wrong(); }
  // The method is fixed: a token must not choose how it is checked.
  if (header?.alg !== "RS256" || typeof header.kid !== "string") throw wrong();

  let keys: any;
  try {
    const response = await fetch(server.keys, { redirect: "error", signal: AbortSignal.timeout(TIMEOUT_MS) });
    if (!response.ok) throw new Error();
    keys = await response.json();
  } catch {
    throw new LoginError("network", "Нет связи с сервером ChatGPT. Проверь интернет.");
  }
  const key = Array.isArray(keys?.keys) && keys.keys.find((key: any) => key.kid === header.kid && key.kty === "RSA");
  if (!key) throw wrong();
  const method = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" };
  const isSigned = await crypto.subtle
    .importKey("jwk", { kty: "RSA", n: key.n, e: key.e }, method, false, ["verify"])
    .then((key) => crypto.subtle.verify(method, key, Buffer.from(parts[2]!, "base64url"), Buffer.from(`${parts[0]}.${parts[1]}`)))
    .catch(() => false);

  const now = Date.now() / 1000;
  const audience = [claims?.aud].flat();
  if (!isSigned || claims.iss !== server.issuer || !audience.includes(clientId)
    || (audience.length > 1 && claims.azp !== clientId)
    || typeof claims.exp !== "number" || claims.exp < now - CLOCK_SKEW_S
    || claims.nonce !== nonce || typeof claims.sub !== "string" || !claims.sub) throw wrong();
  return { subject: claims.sub, email: typeof claims.email === "string" ? claims.email : undefined };
}
