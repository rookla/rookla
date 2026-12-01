import { useState, type KeyboardEvent, type MouseEvent, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import { isDesktopApp, openExternal } from "../external";
import type { Block, Inline } from "../markdown";
import { usePreviewImage, useLinkPreview } from "../store/previews";
import { CodeBlock } from "./CodeBlock";
import { confirmDialog } from "./dialogs";

/** Renders a mention node (user, role, @everyone, @here). */
export type MentionRenderer = (node: Extract<Inline, { t: "user" | "role" | "everyone" | "here" }>, key: number) => ReactNode;

function Spoiler({ children }: { children: ReactNode }) {
  const { t } = useTranslation();
  const [shown, setShown] = useState(false);
  const reveal = () => setShown(true);
  return (
    <span
      className={`md-spoiler ${shown ? "shown" : ""}`}
      role={shown ? undefined : "button"}
      tabIndex={shown ? undefined : 0}
      aria-label={shown ? undefined : t("markdown.spoiler")}
      title={shown ? undefined : t("markdown.spoiler")}
      onClick={reveal}
      onKeyDown={(e: KeyboardEvent) => (e.key === "Enter" || e.key === " ") && reveal()}
    >
      <span aria-hidden={!shown}>{children}</span>
    </span>
  );
}

function Link({ href, masked, children }: { href: string; masked: boolean; children: ReactNode }) {
  const { t } = useTranslation();
  async function onClick(e: MouseEvent<HTMLAnchorElement>) {
    // Masked links can hide where they lead: show the real target first.
    if (!masked && !isDesktopApp()) return;
    e.preventDefault();
    if (masked) {
      const ok = await confirmDialog({
        title: t("markdown.leaveTitle"),
        message: t("markdown.leaveMessage", { url: href }),
        confirmLabel: t("markdown.open"),
      });
      if (!ok) return;
    }
    openExternal(href);
  }
  return (
    <a href={href} target="_blank" rel="noopener noreferrer nofollow ugc" title={href} onClick={(e) => void onClick(e)}>
      {children}
    </a>
  );
}

function renderInline(nodes: Inline[], mention: MentionRenderer): ReactNode[] {
  return nodes.map((n, i) => {
    switch (n.t) {
      case "text":
        return n.v;
      case "br":
        return <br key={i} />;
      case "code":
        return (
          <code key={i} className="md-code">
            {n.v}
          </code>
        );
      case "b":
        return <strong key={i}>{renderInline(n.c, mention)}</strong>;
      case "i":
        return <em key={i}>{renderInline(n.c, mention)}</em>;
      case "u":
        return <u key={i}>{renderInline(n.c, mention)}</u>;
      case "s":
        return <s key={i}>{renderInline(n.c, mention)}</s>;
      case "spoiler":
        return <Spoiler key={i}>{renderInline(n.c, mention)}</Spoiler>;
      case "link":
        return (
          <Link key={i} href={n.href} masked={n.masked}>
            {n.c ? renderInline(n.c, mention) : n.href}
          </Link>
        );
      default:
        return mention(n, i);
    }
  });
}

function renderBlocks(blocks: Block[], mention: MentionRenderer): ReactNode[] {
  return blocks.map((b, i) => {
    switch (b.t) {
      case "p":
        return (
          <div key={i} className="md-p" dir="auto">
            {renderInline(b.c, mention)}
          </div>
        );
      case "h": {
        const Tag = (["h3", "h4", "h5"] as const)[b.level - 1]!;
        return (
          <Tag key={i} className={`md-h md-h${b.level}`} dir="auto">
            {renderInline(b.c, mention)}
          </Tag>
        );
      }
      case "quote":
        return (
          <blockquote key={i} className="md-quote">
            {renderBlocks(b.c, mention)}
          </blockquote>
        );
      case "code":
        return <CodeBlock key={i} code={b.v} lang={b.lang} />;
      case "list": {
        const items = b.items.map((item, k) => (
          <li key={k} dir="auto">
            {renderInline(item, mention)}
          </li>
        ));
        return b.ordered ? (
          <ol key={i} className="md-list" start={b.start}>
            {items}
          </ol>
        ) : (
          <ul key={i} className="md-list">
            {items}
          </ul>
        );
      }
    }
  });
}

/** Renders parsed markdown as React elements (no HTML strings involved). */
export function Markdown({ blocks, mention }: { blocks: Block[]; mention: MentionRenderer }) {
  return <div className="md">{renderBlocks(blocks, mention)}</div>;
}

function hostOf(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/** A preview card; everything was fetched by the home server. */
function PreviewCard({ url }: { url: string }) {
  const preview = useLinkPreview(url);
  const image = usePreviewImage(preview?.image);
  if (!preview || (!preview.title && !preview.description && !image)) return null;
  const imageOnly = !preview.title && !preview.description;
  return (
    <div className={`link-preview ${imageOnly ? "image-only" : ""}`}>
      {!imageOnly && (
        <div className="link-preview-text">
          <div className="link-preview-site">{preview.site_name ?? hostOf(preview.url)}</div>
          {preview.title && (
            <Link href={preview.url} masked={false}>
              <span className="link-preview-title">{preview.title}</span>
            </Link>
          )}
          {preview.description && <div className="link-preview-description">{preview.description}</div>}
        </div>
      )}
      {image && (
        <Link href={preview.url} masked={false}>
          <img className="link-preview-image" src={image} alt="" loading="lazy" referrerPolicy="no-referrer" />
        </Link>
      )}
    </div>
  );
}

export function LinkPreviews({ urls }: { urls: string[] }) {
  if (!urls.length) return null;
  return (
    <div className="link-previews">
      {urls.map((url) => (
        <PreviewCard key={url} url={url} />
      ))}
    </div>
  );
}
