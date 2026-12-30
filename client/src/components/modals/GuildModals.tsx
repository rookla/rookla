import { useEffect, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import type { GuildDetail, Invite, PublicGuild } from "../../api/types";
import { formatInvite, inviteAppLink, inviteLink, parseInvite } from "../../api/invites";
import { isDesktopApp } from "../../external";
import { keyOf, serverOf, useChat, type GuildEntry } from "../../store/chat";
import { openDmWith, toHandle } from "../../store/privacy";
import { useApiFor, useSession } from "../../store/session";
import { errorText, Modal } from "../common";
import { GuildIcon } from "../GuildIcon";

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

function openGuild(guild: GuildDetail, server: string) {
  const chat = useChat.getState();
  chat.upsertGuild(guild, server);
  chat.select(keyOf(server, guild.id));
}

/** The home server's client (where the user's account lives). */
function useHomeApi() {
  const api = useSession((s) => s.api);
  if (!api) throw new Error("not logged in");
  return api;
}

export function CreateGuildModal({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const api = useHomeApi();
  const [name, setName] = useState("");
  const { busy, error, run } = useSubmit();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      openGuild(await api.createGuild(name.trim()), api.serverName);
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

/** `link`: an invite (`code@server`) from a link that opened the app. */
export function JoinGuildModal({ link, onClose }: { link?: string; onClose: () => void }) {
  const { t } = useTranslation();
  const home = useHomeApi();
  const connectRemote = useSession((s) => s.connectRemote);
  const [code, setCode] = useState(link ?? "");
  const [preview, setPreview] = useState<{ invite: Invite; server: string } | null>(null);
  const [invalid, setInvalid] = useState(false);
  const { busy, error, run } = useSubmit();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    const ref = parseInvite(code, home.serverName);
    setInvalid(!ref);
    if (!ref) return;
    void run(async () => {
      // Invites to other servers: open a federated session there first.
      const api = ref.server === home.serverName ? home : await connectRemote(ref.server);
      if (!preview || preview.invite.code !== ref.code || preview.server !== ref.server) {
        setPreview({ invite: await api.previewInvite(ref.code), server: ref.server });
        return;
      }
      openGuild(await api.acceptInvite(ref.code), ref.server);
      onClose();
    });
  };

  // From a link: show the community right away, but only at servers I'm
  // connected to. Anyone can send a link, and a first contact tells that
  // server who I am, so it waits for "check".
  useEffect(() => {
    const ref = link ? parseInvite(link, home.serverName) : null;
    const api = ref && useSession.getState().clients[ref.server];
    if (!ref || !api) return;
    void run(async () => setPreview({ invite: await api.previewInvite(ref.code), server: ref.server }));
    // eslint-disable-next-line react-hooks/exhaustive-deps -- once per link
  }, [link]);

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
            {t("modal.joinGuild.preview", { name: preview.invite.guild_name, count: preview.invite.member_count })}
            {preview.server !== home.serverName && (
              <span className="muted small"> · {t("modal.joinGuild.remote", { server: preview.server })}</span>
            )}
          </p>
        )}
        {invalid && <p className="error">{t("modal.joinGuild.invalid")}</p>}
        {error && <p className="error">{error}</p>}
        {link && !isDesktopApp() && <OpenInApp invite={link} />}
        <div className="actions">
          <button type="button" className="secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={busy || !code.trim()}>
            {preview ? t("modal.joinGuild.join") : t("modal.joinGuild.check")}
          </button>
        </div>
      </form>
      {!link && <PublicGuildList onJoined={onClose} />}
    </Modal>
  );
}

/** On the web: hands an invite to the installed app. */
export function OpenInApp({ invite }: { invite: string }) {
  const { t } = useTranslation();
  return (
    <p className="small open-in-app">
      <a href={inviteAppLink(invite)}>{t("modal.joinGuild.openInApp")}</a>
    </p>
  );
}

