import { describe, expect, it } from "vitest";

import { parseInline, parseMarkdown, previewLinks, safeHref, toPlainText, type Inline } from "./markdown";

const text = (v: string): Inline => ({ t: "text", v });

describe("inline markdown", () => {
  it("parses emphasis", () => {
    expect(parseInline("**b** *i* _i_ __u__ ~~s~~ ||x||")).toEqual([
      { t: "b", c: [text("b")] },
      text(" "),
      { t: "i", c: [text("i")] },
      text(" "),
      { t: "i", c: [text("i")] },
      text(" "),
      { t: "u", c: [text("u")] },
      text(" "),
      { t: "s", c: [text("s")] },
      text(" "),
      { t: "spoiler", c: [text("x")] },
    ]);
    expect(parseInline("***both***")).toEqual([{ t: "b", c: [{ t: "i", c: [text("both")] }] }]);
    expect(parseInline("**bold *and italic***")).toEqual([
      { t: "b", c: [text("bold "), { t: "i", c: [text("and italic")] }] },
    ]);
  });

  it("leaves lone and spaced delimiters alone", () => {
    expect(parseInline("2 * 3 * 4")).toEqual([text("2 * 3 * 4")]);
    expect(parseInline("snake_case_name and *")).toEqual([text("snake_case_name and *")]);
    expect(parseInline("****")).toEqual([text("****")]);
    expect(parseInline("\\*not italic\\*")).toEqual([text("*not italic*")]);
  });

  it("keeps code verbatim", () => {
    expect(parseInline("a `**x** <@1>` b")).toEqual([text("a "), { t: "code", v: "**x** <@1>" }, text(" b")]);
    expect(parseInline("``with ` tick``")).toEqual([{ t: "code", v: "with ` tick" }]);
    expect(parseInline("`unclosed")).toEqual([text("`unclosed")]);
  });

  it("parses links safely", () => {
    expect(parseInline("see https://example.org/a_(b). ok")).toEqual([
      text("see "),
      { t: "link", href: "https://example.org/a_(b)", c: null, masked: false, embed: true },
      text(". ok"),
    ]);
    expect(parseInline("<https://example.org>")).toEqual([
      { t: "link", href: "https://example.org/", c: null, masked: false, embed: false },
    ]);
    expect(parseInline("[**docs**](https://example.org/x)")).toEqual([
      { t: "link", href: "https://example.org/x", c: [{ t: "b", c: [text("docs")] }], masked: true, embed: false },
    ]);
    // No links inside link texts, no other schemes, no bidi tricks.
    expect(parseInline("[https://a.example](https://b.example)")[0]).toMatchObject({
      c: [text("https://a.example")],
    });
    expect(parseInline("[x](javascript:alert(1))")).toEqual([text("[x](javascript:alert(1))")]);
    expect(parseInline("<javascript:alert(1)>")).toEqual([text("<javascript:alert(1)>")]);
    expect(parseInline("https://example.org/\u202Egnp.exe")[0]).toEqual(text("https://example.org/\u202Egnp.exe"));
    expect(safeHref("https://user:pw@example.org")).toBeNull();
    expect(safeHref("data:text/html,x")).toBeNull();
  });

  it("parses mentions", () => {
    expect(parseInline("<@1> <@&2> @everyone mail@here.org @here!")).toEqual([
      { t: "user", id: "1" },
      text(" "),
      { t: "role", id: "2" },
      text(" "),
      { t: "everyone" },
      text(" mail@here.org "),
      { t: "here" },
      text("!"),
    ]);
  });

  it("limits nesting", () => {
    const deep = "||".repeat(20) + "x" + "||".repeat(20);
    expect(() => parseInline(deep)).not.toThrow();
  });
});

describe("block markdown", () => {
  it("parses blocks", () => {
    const md = "# Title\nline one\nline two\n\n> quoted **bold**\n> more\n- a\n- b\n1. x\n```js\nconst a = 1;\n```\nend";
    expect(parseMarkdown(md)).toEqual([
      { t: "h", level: 1, c: [text("Title")] },
      { t: "p", c: [text("line one"), { t: "br" }, text("line two")] },
      {
        t: "quote",
        c: [{ t: "p", c: [text("quoted "), { t: "b", c: [text("bold")] }, { t: "br" }, text("more")] }],
      },
      { t: "list", ordered: false, start: 1, items: [[text("a")], [text("b")]] },
      { t: "list", ordered: true, start: 1, items: [[text("x")]] },
      { t: "code", lang: "js", v: "const a = 1;" },
      { t: "p", c: [text("end")] },
    ]);
  });

  it("handles inline fences, >>> and unclosed fences", () => {
    expect(parseMarkdown("```x```")).toEqual([{ t: "code", lang: null, v: "x" }]);
    expect(parseMarkdown(">>> a\nb")).toEqual([{ t: "quote", c: [{ t: "p", c: [text("a"), { t: "br" }, text("b")] }] }]);
    expect(parseMarkdown("```\nnever closed")).toEqual([{ t: "p", c: [text("```"), { t: "br" }, text("never closed")] }]);
    expect(parseMarkdown("#nospace")).toEqual([{ t: "p", c: [text("#nospace")] }]);
  });

  it("drops bidi overrides", () => {
    expect(parseMarkdown("my\u202Egnp.exe\u2066x\u2069")).toEqual([{ t: "p", c: [text("mygnp.exex")] }]);
    // Right-to-left text itself stays.
    expect(parseMarkdown("שלום")).toEqual([{ t: "p", c: [text("שלום")] }]);
  });

  it("finds preview links and plain text", () => {
    const blocks = parseMarkdown(
      "https://a.example <https://b.example> ||https://c.example|| [d](https://d.example) `https://e.example`\n> https://f.example",
    );
    expect(previewLinks(blocks)).toEqual(["https://a.example/", "https://f.example/"]);
    expect(toPlainText(parseMarkdown("**hi** ||secret|| <@1>"), () => "@Ann")).toBe("hi ▒▒▒ @Ann");
  });
});
