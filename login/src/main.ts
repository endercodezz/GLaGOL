// glagol-login: signs in with ChatGPT and hands a fresh access token to the core.
// One command per run, one JSON line on stdout, then the process exits.
import { isatty } from "node:tty";
import { isAbsolute, join } from "node:path";
import { createChatGPT, ChatGPTError } from "../third_party/openai-siwc-local/src/index.js";
import { dpapi } from "./dpapi.js";

const COMMANDS = ["login", "token", "status", "logout"] as const;
type Command = (typeof COMMANDS)[number];

function dataDir(): string {
  const base = process.env.GLAGOL_DATA_DIR ?? (process.env.APPDATA && join(process.env.APPDATA, "GLaGOL"));
  if (!base || !isAbsolute(base)) throw new ChatGPTError("invalid_config", "The data folder could not be found.");
  return join(base, "auth");
}

async function run(command: Command): Promise<object> {
  // The token may only travel through the pipe to the core, never to a screen.
  if (command === "token" && isatty(1)) throw new ChatGPTError("invalid_request", "The token command is for the GLaGOL core only.");
  const client = createChatGPT({
    appName: "GLaGOL", appId: "glagol", redirectPort: 0, sendHostId: true,
    storageDir: dataDir(), credentialEncryption: dpapi,
  });
  switch (command) {
    case "login": {
      const { status, sharing } = await client.signIn();
      return { status, sharing };
    }
    case "token": return client.getAccessToken();
    case "status": {
      const { status, sharing, error } = await client.getSession();
      if (error) throw new ChatGPTError(error.code, error.message, error.retryable);
      return { status, sharing };
    }
    case "logout": await client.disconnect(); return { status: "disconnected", sharing: false };
  }
}

const command = process.argv[2] as Command;
let reply: object;
let code = 0;
try {
  if (!COMMANDS.includes(command) || process.argv.length !== 3) throw new ChatGPTError("invalid_request", `Use one of: ${COMMANDS.join(", ")}.`);
  reply = { ok: true, ...(await run(command)) };
} catch (error) {
  code = 1;
  // Unknown errors may contain private details, so only their kind is reported.
  reply = error instanceof ChatGPTError
    ? { ok: false, code: error.code, message: error.message }
    : { ok: false, code: "internal", message: "Unexpected sign-in error." };
}
process.stdout.write(`${JSON.stringify(reply)}\n`, () => process.exit(code));
