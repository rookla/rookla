import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import type { ApiClient } from "../../api/client";
import { deleteAttachment, ownAttachments } from "../../api/files";
import type { OwnAttachment } from "../../api/types";
import { keyOf, useChat } from "../../store/chat";
import { formatSize, refreshUploadLimits, useUploadLimits } from "../../store/files";
import { useSession } from "../../store/session";
import { confirmDialog } from "../dialogs";
import { dmTitle } from "../Sidebar";
import { useAction } from "../useAction";
import { Icon } from "../icons";

const PAGE = 50;

/** How much of a server's file storage the user's files use. */
export function StorageUsage({ api, version = 0 }: { api: ApiClient; version?: number }) {
  const { t } = useTranslation();
  const limits = useUploadLimits(api, version);
  if (!limits) return null;
  const used = limits.used_bytes ?? 0;
  const quota = limits.quota_bytes ?? null;
  return (
    <div className="storage-usage">
      <p className="muted small">
        {quota === null
          ? t("account.storageUsed", { used: formatSize(used) })
          : t("account.storageOf", { used: formatSize(used), quota: formatSize(quota) })}
      </p>
      {quota !== null && <progress value={Math.min(used, quota)} max={quota} aria-label={t("account.storage")} />}
    </div>
  );
}

/** Where a file was sent, as far as this client knows. */
function usePlace(server: string, file: OwnAttachment): string {
  const { t } = useTranslation();
  const guild = useChat((s) => (file.guild_id ? s.guilds[keyOf(server, file.guild_id)] : undefined));
  const dm = useChat((s) => s.dms[keyOf(server, file.channel_id)]);
  const me = useChat((s) => s.me);
  if (!file.message_id) return t("account.fileNotSent");
  if (guild) {
    const channel = guild.channels.find((c) => c.id === file.channel_id);
    if (channel) return t("account.fileInChannel", { channel: channel.name ?? "", guild: guild.name });
  }
  if (dm) return t("account.fileInDm", { name: dmTitle(dm, me) });
  return t("account.fileUnknownPlace");
}

function FileRow({ server, file, onDelete }: { server: string; file: OwnAttachment; onDelete: () => Promise<void> }) {
  const { t, i18n } = useTranslation();
  const place = usePlace(server, file);
  const { error, busy, run } = useAction();
  const a = file.attachment;
  const name = a.encrypted ? t("account.encryptedFile") : a.filename;
  const date = new Date(file.created_at).toLocaleString(i18n.language);
  const until = a.expires_at ? t("files.availableUntil", { date: new Date(a.expires_at).toLocaleString(i18n.language) }) : null;

  const remove = async () => {
    const ok = await confirmDialog({
      title: t("account.deleteFile"),
      message: t("account.deleteFileConfirm", { name }),
      confirmLabel: t("common.delete"),
      danger: true,
    });
    if (ok) await run(onDelete);
  };

  return (
    <li>
      <span className="attachment-icon" aria-hidden="true">
        <Icon name={a.encrypted ? "lock" : "file"} />
      </span>
      <div className="member-admin-body own-file-body">
        <div className="attachment-name">{name}</div>
        <div className="muted small">
          {formatSize(a.size)} · {date} · {place}
          {until && ` · ${until}`}
        </div>
        {error && <p className="error small">{error}</p>}
      </div>
      <button type="button" className="danger" disabled={busy} onClick={() => void remove()}>
        {t("common.delete")}
      </button>
    </li>
  );
}

/** The user's uploads on one of their servers, with deletion. */
function ServerFiles({ api }: { api: ApiClient }) {
  const { t } = useTranslation();
  const [files, setFiles] = useState<OwnAttachment[] | null>(null);
  const [hasMore, setHasMore] = useState(false);
  const [version, setVersion] = useState(0);
  const { error, busy, run } = useAction();

  const load = (before?: string) =>
    run(async () => {
      const page = await ownAttachments(api, before);
      setFiles((list) => (before ? [...(list ?? []), ...page] : page));
      setHasMore(page.length === PAGE);
    });

  // Keyed by server, so this runs once per list.
  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  const remove = async (id: string) => {
    await deleteAttachment(api, id);
    setFiles((list) => (list ?? []).filter((f) => f.attachment.id !== id));
    refreshUploadLimits(api.serverName);
    setVersion((v) => v + 1);
  };

  return (
    <div className="stack">
      <StorageUsage api={api} version={version} />
      <p className="muted small">{t("account.filesHint")}</p>
      {error && <p className="error">{error}</p>}
      {files === null && !error && <p className="muted">{t("common.loading")}</p>}
      {files?.length === 0 && <p className="muted">{t("account.noFiles")}</p>}
      <ul className="member-admin own-files">
        {files?.map((f) => (
          <FileRow key={f.attachment.id} server={api.serverName} file={f} onDelete={() => remove(f.attachment.id)} />
        ))}
      </ul>
      {hasMore && files && (
        <div className="actions start">
          <button type="button" className="secondary" disabled={busy} onClick={() => void load(files[files.length - 1]?.attachment.id)}>
            {t("account.loadMore")}
          </button>
        </div>
      )}
    </div>
  );
}

/** Files tab of the account dialog: one list per connected server. */
export function MyFiles() {
  const { t } = useTranslation();
  const home = useSession((s) => s.api);
  const clients = useSession((s) => s.clients);
  const [server, setServer] = useState(home?.serverName ?? "");
  const servers = Object.keys(clients).sort((a, b) => (a === home?.serverName ? -1 : b === home?.serverName ? 1 : a.localeCompare(b)));
  const api = clients[server] ?? home;
  if (!api) return null;
  return (
    <div className="stack">
      {servers.length > 1 && (
        <label>
          {t("account.filesServer")}
          <select value={api.serverName} onChange={(e) => setServer(e.target.value)}>
            {servers.map((s) => (
              <option key={s} value={s}>
                {s}
              </option>
            ))}
          </select>
        </label>
      )}
      <ServerFiles key={api.serverName} api={api} />
    </div>
  );
}
