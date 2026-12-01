import { useMemo } from "react";
import { useTranslation } from "react-i18next";

import { SHORTCUTS } from "../formatting";
import { parseMarkdown } from "../markdown";
import { Modal } from "./common";
import { Markdown, type MentionRenderer } from "./Markdown";

const EXAMPLES: { key: string; source: string }[] = [
  { key: "bold", source: "**bold**" },
  { key: "italic", source: "*italic*" },
  { key: "underline", source: "__underline__" },
  { key: "strike", source: "~~strikethrough~~" },
  { key: "spoiler", source: "||spoiler||" },
  { key: "code", source: "`code`" },
  { key: "codeBlock", source: "```js\nconst answer = 42;\n```" },
  { key: "quote", source: "> quote" },
  { key: "heading", source: "# Heading" },
  { key: "list", source: "- item\n- item" },
  { key: "link", source: "[text](https://example.org)" },
  { key: "noPreview", source: "<https://example.org>" },
  { key: "escape", source: "\\*not italic\\*" },
];

const noMentions: MentionRenderer = (node) => (node.t === "everyone" || node.t === "here" ? `@${node.t}` : null);

const isMac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);

function Example({ source }: { source: string }) {
  const blocks = useMemo(() => parseMarkdown(source), [source]);
  return <Markdown blocks={blocks} mention={noMentions} />;
}

/** Cheat sheet for message formatting and composer shortcuts. */
export function FormattingHelp({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const mod = isMac ? "⌘" : "Ctrl";
  return (
    <Modal title={t("formatting.title")} onClose={onClose} wide>
      <div className="stack">
        <table className="formatting-table">
          <thead>
            <tr>
              <th>{t("formatting.youType")}</th>
              <th>{t("formatting.youGet")}</th>
            </tr>
          </thead>
          <tbody>
            {EXAMPLES.map((e) => (
              <tr key={e.key}>
                <td>
                  <code className="formatting-source">{e.source}</code>
                </td>
                <td>
                  <Example source={e.source} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        <p className="muted small">{t("formatting.mentions")}</p>
        <h3 className="section-title">{t("formatting.shortcuts")}</h3>
        <ul className="formatting-shortcuts">
          {SHORTCUTS.map((s) => (
            <li key={s.key}>
              <kbd>{[mod, s.shift ? "Shift" : null, s.key.toUpperCase()].filter(Boolean).join(" + ")}</kbd>
              <span>{t(`formatting.examples.${s.label}`)}</span>
            </li>
          ))}
          <li>
            <kbd>Shift + Enter</kbd>
            <span>{t("formatting.newLine")}</span>
          </li>
        </ul>
      </div>
    </Modal>
  );
}
