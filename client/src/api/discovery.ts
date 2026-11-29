/** Discovery document served by every OpenCom server at `/.well-known/opencom`. */
export interface WellKnown {
  server_name: string;
  api_base_url: string;
  protocol_version: string;
  signing_keys: { key_id: string; algorithm: string; public_key: string }[];
}

/** Normalizes user input into a base URL, defaulting to https. */
export function normalizeServerUrl(input: string): string {
  const trimmed = input.trim().replace(/\/+$/, "");
  return /^https?:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
}

export async function fetchWellKnown(serverUrl: string): Promise<WellKnown> {
  const res = await fetch(`${normalizeServerUrl(serverUrl)}/.well-known/opencom`, {
    headers: { Accept: "application/json" },
    credentials: "omit",
  });
  if (!res.ok) throw new Error(`discovery failed: HTTP ${res.status}`);
  const doc = (await res.json()) as Partial<WellKnown>;
  if (typeof doc.server_name !== "string" || typeof doc.protocol_version !== "string") {
    throw new Error("not an OpenCom discovery document");
  }
  return doc as WellKnown;
}
