import { useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import type { GuildDetail, Invite } from "../../api/types";
import { useChat } from "../../store/chat";
import { useApi } from "../../store/session";
import { errorText, Modal } from "../common";

/** Shared submit handling for small modal forms. */
function useSubmit() {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  async function run(fn: () => Promise<void>) {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (err) {
      setError(errorText(t, err));
    } finally {
      setBusy(false);
    }
  }
  return { busy, error, run };
}

function openGuild(guild: GuildDetail) {
  const chat = useChat.getState();
  chat.upsertGuild(guild);
  chat.select(guild.id);
}

export function CreateGuildModal({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const api = useApi();
  const [name, setName] = useState("");
  const { busy, error, run } = useSubmit();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      openGuild(await api.createGuild(name.trim()));
      onClose();
    });
  };

  return (
    <Modal title={t("modal.createGuild.title")} onClose={onClose}>
      <form onSubmit={onSubmit} className="stack">
        <label>
          {t("modal.createGuild.name")}
          <input
            required
            maxLength={100}
            value={name}
            placeholder={t("modal.createGuild.placeholder")}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        {error && <p className="error">{error}</p>}
        <div className="actions">
          <button type="button" className="secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={busy || !name.trim()}>
            {t("common.create")}
          </button>
        </div>
      </form>
    </Modal>
  );
}

/** Accepts a bare code or a pasted link ending in the code. */
export function extractInviteCode(input: string): string {
  const trimmed = input.trim();
  return trimmed.split("/").filter(Boolean).pop() ?? trimmed;
}

export function JoinGuildModal({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const api = useApi();
  const [code, setCode] = useState("");
  const [preview, setPreview] = useState<Invite | null>(null);
  const { busy, error, run } = useSubmit();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    const c = extractInviteCode(code);
    void run(async () => {
      if (!preview || preview.code !== c) {
        setPreview(await api.previewInvite(c));
        return;
      }
      openGuild(await api.acceptInvite(c));
      onClose();
    });
  };

  return (
    <Modal title={t("modal.joinGuild.title")} onClose={onClose}>
      <form onSubmit={onSubmit} className="stack">
        <label>
          {t("modal.joinGuild.code")}
          <input
            required
            value={code}
            placeholder={t("modal.joinGuild.placeholder")}
            onChange={(e) => {
              setCode(e.target.value);
              setPreview(null);
            }}
          />
        </label>
        {preview && (
          <p className="invite-preview">
            {t("modal.joinGuild.preview", { name: preview.guild_name, count: preview.member_count })}
          </p>
        )}
        {error && <p className="error">{error}</p>}
        <div className="actions">
          <button type="button" className="secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={busy || !code.trim()}>
            {preview ? t("modal.joinGuild.join") : t("modal.joinGuild.check")}
          </button>
        </div>
      </form>
    </Modal>
  );
}

export function InviteModal({ guild, onClose }: { guild: GuildDetail; onClose: () => void }) {
  const { t } = useTranslation();
  const api = useApi();
  const [invite, setInvite] = useState<Invite | null>(null);
  const [copied, setCopied] = useState(false);
  const { busy, error, run } = useSubmit();

  const generate = () =>
    void run(async () => {
      setInvite(await api.createInvite(guild.id, 7 * 24 * 60 * 60));
    });

  const copy = async () => {
    if (!invite) return;
    await navigator.clipboard.writeText(invite.code);
    setCopied(true);
  };

  return (
    <Modal title={t("modal.invite.title", { name: guild.name })} onClose={onClose}>
      <div className="stack">
        {invite ? (
          <>
            <p className="muted">{t("modal.invite.hint")}</p>
            <div className="invite-code">
              <code>{invite.code}</code>
              <button type="button" onClick={() => void copy()}>
                {copied ? t("common.copied") : t("common.copy")}
              </button>
            </div>
          </>
        ) : (
          <button type="button" onClick={generate} disabled={busy}>
            {t("modal.invite.generate")}
          </button>
        )}
        {error && <p className="error">{error}</p>}
      </div>
    </Modal>
  );
}

export function CreateChannelModal({ guildId, onClose }: { guildId: string; onClose: () => void }) {
  const { t } = useTranslation();
  const api = useApi();
  const [name, setName] = useState("");
  const [topic, setTopic] = useState("");
  const { busy, error, run } = useSubmit();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      const channel = await api.createChannel(guildId, name, topic);
      useChat.getState().apply({ t: "CHANNEL_CREATE", d: channel });
      useChat.getState().select(guildId, channel.id);
      onClose();
    });
  };

  return (
    <Modal title={t("modal.createChannel.title")} onClose={onClose}>
      <form onSubmit={onSubmit} className="stack">
        <label>
          {t("modal.createChannel.name")}
          <input
            required
            maxLength={100}
            value={name}
            placeholder={t("modal.createChannel.placeholder")}
            onChange={(e) => setName(e.target.value.toLowerCase().replace(/\s+/g, "-"))}
          />
        </label>
        <label>
          {t("modal.createChannel.topic")}
          <input maxLength={1024} value={topic} onChange={(e) => setTopic(e.target.value)} />
        </label>
        {error && <p className="error">{error}</p>}
        <div className="actions">
          <button type="button" className="secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={busy || !name.trim()}>
            {t("common.create")}
          </button>
        </div>
      </form>
    </Modal>
  );
}

export function NewDmModal({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const api = useApi();
  const [recipient, setRecipient] = useState("");
  const { busy, error, run } = useSubmit();
  const server = new URL(api.apiBaseUrl).host;

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    let handle = recipient.trim();
    // Allow plain usernames for people on the same server.
    if (!handle.startsWith("@")) handle = `@${handle}`;
    if (!handle.includes(":")) handle = `${handle}:${server}`;
    void run(async () => {
      const channel = await api.openDm(handle);
      useChat.getState().upsertDm(channel);
      useChat.getState().select("@me", channel.id);
      onClose();
    });
  };

  return (
    <Modal title={t("modal.newDm.title")} onClose={onClose}>
      <form onSubmit={onSubmit} className="stack">
        <label>
          {t("modal.newDm.recipient")}
          <input
            required
            value={recipient}
            placeholder={t("modal.newDm.placeholder", { server })}
            onChange={(e) => setRecipient(e.target.value)}
          />
        </label>
        {error && <p className="error">{error}</p>}
        <div className="actions">
          <button type="button" className="secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={busy || !recipient.trim()}>
            {t("modal.newDm.start")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
