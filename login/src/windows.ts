// The parts of Windows that the sign-in needs besides encryption.
import { dlopen, FFIType, ptr } from "bun:ffi";
import { LoginError } from "./oauth.js";

const WAIT_OBJECT_0 = 0;
/// The other copy crashed. Its file is whole anyway, because writing is atomic.
const WAIT_ABANDONED = 0x80;
const WAIT_MS = 60_000;
const SW_SHOWNORMAL = 1;

const wide = (text: string) => Buffer.from(`${text}\0`, "utf16le");

/// A named mutex: Windows frees it by itself if the program crashes.
export async function alone<T>(name: string, work: () => Promise<T>): Promise<T> {
  const { symbols: kernel32 } = dlopen("kernel32.dll", {
    CreateMutexW: { args: [FFIType.ptr, FFIType.i32, FFIType.ptr], returns: FFIType.ptr },
    WaitForSingleObject: { args: [FFIType.ptr, FFIType.u32], returns: FFIType.u32 },
    ReleaseMutex: { args: [FFIType.ptr], returns: FFIType.i32 },
    CloseHandle: { args: [FFIType.ptr], returns: FFIType.i32 },
  });
  const mutex = kernel32.CreateMutexW(null, 0, ptr(wide(`Local\\${name}`)));
  if (!mutex) throw new Error("CreateMutexW failed");
  try {
    if (![WAIT_OBJECT_0, WAIT_ABANDONED].includes(kernel32.WaitForSingleObject(mutex, WAIT_MS))) {
      throw new LoginError("busy", "Вход занят другим окном GLaGOL. Попробуй ещё раз.");
    }
    try {
      return await work();
    } finally {
      kernel32.ReleaseMutex(mutex);
    }
  } finally {
    kernel32.CloseHandle(mutex);
  }
}

export function openBrowser(url: string): void {
  const shell32 = dlopen("shell32.dll", {
    ShellExecuteW: {
      args: [FFIType.ptr, FFIType.ptr, FFIType.ptr, FFIType.ptr, FFIType.ptr, FFIType.i32],
      returns: FFIType.i64_fast,
    },
  });
  const result = shell32.symbols.ShellExecuteW(null, ptr(wide("open")), ptr(wide(url)), null, null, SW_SHOWNORMAL);
  // Values up to 32 are error codes.
  if (Number(result) <= 32) throw new LoginError("no_browser", "Не удалось открыть браузер.");
}
