import { useState } from "react";
import { useTranslation } from "react-i18next";

import { hasPermission, Permission, type OverwriteKind, type PermissionOverwrite } from "../../api/types";
import { rankOf } from "../../roles";
import { useChat, type GuildEntry } from "../../store/chat";
import { useGuildMembers } from "../../store/hooks";
import { useEnsureMembers } from "../../store/members";
import { errorText } from "../common";
import { filterMembers, MemberFilter, PICKER_MAX } from "../MemberFilter";
import { OverwriteGrid } from "./PermissionControls";

export function useAction() {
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

type Save = (targetId: string, kind: OverwriteKind, allow: string, deny: string) => Promise<void>;
type Remove = (targetId: string) => Promise<void>;

function OverwriteEditor({
  targetId,
  kind,
  initial,
  exists,
  inherited,
  editable,
  myPerms,
  onSave,
  onRemove,
}: {
  targetId: string;
  kind: OverwriteKind;
  initial: { allow: string; deny: string };
  /** There is an overwrite for this target already. */
  exists: boolean;
  /** What the category sets for this target. */
  inherited?: PermissionOverwrite;
  /** The target ranks below me. */
  editable: boolean;
  /** My permissions here: only those bits can be changed. */
  myPerms: string;
  onSave: Save;
  onRemove: Remove;
}) {
  const { t } = useTranslation();
  const [value, setValue] = useState(initial);
  const { error, busy, run } = useAction();
  const dirty = value.allow !== initial.allow || value.deny !== initial.deny;

  return (
    <div className="stack">
      <OverwriteGrid
        allow={value.allow}
        deny={value.deny}
        onChange={setValue}
        disabled={!editable}
        inherited={inherited}
        grantable={(name) => hasPermission(myPerms, Permission[name])}
      />
      {!editable && <p className="muted small">{t("settings.overwrite.aboveYou")}</p>}
      {error && <p className="error">{error}</p>}
      <div className="actions" hidden={!editable}>
        {exists && (
          <button
            type="button"
            className="secondary"
            disabled={busy}
            onClick={() => void run(() => onRemove(targetId))}
          >
            {t("settings.overwrite.remove")}
          </button>
        )}
        <button
          type="button"
          disabled={busy || ((exists || !!inherited) && !dirty)}
          onClick={() => void run(() => onSave(targetId, kind, value.allow, value.deny))}
        >
          {t("common.save")}
        </button>
      </div>
    </div>
  );
}

/** Edits the permission overwrites of a channel or category. */
export function OverwritePanel({
  guild,
  overwrites,
  inherited = [],
  myPerms,
  hint,
  onSave,
  onRemove,
}: {
  guild: GuildEntry;
  overwrites: PermissionOverwrite[];
  /** Overwrites of the channel's category. */
  inherited?: PermissionOverwrite[];
  myPerms: string;
  hint: string;
  onSave: Save;
  onRemove: Remove;
}) {
  const { t } = useTranslation();
  const members = useGuildMembers(guild.key) ?? [];
  const [filter, setFilter] = useState("");
  const myId = useChat((s) => s.meByServer[guild.server]?.id);
  const myRank = rankOf(guild, myId, guild.my_roles);
  // Roles and members ranked below me are the only possible targets.
  const below = (id: string, kind: OverwriteKind) => {
    if (kind === "role") return (guild.roles.find((r) => r.id === id)?.position ?? myRank) < myRank;
    const member = members.find((m) => m.user.id === id);
    return !!member && rankOf(guild, id, member.roles) < myRank;
  };
  // Large guilds: names of members with overwrites.
  useEnsureMembers(
    guild.key,
    [...overwrites, ...inherited].filter((o) => o.kind === "member").map((o) => o.id),
  );
  const [selected, setSelected] = useState<{ id: string; kind: OverwriteKind }>(() => {
    const first = overwrites[0] ?? inherited[0];
    return first ? { id: first.id, kind: first.kind } : { id: guild.id, kind: "role" };
  });

  const label = (id: string, kind: OverwriteKind) =>
    kind === "role"
      ? (guild.roles.find((r) => r.id === id)?.name ?? "?")
      : (members.find((m) => m.user.id === id)?.user.display_name ?? "?");

  // Targets listed: existing overwrites, those of the category, and the
  // currently selected one.
  const listed = overwrites.map((o) => ({ id: o.id, kind: o.kind }));
  for (const o of [...inherited, selected]) {
    if (!listed.some((x) => x.id === o.id)) listed.push({ id: o.id, kind: o.kind });
  }

  const addable = [
    ...guild.roles
      .slice()
      .sort((a, b) => b.position - a.position)
      .filter((r) => below(r.id, "role"))
      .map((r) => ({ id: r.id, kind: "role" as const, name: r.name })),
    ...filterMembers(members, filter)
      .filter((m) => below(m.user.id, "member"))
      .sort((a, b) => a.user.display_name.localeCompare(b.user.display_name))
      .slice(0, PICKER_MAX)
      .map((m) => ({ id: m.user.id, kind: "member" as const, name: `@${m.user.display_name}` })),
  ].filter((x) => !listed.some((o) => o.id === x.id));

  const current = overwrites.find((o) => o.id === selected.id);
  const parent = inherited.find((o) => o.id === selected.id);

  return (
    <div className="split">
      <div className="split-list">
        <ul className="channel-list">
          {listed.map((o) => (
            <li key={o.id}>
              <button
                type="button"
                className={o.id === selected.id ? "active" : ""}
                onClick={() => setSelected(o)}
              >
                {o.kind === "member" ? "@" : ""}
                {label(o.id, o.kind)}
              </button>
            </li>
          ))}
        </ul>
        <MemberFilter guildKey={guild.key} value={filter} onChange={setFilter} />
        {addable.length > 0 && (
          <select
            value=""
            aria-label={t("settings.overwrite.add")}
            onChange={(e) => {
              const target = addable.find((x) => x.id === e.target.value);
              if (target) setSelected({ id: target.id, kind: target.kind });
            }}
          >
            <option value="">{t("settings.overwrite.add")}</option>
            {addable.map((x) => (
              <option key={x.id} value={x.id}>
                {x.name}
              </option>
            ))}
          </select>
        )}
      </div>
      <div className="split-detail">
        <p className="muted small">{hint}</p>
        <OverwriteEditor
          key={`${selected.id}:${current?.allow}:${current?.deny}`}
          targetId={selected.id}
          kind={selected.kind}
          initial={{ allow: current?.allow ?? "0", deny: current?.deny ?? "0" }}
          exists={!!current}
          inherited={parent}
          editable={below(selected.id, selected.kind)}
          myPerms={myPerms}
          onSave={onSave}
          onRemove={onRemove}
        />
      </div>
    </div>
  );
}
