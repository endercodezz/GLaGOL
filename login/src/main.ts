// glagol-login: signs in with ChatGPT and hands a fresh access token to the core.
// One command per run, one JSON line on stdout, then the process exits.
import { isatty } from "node:tty";
import { isAbsolute, join } from "node:path";
import { dpapi } from "./dpapi.js";
import { LoginError, OPENAI } from "./oauth.js";
import { freshToken, signIn, signOut, status, type System } from "./session.js";
import { Store } from "./store.js";
import { alone, openBrowser } from "./windows.js";

const COMMANDS: Record<string, (system: System) => Promise<object>> = {
  login: signIn, token: freshToken, status, logout: signOut,
};

function system(): System {
  if (process.platform !== "win32") throw new LoginError("unsupported", "Вход через ChatGPT пока работает только в Windows.");
  const base = process.env.GLAGOL_DATA_DIR ?? (process.env.APPDATA && join(process.env.APPDATA, "GLaGOL"));
  if (!base || !isAbsolute(base)) throw new LoginError("invalid_config", "Не найдена папка для данных.");
  const folder = join(base, "auth");
  const name = `GLaGOL-login-${Bun.hash(folder.toLowerCase()).toString(16)}`;
  return { server: OPENAI, store: new Store(folder, dpapi), openBrowser, alone: (work) => alone(name, work) };
}

const [name = "", ...rest] = process.argv.slice(2);
let reply: object;
let code = 0;
try {
  const command = Object.hasOwn(COMMANDS, name) && !rest.length ? COMMANDS[name] : undefined;
  if (!command) throw new LoginError("invalid_request", `Команды: ${Object.keys(COMMANDS).join(", ")}.`);
  // The token may only travel through the pipe to the core, never to a screen.
  if (name === "token" && isatty(1)) throw new LoginError("invalid_request", "Токен получает только ядро GLaGOL.");
  reply = { ok: true, ...(await command(system())) };
} catch (error) {
  code = 1;
  // Unknown errors may contain private details, so only their kind is reported.
  reply = error instanceof LoginError
    ? { ok: false, code: error.code, message: error.message }
    : { ok: false, code: "internal", message: "Неожиданная ошибка входа." };
}
process.stdout.write(`${JSON.stringify(reply)}\n`, () => process.exit(code));
