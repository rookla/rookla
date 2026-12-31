import { useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { setGuildIcon } from "../../api/files";
import { hasPermission, Permission, type Guild, type GuildChanges, type Role } from "../../api/types";
import { useChat, type GuildEntry } from "../../store/chat";
import { useGuildMembers } from "../../store/hooks";
import { useApiFor } from "../../store/session";
import { Avatar, errorText, Modal, onTabListKey } from "../common";
import { confirmDialog } from "../dialogs";
import { AuditLogTab, BansTab, InvitesTab, ReportsTab } from "../moderation/GuildModerationTabs";
import { parseRoleColor, rankOf, reorderedRoleIds, roleColorCss } from "../../roles";
import { applyBits, editBits, NO_BITS, useEdits } from "./useEdits";
import { PermissionChecklist } from "./PermissionControls";
import { filterMembers, MemberFilter, MoreMembers, PICKER_MAX } from "../MemberFilter";
import { Icon } from "../icons";
import { AvatarCropper } from "../account/AvatarCropper";
import { GuildIcon } from "../GuildIcon";
import { ReviewBadge } from "../ReviewBadge";
import { useGuildReviews } from "../../store/reviews";

type Tab = "overview" | "roles" | "members" | "reports" | "invites" | "bans" | "audit";

/** Roles from highest to lowest, `@everyone` last. */
function sortRoles(roles: Role[]): Role[] {
  return roles.slice().sort((a, b) => b.position - a.position);
}

/** My rank in a guild (owner: above everything). */
function useMyRank(guild: GuildEntry): number {
  const myId = useChat((s) => s.meByServer[guild.server]?.id);
  return rankOf(guild, myId, guild.my_roles);
}

function useAction() {
  const { t } = useTranslation();
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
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
  return { error, busy, run };
}

const ICON_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/** Picks, crops and uploads the guild icon, or removes it. */
function GuildIconEditor({ guild, canEdit }: { guild: GuildEntry; canEdit: boolean }) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const input = useRef<HTMLInputElement>(null);
  const [picked, setPicked] = useState<File | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const apply = (updated: Guild) => useChat.getState().apply({ t: "GUILD_UPDATE", d: updated }, guild.server);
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
  const pick = (file: File | undefined) => {
    if (!file) return;
    if (!ICON_TYPES.includes(file.type)) {
      setError(t("account.avatarWrongType"));
      return;
    }
    setError(null);
    setPicked(file);
  };

  return (
    <div className="avatar-editor guild-icon-editor">
      <button
        type="button"
        className="rail-item guild-icon-pick"
        disabled={busy || !canEdit}
        onClick={() => input.current?.click()}
        aria-label={t("settings.icon.change")}
      >
        <GuildIcon guild={guild} size={64} />
      </button>
      {canEdit && (
        <div className="stack">
          <div className="actions start">
            <button type="button" className="secondary" disabled={busy} onClick={() => input.current?.click()}>
              {t("settings.icon.change")}
            </button>
            {guild.icon && (
              <button
                type="button"
                className="secondary"
                disabled={busy}
                onClick={() => void run(async () => apply(await api.removeGuildIcon(guild.id)))}
              >
                {t("settings.icon.remove")}
              </button>
            )}
          </div>
          <p className="muted small">{t("settings.icon.hint")}</p>
          {error && <p className="error small">{error}</p>}
        </div>
      )}
      <input
        ref={input}
        type="file"
        accept={ICON_TYPES.join(",")}
        hidden
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          pick(file);
        }}
      />
      {picked && (
        <AvatarCropper
          file={picked}
          title={t("settings.icon.cropTitle")}
          saveLabel={t("settings.icon.save")}
          onCancel={() => setPicked(null)}
          onSave={(image) => {
            setPicked(null);
            void run(async () => apply(await setGuildIcon(api, guild.id, image)));
          }}
        />
      )}
    </div>
  );
}

