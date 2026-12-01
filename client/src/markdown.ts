// Chat markdown: a small, Discord-like subset parsed into a tree that is
// rendered as React elements (never as HTML strings), so message text can
// never inject markup. Pure functions, no DOM.
//
// Blocks: ```code blocks```, > quotes (and >>> for the rest), # headings
// (1-3), - / * / 1. lists, paragraphs (line breaks kept).
// Inline: **bold**, *italic* / _italic_, __underline__, ~~strike~~,
// ||spoiler||, `code`, links (bare http(s) URLs, <url> without preview,
// [text](url) masked), mentions (<@id>, <@&id>, @everyone, @here) and
// backslash escapes.

export type Inline =
  | { t: "text"; v: string }
  | { t: "br" }
  | { t: "code"; v: string }
  | { t: "b" | "i" | "u" | "s" | "spoiler"; c: Inline[] }
  /** `c` null: show the URL. `embed`: may get a preview. */
  | { t: "link"; href: string; c: Inline[] | null; masked: boolean; embed: boolean }
  | { t: "user"; id: string }
  | { t: "role"; id: string }
  | { t: "everyone" }
  | { t: "here" };

export type Block =
  | { t: "p"; c: Inline[] }
  | { t: "h"; level: 1 | 2 | 3; c: Inline[] }
  | { t: "quote"; c: Block[] }
  | { t: "code"; lang: string | null; v: string }
  | { t: "list"; ordered: boolean; start: number; items: Inline[][] };

const MAX_DEPTH = 8;
const ESCAPABLE = new Set("\\`*_~|[]()<>#@-.!>:".split(""));
const BIDI = /[‎‏‪-‮⁦-⁩]/;
const isWord = (c: string | undefined) => !!c && /[\p{L}\p{N}_]/u.test(c);

/** Returns the URL if it is an absolute http(s) URL that is safe to link. */
export function safeHref(raw: string): string | null {
  if (BIDI.test(raw) || /\s/.test(raw)) return null;
  try {
    const url = new URL(raw);
    if (url.protocol !== "http:" && url.protocol !== "https:") return null;
    if (url.username || url.password) return null;
    return url.href;
  } catch {
    return null;
  }
}

