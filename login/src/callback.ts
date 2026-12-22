// Waits on this computer for the browser to come back after the sign-in.
import { LoginError } from "./oauth.js";

const PATH = "/auth/callback";

function page(title: string, text: string, status: number): Response {
  const html = `<!doctype html><html lang="ru"><meta charset="utf-8"><title>GLaGOL</title>
<style>body{margin:0;min-height:100vh;display:grid;place-content:center;text-align:center;background:#0b0c0f;color:#eceef2;font:18px system-ui}p{color:#9aa0ab}</style>
<h1>${title}</h1><p>${text}</p></html>`;
  return new Response(html, {
    status,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
      "referrer-policy": "no-referrer",
      "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'",
      connection: "close",
    },
  });
}

/// The listener starts before the browser opens. `work` gets the answer, and the page tells how it ended.
export function listen<T>(state: () => string | undefined, work: (answer: URLSearchParams) => Promise<T>) {
  const { promise, resolve, reject } = Promise.withResolvers<T>();
  // The caller may still be opening the browser when this fails.
  promise.catch(() => {});
  let isUsed = false;
  const server = Bun.serve({
    // Not "localhost": it may lead elsewhere. The system picks a free port.
    hostname: "127.0.0.1",
    port: 0,
    // The code is being exchanged while the browser waits.
    idleTimeout: 120,
    async fetch(request) {
      const url = new URL(request.url);
      if (request.method !== "GET" || url.pathname !== PATH) return new Response(null, { status: 404 });
      // Any page in the browser can knock here, so a wrong answer does not end the sign-in.
      if (isUsed || url.searchParams.get("state") !== state()) return page("Эта ссылка не подходит", "Вернись в GLaGOL и начни вход заново.", 400);
      isUsed = true;
      try {
        const result = await work(url.searchParams);
        resolve(result);
        return page("Готово", "Можно закрыть вкладку и вернуться в GLaGOL.", 200);
      } catch (error) {
        reject(error);
        return page("Войти не получилось", error instanceof LoginError ? error.message : "Вернись в GLaGOL и попробуй ещё раз.", 400);
      }
    },
  });
  return {
    redirectUri: `http://127.0.0.1:${server.port}${PATH}`,
    async wait(limitMs: number): Promise<T> {
      const timer = setTimeout(() => reject(new LoginError("timeout", "Вход не подтверждён вовремя. Попробуй ещё раз.")), limitMs);
      try {
        return await promise;
      } finally {
        clearTimeout(timer);
      }
    },
    /// Lets the last page reach the browser.
    close: () => Promise.race([server.stop(), Bun.sleep(1000)]).then(() => server.stop(true)),
  };
}