function Overview({ guild }: { guild: GuildEntry }) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const current = {
    name: guild.name,
    isPublic: !!guild.public,
    systemChannel: guild.system_channel_id ?? "",
    description: guild.description ?? "",
    welcome: guild.welcome_message ?? "",
  };
  const { values, changes: edited, edit, done } = useEdits(current);
  const { name, isPublic, systemChannel, description, welcome } = values;
  const { error, busy, run } = useAction();
  const canEdit = hasPermission(guild.my_permissions, Permission.MANAGE_GUILD);
  // Join notices are plaintext: only unencrypted text channels.
  const textChannels = guild.channels
    .filter((c) => c.kind === "text" && !c.encrypted)
    .sort((a, b) => a.position - b.position);
  const changes: GuildChanges = {};
  if (edited.name !== undefined && name.trim() !== current.name) changes.name = name.trim();
  if (edited.isPublic !== undefined) changes.public = isPublic;
  if (edited.systemChannel !== undefined) changes.system_channel_id = systemChannel || null;
  if (edited.description !== undefined && description.trim() !== current.description) changes.description = description.trim();
  if (edited.welcome !== undefined && welcome.trim() !== current.welcome) changes.welcome_message = welcome.trim();
  const dirty = Object.keys(changes).length > 0;

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    void run(async () => {
      const updated = await api.updateGuild(guild.id, changes);
      useChat.getState().apply({ t: "GUILD_UPDATE", d: updated }, guild.server);
      done(edited);
    });
  };

  return (
    <form className="stack" onSubmit={onSubmit}>
      <GuildIconEditor guild={guild} canEdit={canEdit} />
      <label>
        {t("modal.createGuild.name")}
        <input value={name} maxLength={100} required disabled={!canEdit} onChange={(e) => edit({ name: e.target.value })} />
      </label>
      <label>
        {t("settings.description")}
        <textarea
          value={description}
          maxLength={300}
          rows={3}
          disabled={!canEdit}
          onChange={(e) => edit({ description: e.target.value })}
        />
        <span className="muted small">{t("settings.descriptionHint")}</span>
      </label>
      <label className="check-row">
        <input
          type="checkbox"
          checked={isPublic}
          disabled={!canEdit}
          onChange={(e) => edit({ isPublic: e.target.checked })}
        />
        <span>
          {t("settings.public")}
          <span className="muted small"> — {t("settings.publicHint", { server: guild.server })}</span>
        </span>
      </label>
      <label>
        {t("settings.systemChannel")}
        <select value={systemChannel} disabled={!canEdit} onChange={(e) => edit({ systemChannel: e.target.value })}>
          <option value="">{t("settings.systemChannelOff")}</option>
          {systemChannel && !textChannels.some((c) => c.id === systemChannel) && (
            <option value={systemChannel}>{t("settings.systemChannelHidden")}</option>
          )}
          {textChannels.map((c) => (
            <option key={c.id} value={c.id}>
              #{c.name}
            </option>
          ))}
        </select>
        <span className="muted small">{t("settings.systemChannelHint")}</span>
      </label>
      {systemChannel && (
        <label>
          {t("settings.welcomeMessage")}
          <input
            value={welcome}
            maxLength={200}
            disabled={!canEdit}
            placeholder={t("settings.welcomeMessagePlaceholder")}
            onChange={(e) => edit({ welcome: e.target.value })}
          />
          <span className="muted small">
            {t("settings.welcomeMessageHint", { example: t("chat.memberJoinText", { name: "{user}" }) })}
          </span>
        </label>
      )}
      {error && <p className="error">{error}</p>}
      {canEdit && (
        <div className="actions">
          <button type="submit" disabled={busy || !name.trim() || !dirty}>
            {t("common.save")}
          </button>
        </div>
      )}
      <TransferOwnership guild={guild} />
    </form>
  );
}

