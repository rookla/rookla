/**
 * Invite references.
 *
 * Canonical form: `code@server`, e.g. `Xy3_aB9-kLq@chat.example.org`.
 * Also accepted: a bare code (meaning the home server) and links of the
 * form `https://server/invite/code`.
 */
export interface InviteRef {
  code: string;
  server: string;
}

const CODE = /^[A-Za-z0-9_-]{1,64}$/;
const SERVER = /^[a-z0-9.-]+(:\d{1,5})?$/i;

export function formatInvite(code: string, server: string): string {
  return `${code}@${server}`;
}

/** Parses user input; returns null if it is not a valid invite. */
export function parseInvite(input: string, homeServer: string): InviteRef | null {
  const text = input.trim();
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
    code = parts[parts.length - 1] ?? "";
    server = url.host;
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
