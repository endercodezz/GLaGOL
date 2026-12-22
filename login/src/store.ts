// The saved sign-in: one file, encrypted for this Windows user.
import { mkdir, open, readFile, rename, rm } from "node:fs/promises";
import { join } from "node:path";
import { LoginError, type Tokens } from "./oauth.js";

export interface Cipher {
  encrypt(text: string): Uint8Array;
  decrypt(bytes: Uint8Array): string;
}

export interface Session {
  clientId: string;
  subject: string;
  email?: string;
  /// Missing when the user has to sign in again.
  tokens?: Tokens;
}

async function readJson(path: string): Promise<any> {
  let text: string;
  try {
    text = await readFile(path, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

export class Store {
  private readonly file: string;
  /// Version 0.1.0 kept the sign-in here.
  private readonly oldFile: string;
  private readonly hostFile: string;

  constructor(private readonly folder: string, private readonly cipher: Cipher) {
    this.file = join(folder, "session.json");
    this.oldFile = join(folder, "chatgpt-auth.json");
    this.hostFile = join(folder, "chatgpt-host.json");
  }

  async load(): Promise<Session | undefined> {
    const saved = await readJson(this.file);
    if (saved === undefined) return this.moveOld();
    try {
      if (saved.version !== 1) throw new Error();
      return JSON.parse(this.cipher.decrypt(Buffer.from(saved.sealed, "base64")));
    } catch {
      throw new LoginError("session_damaged", "Сохранённый вход повреждён. Войди заново.");
    }
  }

  async save(session: Session): Promise<void> {
    const sealed = Buffer.from(this.cipher.encrypt(JSON.stringify(session))).toString("base64");
    await this.write(this.file, { version: 1, sealed });
    await rm(this.oldFile, { force: true });
  }

  async clear(): Promise<void> {
    await rm(this.file, { force: true });
    await rm(this.oldFile, { force: true });
  }

  /// ChatGPT tells the computers of one user apart by it. It is not a secret.
  async hostId(): Promise<string> {
    const saved = await readJson(this.hostFile);
    if (typeof saved?.id === "string" && saved.id) return saved.id;
    const id = `urn:uuid:${crypto.randomUUID()}`;
    await this.write(this.hostFile, { version: 1, id });
    return id;
  }

  /// After the update the user stays signed in.
  private async moveOld(): Promise<Session | undefined> {
    const old = await readJson(this.oldFile);
    if (!old) return undefined;
    let session: Session;
    try {
      const { profiles, activeProfileId } = JSON.parse(this.cipher.decrypt(Buffer.from(old.ciphertext, "base64")));
      const profile = profiles.find((profile: any) => profile.id === activeProfileId);
      const { accessToken, refreshToken, expiresAt } = profile.credentials;
      const parts = [profile.clientId, profile.subject, accessToken, refreshToken];
      if (!parts.every((part) => typeof part === "string" && part) || typeof expiresAt !== "number") return undefined;
      session = {
        clientId: profile.clientId,
        subject: profile.subject,
        email: profile.identity?.email,
        tokens: { accessToken, refreshToken, expiresAt, scopes: profile.scopes },
      };
    } catch {
      return undefined;
    }
    await this.save(session);
    return session;
  }

  /// A crash in the middle leaves the old file as it was.
  private async write(path: string, value: object): Promise<void> {
    await mkdir(this.folder, { recursive: true });
    const draft = `${path}.${crypto.randomUUID()}.tmp`;
    try {
      const file = await open(draft, "wx", 0o600);
      try {
        await file.writeFile(JSON.stringify(value));
        await file.sync();
      } finally {
        await file.close();
      }
      await rename(draft, path);
    } catch (error) {
      await rm(draft, { force: true });
      throw error;
    }
  }
}