/** The owner hands the guild over to another member. */
function TransferOwnership({ guild }: { guild: GuildEntry }) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const members = useGuildMembers(guild.key);
  const myId = useChat((s) => s.meByServer[guild.server]?.id);
  const [target, setTarget] = useState("");
  const [filter, setFilter] = useState("");
  const { error, busy, run } = useAction();
  if (!myId || guild.owner_id !== myId) return null;
  const others = filterMembers(members ?? [], filter)
    .filter((m) => m.user.id !== myId || m.user.id === target)
    .sort((a, b) => a.user.display_name.localeCompare(b.user.display_name))
    .slice(0, PICKER_MAX);
  const chosen = others.find((m) => m.user.id === target);

  async function transfer() {
    if (!chosen) return;
    const ok = await confirmDialog({
      title: t("settings.transferTitle"),
      message: t("settings.transferConfirm", { name: chosen.user.display_name, guild: guild.name }),
      confirmLabel: t("settings.transferButton"),
      danger: true,
    });
    if (!ok) return;
    await run(async () => {
      const updated = await api.transferGuild(guild.id, chosen.user.id);
      useChat.getState().apply({ t: "GUILD_UPDATE", d: updated }, guild.server);
    });
  }

  return (
    <fieldset className="stack danger-zone">
      <legend>{t("settings.transferTitle")}</legend>
      <p className="muted small">{t("settings.transferHint")}</p>
      <div className="inline-row">
        <MemberFilter guildKey={guild.key} value={filter} onChange={setFilter} />
        <select value={target} onChange={(e) => setTarget(e.target.value)} aria-label={t("settings.transferTo")}>
          <option value="">{t("settings.transferTo")}</option>
          {others.map((m) => (
            <option key={m.user.id} value={m.user.id}>
              {m.user.display_name} ({m.user.handle})
            </option>
          ))}
        </select>
        <button type="button" className="danger" disabled={busy || !chosen} onClick={() => void transfer()}>
          {t("settings.transferButton")}
        </button>
      </div>
      {error && <p className="error">{error}</p>}
    </fieldset>
  );
}

function RoleEditor({ guild, role, canManage }: { guild: GuildEntry; role: Role; canManage: boolean }) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const { values, changes, edit, done } = useEdits({
    name: role.name,
    mentionable: !!role.mentionable,
    color: role.color ?? 0,
  });
  const { name, mentionable, color } = values;
  // By bit, so that saving keeps what someone else granted or took away.
  const [bits, setBits] = useState(NO_BITS);
  const permissions = applyBits(role.permissions, bits);
  const { error, busy, run } = useAction();
  const isEveryone = role.id === guild.id;
  const dirty = Object.keys(changes).length > 0 || permissions !== role.permissions;

  const save = () =>
    void run(async () => {
      const updated = await api.updateRole(guild.id, role.id, {
        ...changes,
        ...(changes.name !== undefined ? { name: name.trim() } : {}),
        ...(permissions !== role.permissions ? { permissions } : {}),
      });
      useChat.getState().apply({ t: "ROLE_UPDATE", d: updated }, guild.server);
      done(changes);
      setBits((b) => (b === bits ? NO_BITS : b));
    });

  const remove = () =>
    void run(async () => {
      const ok = await confirmDialog({
        title: t("settings.roles.delete"),
        message: t("settings.roles.confirmDelete", { name: role.name }),
        confirmLabel: t("common.delete"),
        danger: true,
      });
      if (!ok) return;
      await api.deleteRole(guild.id, role.id);
      useChat.getState().apply({ t: "ROLE_DELETE", d: { id: role.id, guild_id: guild.id } }, guild.server);
    });

  return (
    <div className="stack">
      <label>
        {t("settings.roles.name")}
        <input
          value={name}
          maxLength={100}
          disabled={!canManage || isEveryone}
          onChange={(e) => edit({ name: e.target.value })}
        />
      </label>
      {isEveryone && <p className="muted small">{t("settings.roles.everyoneHint")}</p>}
      {!isEveryone && (
        <div className="role-color">
          <label>
            {t("settings.roles.color")}{" "}
            <input
              type="color"
              value={roleColorCss(color) ?? "#99aab5"}
              disabled={!canManage}
              onChange={(e) => edit({ color: parseRoleColor(e.target.value) || 1 })}
            />
          </label>
          {color !== 0 && canManage && (
            <button type="button" className="link-button" onClick={() => edit({ color: 0 })}>
              {t("settings.roles.noColor")}
            </button>
          )}
        </div>
      )}
      {!isEveryone && (
        <label className="check-row">
          <input
            type="checkbox"
            checked={mentionable}
            disabled={!canManage}
            onChange={(e) => edit({ mentionable: e.target.checked })}
          />
          <span>
            {t("settings.roles.mentionable")}
            <span className="muted small"> — {t("settings.roles.mentionableHint")}</span>
          </span>
        </label>
      )}
      <PermissionChecklist
        value={permissions}
        onChange={(next) => setBits((b) => editBits(b, permissions, next))}
        disabled={!canManage}
        grantable={(name) => hasPermission(guild.my_permissions, Permission[name])}
      />
      {error && <p className="error">{error}</p>}
      {canManage && (
        <div className="actions">
          {!isEveryone && (
            <button type="button" className="danger" onClick={remove} disabled={busy}>
              {t("settings.roles.delete")}
            </button>
          )}
          <button type="button" onClick={save} disabled={busy || !dirty || !name.trim()}>
            {t("common.save")}
          </button>
        </div>
      )}
    </div>
  );
}

