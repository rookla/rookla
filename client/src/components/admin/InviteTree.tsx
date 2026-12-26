import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

import { ApiError } from "../../api/client";
import {
  branchSize,
  inviteTree,
  memberInviteSettings,
  setMemberInviteSettings,
  suspendBranch,
  type InviteTreeEntry,
  type MemberInviteSettings,
} from "../../api/moderation";
import type { Id } from "../../api/types";
import { useApi } from "../../store/session";
import { Avatar } from "../common";
import { confirmDialog } from "../dialogs";
import { useAction } from "../useAction";

const LIMITS = [1, 3, 5, 10, 25, 100] as const;

/** Operator setting: may members invite people while registration is invite-only? */
export function MemberInviteSettingsForm() {
  const { t } = useTranslation();
  const api = useApi();
  const [settings, setSettings] = useState<MemberInviteSettings | null>(null);
  const { error, busy, run } = useAction();

  useEffect(() => {
    void run(async () => setSettings(await memberInviteSettings(api)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  if (!settings) return error ? <p className="error">{error}</p> : null;
  const save = (next: MemberInviteSettings) => void run(async () => setSettings(await setMemberInviteSettings(api, next)));
  return (
    <div className="stack">
      <h3>{t("admin.memberInvites.title")}</h3>
      <label className="check-row">
        <input type="checkbox" checked={settings.enabled} disabled={busy} onChange={(e) => save({ ...settings, enabled: e.target.checked })} />
        <span>{t("admin.memberInvites.enable")}</span>
      </label>
      <p className="muted small">{t("admin.memberInvites.hint")}</p>
      {settings.enabled && (
        <label>
          {t("admin.memberInvites.maxOpen")}{" "}
          <select value={settings.max_open} disabled={busy} onChange={(e) => save({ ...settings, max_open: Number(e.target.value) })}>
            {[...new Set([...LIMITS, settings.max_open])]
              .sort((a, b) => a - b)
              .map((n) => (
                <option key={n} value={n}>
                  {n}
                </option>
              ))}
          </select>
        </label>
      )}
      {error && <p className="error small">{error}</p>}
    </div>
  );
}

interface Node {
  entry: InviteTreeEntry;
  children: Node[];
}

/** Builds the forest; accounts whose inviter isn't listed become roots. */
export function buildInviteTree(entries: InviteTreeEntry[]): Node[] {
  const nodes = new Map<Id, Node>(entries.map((entry) => [entry.user.id, { entry, children: [] }]));
  const roots: Node[] = [];
  for (const node of nodes.values()) {
    const parent = node.entry.invited_by ? nodes.get(node.entry.invited_by) : undefined;
    if (parent && parent !== node) parent.children.push(node);
    else roots.push(node);
  }
  return roots;
}

/** Accounts a branch suspension would newly suspend (operators are skipped). */
export function branchTargets(node: Node): number {
  const { entry } = node;
  const self = entry.suspended || entry.deleted || entry.is_admin ? 0 : 1;
  return node.children.reduce((n, child) => n + branchTargets(child), self);
}

function size(node: Node): number {
  return node.children.reduce((n, child) => n + 1 + size(child), 0);
}

function TreeNode({ node, onSuspend, busy }: { node: Node; onSuspend: (node: Node) => void; busy: boolean }) {
  const { t } = useTranslation();
  const { entry } = node;
  const below = size(node);
  const row = (
    <div className="invite-tree-row">
      <Avatar name={entry.user.display_name} user={entry.user} size={24} />
      <span className="user-name">
        {entry.user.display_name} <span className="muted small">{entry.user.handle}</span>
      </span>
      {entry.is_admin && <span className="badge">{t("admin.operator")}</span>}
      {entry.suspended && <span className="badge warn">{t("admin.suspended")}</span>}
      {entry.deleted && <span className="badge warn">{t("admin.deleted")}</span>}
      {below > 0 && <span className="muted small">{t("admin.inviteTree.below", { count: below })}</span>}
      {branchTargets(node) > 0 && (
        <button
          type="button"
          className="danger small"
          disabled={busy}
          onClick={(e) => {
            // Inside <summary>: don't fold the branch as well.
            e.preventDefault();
            onSuspend(node);
          }}
        >
          {below > 0 ? t("admin.inviteTree.suspendBranch") : t("admin.suspend")}
        </button>
      )}
    </div>
  );
  if (node.children.length === 0) return <li>{row}</li>;
  return (
    <li>
      <details open>
        <summary>{row}</summary>
        <ul className="invite-tree">
          {node.children.map((child) => (
            <TreeNode key={child.entry.user.id} node={child} onSuspend={onSuspend} busy={busy} />
          ))}
        </ul>
      </details>
    </li>
  );
}

/** Operator view: who brought whom onto the server, with branch suspension. */
export function InviteTree() {
  const { t } = useTranslation();
  const api = useApi();
  const [entries, setEntries] = useState<InviteTreeEntry[] | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const { error, busy, run } = useAction();
  const roots = useMemo(() => buildInviteTree(entries ?? []), [entries]);

  const load = () => void run(async () => setEntries(await inviteTree(api)));
  useEffect(() => {
    load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  const suspend = (node: Node) =>
    void run(async () => {
      // The tree may not list everyone, so the server counts (older ones can't).
      const count = await branchSize(api, node.entry.user.id).catch((e: unknown) => {
        if (e instanceof ApiError && e.status === 405) return branchTargets(node);
        throw e;
      });
      const ok = await confirmDialog({
        title: t("admin.inviteTree.confirmTitle"),
        message: t("admin.inviteTree.confirm", { name: node.entry.user.display_name, count }),
        confirmLabel: t("admin.inviteTree.confirmButton", { count }),
        danger: true,
      });
      if (!ok) return;
      const result = await suspendBranch(api, node.entry.user.id);
      setDone(t("admin.inviteTree.done", { count: result.suspended }));
      setEntries(await inviteTree(api));
    });

  return (
    <div className="stack">
      <h3>{t("admin.inviteTree.title")}</h3>
      <p className="muted small">{t("admin.inviteTree.hint")}</p>
      {done && <p className="ok small">{done}</p>}
      {error && <p className="error small">{error}</p>}
      {entries === null ? (
        <p className="muted">{t("common.loading")}</p>
      ) : roots.length === 0 ? (
        <p className="muted">{t("admin.inviteTree.empty")}</p>
      ) : (
        <ul className="invite-tree invite-tree-root">
          {roots.map((node) => (
            <TreeNode key={node.entry.user.id} node={node} onSuspend={suspend} busy={busy} />
          ))}
        </ul>
      )}
    </div>
  );
}