/** The home server's public communities, joinable without an invite. */
function PublicGuildList({ onJoined }: { onJoined: () => void }) {
  const { t } = useTranslation();
  const home = useHomeApi();
  const [guilds, setGuilds] = useState<PublicGuild[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [filter, setFilter] = useState("");
  const { busy, error, run } = useSubmit();

  useEffect(() => {
    let live = true;
    home.publicGuilds().then(
      (list) => live && setGuilds(list),
      () => live && setFailed(true),
    );
    return () => {
      live = false;
    };
  }, [home]);

  if (failed || (guilds && guilds.length === 0)) return null;
  const needle = filter.trim().toLowerCase();
  const shown = (guilds ?? []).filter(
    (g) => g.name.toLowerCase().includes(needle) || !!g.description?.toLowerCase().includes(needle),
  );

  const open = (guild: PublicGuild) =>
    void run(async () => {
      const key = keyOf(home.serverName, guild.id);
      if (guild.joined && useChat.getState().guilds[key]) {
        useChat.getState().select(key);
      } else {
        openGuild(await home.joinPublicGuild(guild.id), home.serverName);
      }
      onJoined();
    });

  return (
    <section className="stack public-guilds">
      <h3>{t("modal.joinGuild.publicTitle", { server: home.serverName })}</h3>
      {guilds === null ? (
        <p className="muted">{t("common.loading")}</p>
      ) : (
        <>
          {guilds.length > 5 && (
            <input
              type="search"
              value={filter}
              placeholder={t("modal.joinGuild.publicFilter")}
              aria-label={t("modal.joinGuild.publicFilter")}
              onChange={(e) => setFilter(e.target.value)}
            />
          )}
          <ul className="public-guild-list">
            {shown.map((g) => (
              <li key={g.id}>
                <span className="public-guild-icon" aria-hidden="true">
                  <GuildIcon guild={{ id: g.id, name: g.name, server: home.serverName, icon: g.icon }} size={40} />
                </span>
                <span className="public-guild-name">
                  <strong>{g.name}</strong>
                  {g.description && <span className="public-guild-description small">{g.description}</span>}
                  <span className="muted small">{t("modal.joinGuild.members", { count: g.member_count })}</span>
                </span>
                <button
                  type="button"
                  className={g.joined ? "secondary" : undefined}
                  disabled={busy}
                  onClick={() => open(g)}
                  aria-label={`${g.joined ? t("modal.joinGuild.open") : t("modal.joinGuild.join")}: ${g.name}`}
                >
                  {g.joined ? t("modal.joinGuild.open") : t("modal.joinGuild.join")}
                </button>
              </li>
            ))}
          </ul>
          {shown.length === 0 && <p className="muted small">{t("modal.joinGuild.publicNone")}</p>}
        </>
      )}
      {error && <p className="error">{error}</p>}
    </section>
  );
}

export function InviteModal({ guild, onClose }: { guild: GuildEntry; onClose: () => void }) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const [invite, setInvite] = useState<Invite | null>(null);
  const [copied, setCopied] = useState<"link" | "code" | null>(null);
  const { busy, error, run } = useSubmit();

  const generate = () =>
    void run(async () => {
      setInvite(await api.createInvite(guild.id, 7 * 24 * 60 * 60));
    });

  const reference = invite ? formatInvite(invite.code, guild.server) : "";
  // The server hosting the guild serves a web client for people without the app.
  const url = invite ? inviteLink(invite.code, guild.server, new URL(api.apiBaseUrl).origin) : "";
  const copy = async (what: "link" | "code") => {
    await navigator.clipboard.writeText(what === "link" ? url : reference);
    setCopied(what);
  };

  return (
    <Modal title={t("modal.invite.title", { name: guild.name })} onClose={onClose}>
      <div className="stack">
        {invite ? (
          <>
            <p className="muted">{t("modal.invite.hint")}</p>
            {(["link", "code"] as const).map((what) => (
              <div key={what} className="stack invite-share">
                <span className="small">{t(`modal.invite.${what}`)}</span>
                <div className="invite-code">
                  <code>{what === "link" ? url : reference}</code>
                  <button
                    type="button"
                    className={what === "code" ? "secondary" : undefined}
                    aria-label={`${t("common.copy")}: ${t(`modal.invite.${what}`)}`}
                    onClick={() => void copy(what)}
                  >
                    {copied === what ? t("common.copied") : t("common.copy")}
                  </button>
                </div>
              </div>
            ))}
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

export function CreateChannelModal({
  guildId,
  kind: initialKind = "text",
  categoryId = null,
  onClose,
}: {
  guildId: string;
  kind?: "text" | "voice";
  /** Category to create the channel in. */
  categoryId?: string | null;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const server = serverOf(guildId);
  const api = useApiFor(server);
  const rawGuildId = useChat((s) => s.guilds[guildId]?.id ?? "");
  const [name, setName] = useState("");
  const [topic, setTopic] = useState("");
  const [kind, setKind] = useState<"text" | "voice">(initialKind);
  const { busy, error, run } = useSubmit();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      const channel = await api.createChannel(rawGuildId, name, topic, kind, categoryId);
      useChat.getState().apply({ t: "CHANNEL_CREATE", d: channel }, server);
      useChat.getState().select(guildId, keyOf(server, channel.id));
      onClose();
    });
  };

  return (
    <Modal title={t("modal.createChannel.title")} onClose={onClose}>
      <form onSubmit={onSubmit} className="stack">
        <fieldset className="kind-choice">
          <legend>{t("modal.createChannel.kind")}</legend>
          {(["text", "voice"] as const).map((k) => (
            <label key={k} className="radio">
              <input type="radio" name="kind" checked={kind === k} onChange={() => setKind(k)} />
              {t(`modal.createChannel.${k}`)}
            </label>
          ))}
        </fieldset>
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

/** Creates a channel category, or renames `category`. */
export function CreateCategoryModal({
  guild,
  category,
  onClose,
}: {
  guild: GuildEntry;
  category?: { id: string; name: string };
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const [name, setName] = useState(category?.name ?? "");
  const { busy, error, run } = useSubmit();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      if (category) await api.renameCategory(guild.id, category.id, name.trim());
      else await api.createCategory(guild.id, name.trim());
      // The gateway's CATEGORIES_UPDATE brings the new list.
      onClose();
    });
  };

  return (
    <Modal title={t(category ? "modal.category.renameTitle" : "modal.category.title")} onClose={onClose}>
      <form onSubmit={onSubmit} className="stack">
        <label>
          {t("modal.category.name")}
          <input
            required
            autoFocus
            maxLength={100}
            value={name}
            placeholder={t("modal.category.placeholder")}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        {error && <p className="error">{error}</p>}
        <div className="actions">
          <button type="button" className="secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={busy || !name.trim() || name.trim() === category?.name}>
            {category ? t("common.save") : t("common.create")}
          </button>
        </div>
      </form>
    </Modal>
  );
}

export function NewDmModal({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const api = useHomeApi();
  const [recipient, setRecipient] = useState("");
  const { busy, error, run } = useSubmit();
  const server = api.serverName;

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    // Plain usernames mean people on the same server.
    const handle = toHandle(recipient, server);
    void run(async () => {
      await openDmWith(handle);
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