function Roles({ guild }: { guild: GuildEntry }) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const roles = sortRoles(guild.roles);
  const [selected, setSelected] = useState<string>(roles[0]?.id ?? guild.id);
  const { error, busy, run } = useAction();
  const canManage = hasPermission(guild.my_permissions, Permission.MANAGE_ROLES);
  const myRank = useMyRank(guild);
  const role = guild.roles.find((r) => r.id === selected) ?? roles[0];
  // Only roles below my highest role can be edited or moved, and only
  // within that range.
  const below = (r: Role | undefined) => !!r && r.position < myRank;

  const [dragging, setDragging] = useState<string | null>(null);
  const movable = roles.filter((r) => r.id !== guild.id);

  const move = (roleId: string, targetIndex: number) =>
    void run(async () => {
      const ids = reorderedRoleIds(guild.roles, guild.id, roleId, targetIndex);
      for (const updated of await api.reorderRoles(guild.id, ids)) {
        useChat.getState().apply({ t: "ROLE_UPDATE", d: updated }, guild.server);
      }
    });

  const create = () =>
    void run(async () => {
      const created = await api.createRole(guild.id, t("settings.roles.newName"));
      useChat.getState().apply({ t: "ROLE_CREATE", d: created }, guild.server);
      setSelected(created.id);
    });

  return (
    <div className="split">
      <div className="split-list">
        <ul className="channel-list">
          {roles.map((r) => {
            const index = movable.findIndex((m) => m.id === r.id);
            const draggable = canManage && index >= 0 && below(r);
            return (
              <li
                key={r.id}
                className={`role-item${dragging === r.id ? " dragging" : ""}`}
                draggable={draggable}
                onDragStart={(e) => {
                  e.dataTransfer.effectAllowed = "move";
                  setDragging(r.id);
                }}
                onDragEnd={() => setDragging(null)}
                onDragOver={(e) => {
                  if (dragging && index >= 0 && below(r)) e.preventDefault();
                }}
                onDrop={(e) => {
                  e.preventDefault();
                  if (dragging && dragging !== r.id && index >= 0 && below(r)) move(dragging, index);
                  setDragging(null);
                }}
              >
                <button type="button" className={r.id === role?.id ? "active" : ""} onClick={() => setSelected(r.id)}>
                  <span style={{ color: roleColorCss(r.color) }}>{r.name}</span>
                </button>
                {draggable && (
                  <span className="role-move">
                    <button
                      type="button"
                      className="icon-button"
                      disabled={busy || index === 0 || !below(movable[index - 1])}
                      onClick={() => move(r.id, index - 1)}
                      aria-label={t("settings.roles.moveUp", { name: r.name })}
                      title={t("settings.roles.moveUp", { name: r.name })}
                    >
                      <Icon name="chevronUp" size={16} />
                    </button>
                    <button
                      type="button"
                      className="icon-button"
                      disabled={busy || index === movable.length - 1}
                      onClick={() => move(r.id, index + 1)}
                      aria-label={t("settings.roles.moveDown", { name: r.name })}
                      title={t("settings.roles.moveDown", { name: r.name })}
                    >
                      <Icon name="chevronDown" size={16} />
                    </button>
                  </span>
                )}
              </li>
            );
          })}
        </ul>
        {canManage && (
          <button type="button" className="secondary full" onClick={create} disabled={busy}>
            {t("settings.roles.create")}
          </button>
        )}
        {error && <p className="error small">{error}</p>}
      </div>
      <div className="split-detail">
        {/* Keyed so the form resets when another role is selected. */}
        {role && <RoleEditor key={role.id} guild={guild} role={role} canManage={canManage && below(role)} />}
      </div>
    </div>
  );
}

