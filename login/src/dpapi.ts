// Windows DPAPI: only the same Windows user on the same computer can decrypt.
import { dlopen, FFIType, ptr, toArrayBuffer, type Pointer } from "bun:ffi";
import type { CredentialEncryption } from "../third_party/openai-siwc-local/src/index.js";

const CRYPTPROTECT_UI_FORBIDDEN = 0x1;
const DATA_BLOB_SIZE = 16; // DWORD cbData, padding, BYTE* pbData

type Operation = "CryptProtectData" | "CryptUnprotectData";

function call(operation: Operation, input: Uint8Array): Uint8Array {
  if (input.byteLength === 0) throw new Error("DPAPI: empty input");
  const signature = {
    args: [FFIType.ptr, FFIType.ptr, FFIType.ptr, FFIType.ptr, FFIType.ptr, FFIType.u32, FFIType.ptr],
    returns: FFIType.i32,
  } as const;
  const crypt32 = dlopen("crypt32.dll", { CryptProtectData: signature, CryptUnprotectData: signature });
  const kernel32 = dlopen("kernel32.dll", { LocalFree: { args: [FFIType.ptr], returns: FFIType.ptr } });
  try {
    const source = new Uint8Array(input);
    const inBlob = new DataView(new ArrayBuffer(DATA_BLOB_SIZE));
    inBlob.setUint32(0, source.byteLength, true);
    inBlob.setBigUint64(8, BigInt(ptr(source)), true);
    const outBlob = new DataView(new ArrayBuffer(DATA_BLOB_SIZE));
    const ok = crypt32.symbols[operation](ptr(inBlob), null, null, null, null, CRYPTPROTECT_UI_FORBIDDEN, ptr(outBlob));
    if (!ok) throw new Error(`${operation} failed`);
    const address = Number(outBlob.getBigUint64(8, true)) as Pointer;
    try {
      // Copy before LocalFree releases the buffer.
      return new Uint8Array(toArrayBuffer(address, 0, outBlob.getUint32(0, true)).slice(0));
    } finally {
      kernel32.symbols.LocalFree(address);
    }
  } finally {
    crypt32.close();
    kernel32.close();
  }
}

export const dpapi: CredentialEncryption = {
  id: "windows-dpapi-user",
  isAvailable: () => process.platform === "win32",
  encrypt: (plaintext) => call("CryptProtectData", new TextEncoder().encode(plaintext)),
  decrypt: (ciphertext) => new TextDecoder("utf-8", { fatal: true }).decode(call("CryptUnprotectData", ciphertext)),
};
