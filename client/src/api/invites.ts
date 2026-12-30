/**
 * Invite references.
 *
 * Canonical form: `code@server`, e.g. `Xy3_aB9-kLq@chat.example.org`.
 * Also accepted: a bare code (meaning the home server) and links:
 * `https://web.client/invite/code@server`, `https://server/invite/code` and,
 * opening the apps, `rookla://invite/code@server`.
 */
export interface InviteRef {
  code: string;
  server: string;
}

const CODE = /^[A-Za-z0-9_-]{1,64}$/;
const SERVER = /^[a-z0-9.-]+(:\d{1,5})?$/i;

function decode(text: string): string {
  try {
    return decodeURIComponent(text);
  } catch {
    return text;
  }
}

export function formatInvite(code: string, server: string): string {
  return `${code}@${server}`;
}

/** A link that opens the invite in a web client at `origin`. */
export function inviteLink(code: string, server: string, origin: string): string {
  return `${origin}/invite/${formatInvite(code, server)}`;
}

/** A link that opens the invite in an installed app. */
export function inviteAppLink(reference: string): string {
  return `rookla://invite/${reference}`;
}

/** Parses user input; returns null if it is not a valid invite. */
export function parseInvite(input: string, homeServer: string): InviteRef | null {
  let text = input.trim();
  const app = /^rookla:\/\/invite\/([^/?#]+)\/?$/i.exec(text);
  if (app) text = decode(app[1]!);
  let code: string;
  let server: string;
  if (/^https?:\/\//i.test(text)) {
    let url: URL;
    try {
      url = new URL(text);
    } catch {
      return null;
    }
    const parts = url.pathname.split("/").filter(Boolean);
    const last = decode(parts[parts.length - 1] ?? "");
    const at = last.lastIndexOf("@");
    // The web client's host may differ from the server's name.
    code = at < 0 ? last : last.slice(0, at);
    server = at < 0 ? url.host : last.slice(at + 1);
  } else if (text.includes("@")) {
    const at = text.lastIndexOf("@");
    code = text.slice(0, at);
    server = text.slice(at + 1);
  } else {
    code = text;
    server = homeServer;
  }
  server = server.toLowerCase();
  if (!CODE.test(code) || !SERVER.test(server)) return null;
  return { code, server };
}
