import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

// Syntax trees from lowlight (highlight.js grammars) are rendered as React
// elements, never as HTML. The library is loaded on first use.

type HastNode =
  | { type: "text"; value: string }
  | { type: "element"; tagName: string; properties?: { className?: unknown }; children: HastNode[] }
  | { type: "root"; children: HastNode[] };

interface Highlighter {
  registered(lang: string): boolean;
  highlight(lang: string, code: string): { children: HastNode[] };
}

/** Longer code is shown without highlighting. */
const HIGHLIGHT_MAX = 20_000;

let loading: Promise<Highlighter> | null = null;

function loadHighlighter(): Promise<Highlighter> {
  loading ??= import("lowlight").then(({ common, createLowlight }) => createLowlight(common) as unknown as Highlighter);
  return loading;
}

function renderHast(nodes: HastNode[]): ReactNode[] {
  return nodes.map((n, i) => {
    if (n.type === "text") return n.value;
    if (n.type === "element") {
      const cls = n.properties?.className;
      const className = Array.isArray(cls) ? cls.filter((c): c is string => typeof c === "string").join(" ") : undefined;
      // Grammars only produce spans; anything else is shown as its text.
      if (n.tagName !== "span") return renderHast(n.children);
      return (
        <span key={i} className={className}>
          {renderHast(n.children)}
        </span>
      );
    }
    return renderHast(n.children);
  });
}

function useHighlighted(code: string, lang: string | null): ReactNode[] | null {
  const [result, setResult] = useState<{ key: string; nodes: ReactNode[] | null } | null>(null);
  const key = `${lang}\u0000${code}`;
  useEffect(() => {
    if (!lang || code.length > HIGHLIGHT_MAX) return;
    let cancelled = false;
    loadHighlighter()
      .then((hl) => {
        if (cancelled) return;
        const name = lang.toLowerCase();
        const nodes = hl.registered(name) ? renderHast(hl.highlight(name, code).children) : null;
        setResult({ key, nodes });
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [code, lang, key]);
  return result && result.key === key ? result.nodes : null;
}

export function CodeBlock({ code, lang }: { code: string; lang: string | null }) {
  const { t } = useTranslation();
  const highlighted = useHighlighted(code, lang);
  const [copied, setCopied] = useState(false);

  async function copy() {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      // Clipboard not available (permissions); nothing to do.
    }
  }

  return (
    <div className="md-codeblock">
      <div className="md-codeblock-bar">
        {lang && <span className="md-codeblock-lang">{lang}</span>}
        <button type="button" className="md-codeblock-copy" onClick={() => void copy()}>
          {copied ? t("markdown.copied") : t("markdown.copy")}
        </button>
      </div>
      <pre className="md-pre" data-lang={lang ?? undefined}>
        <code className="hljs">{highlighted ?? code}</code>
      </pre>
    </div>
  );
}
