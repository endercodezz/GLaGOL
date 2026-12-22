// What the core can ask for: sign in, get a fresh token, tell the state, sign out.
import { listen } from "./callback.js";
import { authorizeUrl, finish, LoginError, newAttempt, PLAN_SCOPE, refresh, revoke, type Attempt, type Server } from "./oauth.js";
import type { Session, Store } from "./store.js";

const SIGN_IN_LIMIT_MS = 10 * 60_000;
/// A token that ends sooner is replaced.
const FRESH_MS = 5 * 60_000;
/// The core does not take a token that ends sooner.
const USABLE_MS = 90_000;

export interface System {
  server: Server;
  store: Store;
  openBrowser(url: string): void;
  /// Runs the work while no other copy of this program touches the saved sign-in.
  alone<T>(work: () => Promise<T>): Promise<T>;
}

const canUsePlan = (session?: Session) => session?.tokens?.scopes.includes(PLAN_SCOPE) ?? false;

/// A damaged file must not stand in the way of a new sign-in or a sign-out.
async function loadIfWhole(store: Store): Promise<Session | undefined> {
  try {
    return await store.load();
  } catch (error) {
    if (error instanceof LoginError) return undefined;
    throw error;
  }
}

export async function signIn({ server, store, openBrowser, alone }: System): Promise<{ sharing: boolean }> {
  const [saved, hostId] = await alone(async () => [await loadIfWhole(store), await store.hostId()] as const);
  let attempt: Attempt | undefined;
  // The lock is free while the user is in the browser.
  const listener = listen(() => attempt?.state, async (answer) => {
    const { clientId, tokens, identity } = await finish(server, attempt!, answer);
    if (saved && saved.subject !== identity.subject) {
      throw new LoginError("another_account", "Это другой аккаунт ChatGPT. Чтобы сменить аккаунт, убери сервис ChatGPT и добавь его снова.");
    }
    const session = { clientId, ...identity, tokens };
    await alone(() => store.save(session));
    return { sharing: canUsePlan(session) };
  });
  try {
    attempt = newAttempt(listener.redirectUri, saved?.clientId);
    openBrowser(await authorizeUrl(server, attempt, hostId, saved?.email));
    return await listener.wait(SIGN_IN_LIMIT_MS);
  } finally {
    await listener.close();
  }
}

export function freshToken({ server, store, alone }: System): Promise<{ accessToken: string; expiresAt: number }> {
  // The refresh token works once, so two copies must not spend it together.
  return alone(async () => {
    const session = await store.load();
    if (!session?.tokens) throw new LoginError("sign_in_required", "Войди в ChatGPT.");
    if (!canUsePlan(session)) throw new LoginError("sharing_not_enabled", "Доступ к тарифу ChatGPT не разрешён.");
    const left = session.tokens.expiresAt - Date.now();
    if (left < FRESH_MS) {
      try {
        session.tokens = await refresh(server, session.clientId, session.tokens);
        await store.save(session);
      } catch (error) {
        // The connection may be back before the old token ends.
        if (!(error instanceof LoginError) || left < USABLE_MS) throw error;
      }
      if (!session.tokens) throw new LoginError("sign_in_required", "Войди в ChatGPT.");
      if (!canUsePlan(session)) throw new LoginError("sharing_not_enabled", "Доступ к тарифу ChatGPT не разрешён.");
    }
    const { accessToken, expiresAt } = session.tokens;
    return { accessToken, expiresAt };
  });
}

export async function status({ store, alone }: System): Promise<{ status: string; sharing: boolean }> {
  const session = await alone(() => store.load());
  return { status: session?.tokens ? "connected" : "disconnected", sharing: canUsePlan(session) };
}

/// Also forgets the registration: next time the user may choose another account.
export function signOut({ server, store, alone }: System): Promise<{ revoked: boolean }> {
  return alone(async () => {
    const session = await loadIfWhole(store);
    const revoked = !session?.tokens || (await revoke(server, session.clientId, session.tokens.refreshToken));
    await store.clear();
    return { revoked };
  });
}