function Members({ guild }: { guild: GuildEntry }) {
  const { t } = useTranslation();
  const api = useApiFor(guild.server);
  const members = useGuildMembers(guild.key);
  const { error, run } = useAction();
  const canManage = hasPermission(guild.my_permissions, Permission.MANAGE_ROLES);
  const myRank = useMyRank(guild);
  // Roles I may hand out: below my highest role, with no permission I lack.
  // Channel overwrites aren't checked here: that depends on what the member
  // already has and on channels I don't see, so the server decides (and
  // says why with role_grants_channel_permissions).
  const manageable = (id: string) => (guild.roles.find((r) => r.id === id)?.position ?? myRank) < myRank;
  const assignable = sortRoles(guild.roles).filter(
    (r) => r.id !== guild.id && manageable(r.id) && hasPermission(guild.my_permissions, BigInt(r.permissions)),
  );
  const roleName = (id: string) => guild.roles.find((r) => r.id === id)?.name ?? "?";
  const [filter, setFilter] = useState("");

  if (!members) return <p className="muted">{t("common.loading")}</p>;
  const shown = filterMembers(members, filter).sort((a, b) => a.user.display_name.localeCompare(b.user.display_name));
  return (
    <div className="stack">
      {error && <p className="error">{error}</p>}
      <MemberFilter guildKey={guild.key} value={filter} onChange={setFilter} />
      <ul className="member-admin">
        {shown.map((m) => {
          const missing = assignable.filter((r) => !m.roles.includes(r.id));
          return (
            <li key={m.user.id}>
              <Avatar name={m.user.display_name} user={m.user} size={32} />
              <div className="member-admin-body">
                <div className="user-name">
                  {m.user.display_name} <span className="muted small">{m.user.handle}</span>
                </div>
                <div className="chips">
                  {m.roles.map((id) => (
                    <span key={id} className="chip">
                      {roleName(id)}
                      {canManage && manageable(id) && (
                        <button
                          type="button"
                          aria-label={t("settings.members.removeRole", { role: roleName(id) })}
                          onClick={() => void run(() => api.unassignRole(guild.id, m.user.id, id))}
                        >
                          <Icon name="close" size={14} />
                        </button>
                      )}
                    </span>
                  ))}
                  {canManage && missing.length > 0 && (
                    <select
                      value=""
                      aria-label={t("settings.members.addRole")}
                      onChange={(e) => {
                        const roleId = e.target.value;
                        if (roleId) void run(() => api.assignRole(guild.id, m.user.id, roleId));
                      }}
                    >
                      <option value="">{t("settings.members.addRole")}</option>
                      {missing.map((r) => (
                        <option key={r.id} value={r.id}>
                          {r.name}
                        </option>
                      ))}
                    </select>
                  )}
                </div>
              </div>
            </li>
          );
        })}
      </ul>
      {!filter && <MoreMembers guildKey={guild.key} loaded={members.length} total={guild.member_count ?? members.length} />}
    </div>
  );
}

export function GuildSettings({
  guildId,
  onClose,
  initialTab = "overview",
}: {
  guildId: string;
  onClose: () => void;
  initialTab?: Tab;
}) {
  const { t } = useTranslation();
  const guild = useChat((s) => s.guilds[guildId]);
  const [tab, setTab] = useState<Tab>(initialTab);
  const reviews = useGuildReviews(guildId);
  if (!guild) return null;

  const perms = guild.my_permissions;
  const tabs: Tab[] = ["overview", "roles", "members"];
  if (hasPermission(perms, Permission.MANAGE_MESSAGES)) tabs.push("reports");
  if (hasPermission(perms, Permission.MANAGE_GUILD)) tabs.push("invites");
  if (hasPermission(perms, Permission.BAN_MEMBERS)) tabs.push("bans");
  if (hasPermission(perms, Permission.MANAGE_GUILD)) tabs.push("audit");
  return (
    <Modal title={t("settings.guild.title", { name: guild.name })} onClose={onClose} wide>
      <div className="tabs" role="tablist" onKeyDown={onTabListKey}>
        {tabs.map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            tabIndex={tab === id ? 0 : -1}
            className={tab === id ? "active" : ""}
            onClick={() => setTab(id)}
          >
            {t(`settings.tabs.${id}`)}
            {id === "reports" && <ReviewBadge count={reviews} />}
          </button>
        ))}
      </div>
      {tab === "overview" && <Overview guild={guild} />}
      {tab === "roles" && <Roles guild={guild} />}
      {tab === "members" && <Members guild={guild} />}
      {tab === "reports" && <ReportsTab guild={guild} />}
      {tab === "invites" && <InvitesTab guild={guild} />}
      {tab === "bans" && <BansTab guild={guild} />}
      {tab === "audit" && <AuditLogTab guild={guild} />}
    </Modal>
  );
}
