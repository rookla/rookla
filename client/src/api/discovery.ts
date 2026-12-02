/** Discovery document served by every Rookla server at `/.well-known/rookla`. */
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

async function fetchDocument(baseUrl: string): Promise<Record<string, unknown>> {
  const res = await fetch(`${baseUrl}/.well-known/rookla`, {
    headers: { Accept: "application/json" },
    credentials: "omit",
  });
  if (!res.ok) throw new Error(`discovery failed: HTTP ${res.status}`);
  return (await res.json()) as Record<string, unknown>;
}

/** Host[:port] as allowed for a delegation target. */
const HOST = /^[a-z0-9.-]+(:\d{1,5})?$/i;

/**
 * Fetches a server's discovery document. A server running on another host
 * can publish `{"server_name", "delegate_to": "host[:port]"}` instead; one
 * such hop is followed and the delegate must name the same server.
 */
export async function fetchWellKnown(serverUrl: string): Promise<WellKnown> {
  const base = normalizeServerUrl(serverUrl);
  let doc = await fetchDocument(base);
  if (typeof doc.delegate_to === "string" && typeof doc.server_name === "string") {
    const name = doc.server_name;
    if (!HOST.test(doc.delegate_to)) throw new Error("invalid discovery delegation");
    doc = await fetchDocument(`${new URL(base).protocol}//${doc.delegate_to}`);
    if (typeof doc.server_name !== "string" || doc.server_name.toLowerCase() !== name.toLowerCase() || "delegate_to" in doc) {
      throw new Error("invalid discovery delegation");
    }
  }
  if (typeof doc.server_name !== "string" || typeof doc.protocol_version !== "string") {
    throw new Error("not a Rookla discovery document");
  }
  return doc as unknown as WellKnown;
}
