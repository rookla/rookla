import { useState } from "react";
import { useTranslation } from "react-i18next";

import type { ApiClient } from "../api/client";
import type { Attachment, Message } from "../api/types";
import type { FileRef } from "../e2ee/payload";
import { formatSize, INLINE_IMAGES, saveAttachment, useAttachmentUrl } from "../store/files";
import { errorText, Modal } from "./common";
import { alertDialog } from "./dialogs";

/** Images up to this size are loaded automatically. */
const AUTOLOAD_MAX = 10 * 1024 * 1024;

interface Item {
  attachment: Attachment;
  /** Encrypted files: name, type and key from the decrypted message. */
  ref?: FileRef;
  name: string;
  type: string;
  size: number;
}

function useExpiry(attachment: Attachment): string | null {
  const { t, i18n } = useTranslation();
  if (!attachment.expires_at) return null;
  const fmt = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "short", timeStyle: "short" });
  return t("files.availableUntil", { date: fmt.format(new Date(attachment.expires_at)) });
}

function ImageAttachment({ api, item }: { api: ApiClient; item: Item }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const url = useAttachmentUrl(api, item.attachment, item.ref, item.size <= AUTOLOAD_MAX);
  const expiry = useExpiry(item.attachment);
  if (url === "error" || item.size > AUTOLOAD_MAX) return <FileAttachment api={api} item={item} />;
  return (
    <figure className="attachment-image">
      <button type="button" className="attachment-image-button" onClick={() => setOpen(true)} title={item.name} aria-label={t("files.view", { name: item.name })}>
        {url ? <img src={url} alt={item.name} loading="lazy" /> : <span className="attachment-image-placeholder">{t("common.loading")}</span>}
      </button>
      {expiry && <figcaption className="muted small">{expiry}</figcaption>}
      {open && url && (
        <Modal title={item.name} onClose={() => setOpen(false)} wide>
          <div className="stack">
            <img className="attachment-full" src={url} alt={item.name} />
            <div className="actions">
              <button type="button" onClick={() => void download(api, item, t)}>
                {t("files.download")}
              </button>
            </div>
          </div>
        </Modal>
      )}
    </figure>
  );
}

async function download(api: ApiClient, item: Item, t: (key: string) => string) {
  try {
    await saveAttachment(api, item.attachment, item.ref);
  } catch (err) {
    await alertDialog(t("common.error"), errorText(t as never, err));
  }
}

function FileAttachment({ api, item }: { api: ApiClient; item: Item }) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const expiry = useExpiry(item.attachment);
  return (
    <div className="attachment-file">
      <span className="attachment-icon" aria-hidden="true">
        📄
      </span>
      <div className="attachment-meta">
        <div className="attachment-name" title={item.name}>
          {item.name}
        </div>
        <div className="muted small">
          {formatSize(item.size)}
          {expiry && ` · ${expiry}`}
        </div>
      </div>
      <button
        type="button"
        className="secondary small"
        disabled={busy}
        onClick={() => {
          setBusy(true);
          void download(api, item, t).finally(() => setBusy(false));
        }}
      >
        {t("files.download")}
      </button>
    </div>
  );
}

/** Files of a message; for encrypted messages `files` holds the keys. */
export function MessageAttachments({ api, message, files }: { api: ApiClient; message: Message; files?: FileRef[] }) {
  const { t } = useTranslation();
  const attachments = message.attachments ?? [];
  if (!attachments.length) return null;
  const items: Item[] = message.encrypted
    ? (files ?? []).flatMap((ref) => {
        const attachment = attachments.find((a) => a.id === ref.id);
        return attachment ? [{ attachment, ref, name: ref.name, type: ref.type, size: ref.size }] : [];
      })
    : attachments.map((a) => ({ attachment: a, name: a.filename, type: a.content_type, size: a.size }));
  return (
    <div className="attachments">
      {items.map((item) =>
        item.attachment.expired ? (
          <div key={item.attachment.id} className="attachment-file expired">
            <span className="attachment-icon" aria-hidden="true">
              ⌛
            </span>
            <div className="attachment-meta">
              <div className="attachment-name">{item.name}</div>
              <div className="muted small">{t("files.expired")}</div>
            </div>
          </div>
        ) : INLINE_IMAGES.includes(item.type) ? (
          <ImageAttachment key={item.attachment.id} api={api} item={item} />
        ) : (
          <FileAttachment key={item.attachment.id} api={api} item={item} />
        ),
      )}
    </div>
  );
}

export interface PendingFile {
  key: string;
  file: File;
  /** 0-1 while uploading. */
  progress: number | null;
}

/** Files chosen for the next message. */
export function PendingFiles({ files, onRemove, disabled }: { files: PendingFile[]; onRemove: (key: string) => void; disabled: boolean }) {
  const { t } = useTranslation();
  if (!files.length) return null;
  return (
    <ul className="pending-files" aria-label={t("files.pending")}>
      {files.map((p) => (
        <li key={p.key} className="pending-file">
          <span className="attachment-icon" aria-hidden="true">
            {p.file.type.startsWith("image/") ? "🖼" : "📄"}
          </span>
          <span className="attachment-name" title={p.file.name}>
            {p.file.name}
          </span>
          <span className="muted small">{formatSize(p.file.size)}</span>
          {p.progress !== null && (
            <progress className="upload-progress" value={p.progress} max={1} aria-label={t("files.uploading")} />
          )}
          <button
            type="button"
            className="icon-button"
            disabled={disabled}
            onClick={() => onRemove(p.key)}
            title={t("files.remove", { name: p.file.name })}
            aria-label={t("files.remove", { name: p.file.name })}
          >
            ×
          </button>
        </li>
      ))}
    </ul>
  );
}

const EXPIRY_OPTIONS = [3600, 86_400, 7 * 86_400, 30 * 86_400];

/** How long the next files stay available (within the server's limit). */
export function ExpirySelect({
  value,
  onChange,
  maxAge,
}: {
  value: number | null;
  onChange: (value: number | null) => void;
  maxAge: number | null;
}) {
  const { t } = useTranslation();
  const options = EXPIRY_OPTIONS.filter((s) => maxAge === null || s < maxAge);
  const label = (secs: number) =>
    secs < 86_400 ? t("files.hours", { count: secs / 3600 }) : t("files.days", { count: secs / 86_400 });
  return (
    <label className="expiry-select">
      <span className="muted small">{t("files.availableFor")}</span>
      <select value={value ?? ""} onChange={(e) => onChange(e.target.value ? Number(e.target.value) : null)}>
        <option value="">{maxAge === null ? t("files.forever") : label(maxAge)}</option>
        {options.map((s) => (
          <option key={s} value={s}>
            {label(s)}
          </option>
        ))}
      </select>
    </label>
  );
}
