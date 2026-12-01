import { describe, expect, it } from "vitest";

import { decryptFile, encryptFile } from "./files";
import { decodePayload, encodePayload } from "./payload";

describe("encrypted files", () => {
  it("round-trips and detects tampering", async () => {
    const data = new TextEncoder().encode("secret file contents");
    const enc = await encryptFile(data.buffer);
    expect(enc.key).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(enc.iv).toMatch(/^[A-Za-z0-9_-]{16}$/);
    const cipher = new Uint8Array(await enc.ciphertext.arrayBuffer());
    expect(new TextDecoder().decode(cipher)).not.toContain("secret");
    const plain = await decryptFile(cipher.buffer, enc.key, enc.iv);
    expect(new TextDecoder().decode(plain)).toBe("secret file contents");

    cipher[0] = cipher[0]! ^ 1;
    await expect(decryptFile(cipher.buffer, enc.key, enc.iv)).rejects.toThrow();
  });

  it("carries file references in the payload", async () => {
    const enc = await encryptFile(new Uint8Array([1, 2, 3]).buffer);
    const file = { id: "42", name: "a.png", type: "image/png", size: 3, key: enc.key, iv: enc.iv };
    const text = encodePayload({ v: 1, type: "text", body: "", files: [file] });
    expect(decodePayload(text)).toEqual({ v: 1, type: "text", body: "", files: [file] });
    // Invalid references make the whole payload invalid.
    expect(decodePayload(JSON.stringify({ v: 1, type: "text", body: "", files: [{ ...file, key: "short" }] }))).toBeNull();
    expect(decodePayload(JSON.stringify({ v: 1, type: "text", body: "", files: [{ ...file, id: "x" }] }))).toBeNull();
    expect(decodePayload(JSON.stringify({ v: 1, type: "text", body: "", files: "nope" }))).toBeNull();
    expect(decodePayload(JSON.stringify({ v: 1, type: "text", body: "hi" }))).toEqual({ v: 1, type: "text", body: "hi" });
  });
});