/** Length of a bare URL at the start of `s`, without trailing punctuation. */
function bareUrlLength(s: string): number {
  const m = /^https?:\/\/[^\s<>"]+/i.exec(s);
  if (!m) return 0;
  let url = m[0];
  for (;;) {
    const last = url[url.length - 1];
    if (last && ".,:;!?'\"*_~|".includes(last)) url = url.slice(0, -1);
    else if (last === ")" && (url.match(/\(/g)?.length ?? 0) < (url.match(/\)/g)?.length ?? 0)) url = url.slice(0, -1);
    else break;
  }
  return url.length;
}

interface InlineOptions {
  /** Links are not allowed inside link texts. */
  links: boolean;
}

function pushText(out: Inline[], v: string) {
  if (!v) return;
  const last = out[out.length - 1];
  if (last?.t === "text") last.v += v;
  else out.push({ t: "text", v });
}

const PAIRED: { d: string; t: "b" | "u" | "s" | "spoiler" | "i" }[] = [
  { d: "||", t: "spoiler" },
  { d: "**", t: "b" },
  { d: "__", t: "u" },
  { d: "~~", t: "s" },
  { d: "*", t: "i" },
  { d: "_", t: "i" },
];

/** Index of the delimiter closing one opened before `from`, or -1. */
function findClose(src: string, d: string, from: number): number {
  if (d.length > 1) {
    let close = src.indexOf(d, from);
    // "**a *b***": the closing run is "*" + "**".
    while (close > from && src[close + d.length] === d[0]) close++;
    return close > from ? close : -1;
  }
  for (let j = from + 1; j < src.length; j++) {
    if (src[j] !== d || src[j + 1] === d || src[j - 1] === d) continue;
    if (/\s/.test(src[j - 1]!)) continue;
    if (d === "_" && isWord(src[j + 1])) continue;
    return j;
  }
  return -1;
}

export function parseInline(src: string, depth = 0, opts: InlineOptions = { links: true }): Inline[] {
  const out: Inline[] = [];
  if (depth > MAX_DEPTH) {
    pushText(out, src);
    return out;
  }
  let i = 0;
  outer: while (i < src.length) {
    const c = src[i]!;
    const rest = src.slice(i);

    if (c === "\\" && ESCAPABLE.has(src[i + 1] ?? "")) {
      pushText(out, src[i + 1]!);
      i += 2;
      continue;
    }
    if (c === "\n") {
      out.push({ t: "br" });
      i += 1;
      continue;
    }
    if (c === "`") {
      const run = /^`+/.exec(rest)![0];
      const close = src.indexOf(run, i + run.length);
      if (close > i + run.length) {
        let v = src.slice(i + run.length, close);
        if (v.length > 2 && v.startsWith(" ") && v.endsWith(" ")) v = v.slice(1, -1);
        out.push({ t: "code", v });
        i = close + run.length;
        continue;
      }
      pushText(out, run);
      i += run.length;
      continue;
    }
    if (c === "<") {
      const mention = /^<@(&?)(\d{1,20})>/.exec(rest);
      if (mention) {
        out.push(mention[1] ? { t: "role", id: mention[2]! } : { t: "user", id: mention[2]! });
        i += mention[0].length;
        continue;
      }
      const angle = /^<(https?:\/\/[^\s<>]+)>/i.exec(rest);
      const href = angle && opts.links ? safeHref(angle[1]!) : null;
      if (href && angle) {
        out.push({ t: "link", href, c: null, masked: false, embed: false });
        i += angle[0].length;
        continue;
      }
    }
    if (c === "@" && !isWord(src[i - 1])) {
      for (const word of ["everyone", "here"] as const) {
        if (rest.startsWith(`@${word}`) && !isWord(src[i + word.length + 1])) {
          out.push({ t: word });
          i += word.length + 1;
          continue outer;
        }
      }
    }
    if (c === "[" && opts.links) {
      const m = /^\[([^\]\n]{1,256})\]\((https?:\/\/[^\s)]+(?:\([^\s)]*\)[^\s)]*)*)\)/i.exec(rest);
      const href = m ? safeHref(m[2]!) : null;
      if (m && href) {
        out.push({ t: "link", href, c: parseInline(m[1]!, depth + 1, { links: false }), masked: true, embed: false });
        i += m[0].length;
        continue;
      }
    }
    if ((c === "h" || c === "H") && opts.links && !isWord(src[i - 1])) {
      const len = bareUrlLength(rest);
      const href = len ? safeHref(rest.slice(0, len)) : null;
      if (href) {
        out.push({ t: "link", href, c: null, masked: false, embed: true });
        i += len;
        continue;
      }
    }
    if (rest.startsWith("***")) {
      const close = src.indexOf("***", i + 3);
      if (close > i + 3) {
        out.push({ t: "b", c: [{ t: "i", c: parseInline(src.slice(i + 3, close), depth + 1, opts) }] });
        i = close + 3;
        continue;
      }
    }
    for (const { d, t } of PAIRED) {
      if (!rest.startsWith(d)) continue;
      if (d.length === 1) {
        // Single * and _ need a non-space right after (and _ a word start).
        if (/\s/.test(src[i + 1] ?? " ") || src[i + 1] === d) continue;
        if (d === "_" && isWord(src[i - 1])) continue;
      }
      const close = findClose(src, d, i + d.length);
      if (close < 0) continue;
      const inner = src.slice(i + d.length, close);
      if (!inner.trim()) continue;
      out.push({ t, c: parseInline(inner, depth + 1, opts) });
      i = close + d.length;
      continue outer;
    }
    pushText(out, c);
    i += 1;
  }
  return out;
}

const FENCE = "```";

export function parseBlocks(src: string, depth = 0): Block[] {
  const lines = src.replace(/\r\n?/g, "\n").split("\n");
  const blocks: Block[] = [];
  let para: string[] = [];
  const flush = () => {
    // Trim blank lines at the edges of a paragraph.
    while (para.length && !para[0]!.trim()) para.shift();
    while (para.length && !para[para.length - 1]!.trim()) para.pop();
    if (para.length) blocks.push({ t: "p", c: parseInline(para.join("\n"), depth) });
    para = [];
  };

  for (let n = 0; n < lines.length; n++) {
    const line = lines[n]!;

    if (line.startsWith(FENCE)) {
      const after = line.slice(3);
      const sameLine = after.indexOf(FENCE);
      if (sameLine >= 0) {
        flush();
        blocks.push({ t: "code", lang: null, v: after.slice(0, sameLine) });
        const tail = after.slice(sameLine + 3);
        if (tail.trim()) para.push(tail);
        continue;
      }
      const end = lines.findIndex((l, k) => k > n && l.includes(FENCE));
      if (end > n) {
        flush();
        const lang = /^[\w+#.-]{1,20}$/.test(after.trim()) ? after.trim() : null;
        const body = [...(lang || !after.trim() ? [] : [after]), ...lines.slice(n + 1, end)];
        const closing = lines[end]!;
        const beforeClose = closing.slice(0, closing.indexOf(FENCE));
        if (beforeClose) body.push(beforeClose);
        blocks.push({ t: "code", lang, v: body.join("\n") });
        const tail = closing.slice(closing.indexOf(FENCE) + 3);
        if (tail.trim()) para.push(tail);
        n = end;
        continue;
      }
    }

    if (depth === 0 && line.startsWith(">>> ")) {
      flush();
      const restOfMessage = [line.slice(4), ...lines.slice(n + 1)].join("\n");
      blocks.push({ t: "quote", c: parseBlocks(restOfMessage, depth + 1) });
      break;
    }
    if (depth === 0 && /^> ?/.test(line) && !line.startsWith(">>>")) {
      flush();
      const quoted: string[] = [];
      while (n < lines.length && /^> ?/.test(lines[n]!) && !lines[n]!.startsWith(">>>")) {
        quoted.push(lines[n]!.replace(/^> ?/, ""));
        n++;
      }
      n--;
      blocks.push({ t: "quote", c: parseBlocks(quoted.join("\n"), depth + 1) });
      continue;
    }

    const heading = /^(#{1,3}) (.+)$/.exec(line);
    if (heading) {
      flush();
      blocks.push({ t: "h", level: heading[1]!.length as 1 | 2 | 3, c: parseInline(heading[2]!.trim(), depth) });
      continue;
    }

    const item = /^\s{0,3}(?:([-*])|(\d{1,3})\.) (.+)$/.exec(line);
    if (item) {
      flush();
      const ordered = !item[1];
      const items: Inline[][] = [];
      const start = ordered ? Number(item[2]) : 1;
      while (n < lines.length) {
        const m = /^\s{0,3}(?:([-*])|(\d{1,3})\.) (.+)$/.exec(lines[n]!);
        if (!m || !m[1] !== ordered) break;
        items.push(parseInline(m[3]!, depth));
        n++;
      }
      n--;
      blocks.push({ t: "list", ordered, start, items });
      continue;
    }

    para.push(line);
  }
  flush();
  return blocks;
}

/**
 * Bidi embedding, override and isolate controls can make text read
 * differently than it is written (e.g. "exe.txt" shown as "txt.exe");
 * they are dropped. Paragraphs are rendered with their own direction
 * instead, so right-to-left text still displays correctly.
 */
const BIDI_OVERRIDES = /[\u202a-\u202e\u2066-\u2069]/g;

export function parseMarkdown(src: string): Block[] {
  return parseBlocks(src.replace(BIDI_OVERRIDES, ""));
}

/** Users and roles mentioned outside code and escapes. */
export function mentionedIds(src: string): { users: Set<string>; roles: Set<string> } {
  const users = new Set<string>();
  const roles = new Set<string>();
  const visit = (nodes: Inline[]) => {
    for (const n of nodes) {
      if (n.t === "user") users.add(n.id);
      else if (n.t === "role") roles.add(n.id);
      else if ("c" in n && n.c) visit(n.c);
    }
  };
  const walk = (bs: Block[]) => {
    for (const b of bs) {
      if (b.t === "p" || b.t === "h") visit(b.c);
      else if (b.t === "quote") walk(b.c);
      else if (b.t === "list") b.items.forEach(visit);
    }
  };
  walk(parseMarkdown(src));
  return { users, roles };
}

function inlineText(nodes: Inline[]): string {
  return nodes
    .map((n) => {
      switch (n.t) {
        case "text":
        case "code":
          return n.v;
        case "br":
          return "\n";
        case "spoiler":
          return "▒▒▒";
        case "link":
          return n.c ? inlineText(n.c) : n.href;
        case "user":
        case "role":
          return "";
        case "everyone":
          return "@everyone";
        case "here":
          return "@here";
        default:
          return inlineText(n.c);
      }
    })
    .join("");
}

/** Plain text of a message (for notifications); spoilers stay hidden. */
export function toPlainText(blocks: Block[], mention: (n: Inline) => string = () => ""): string {
  const text = (nodes: Inline[]): string =>
    nodes.map((n) => (n.t === "user" || n.t === "role" ? mention(n) : inlineText([n]))).join("");
  return blocks
    .map((b) => {
      switch (b.t) {
        case "p":
        case "h":
          return text(b.c);
        case "quote":
          return toPlainText(b.c, mention);
        case "code":
          return b.v;
        case "list":
          return b.items.map((i) => `• ${text(i)}`).join("\n");
      }
    })
    .join("\n");
}

/** Links that may get a preview: bare URLs outside spoilers, at most `max`. */
export function previewLinks(blocks: Block[], max = 3): string[] {
  const found: string[] = [];
  const visit = (nodes: Inline[]) => {
    for (const n of nodes) {
      if (found.length >= max) return;
      if (n.t === "link" && n.embed && !found.includes(n.href)) found.push(n.href);
      else if ("c" in n && n.c && n.t !== "spoiler" && n.t !== "link") visit(n.c);
    }
  };
  const walk = (bs: Block[]) => {
    for (const b of bs) {
      if (b.t === "p" || b.t === "h") visit(b.c);
      else if (b.t === "quote") walk(b.c);
      else if (b.t === "list") b.items.forEach(visit);
    }
  };
  walk(blocks);
  return found;
}
