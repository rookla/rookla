import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import type { User } from "../api/types";
import { useChat } from "../store/chat";
import { openDmWith, setBlocked, useIsBlocked } from "../store/privacy";
import { useProfile } from "../store/profiles";
import { Modal } from "./common";
import { ProfileCard } from "./ProfileCard";
import { ReportDecoration } from "./ReportDecoration";
import { confirmDialog } from "./dialogs";
import { useAction } from "./useAction";

/** Asks for confirmation, then blocks; unblocks right away. */
export async function toggleBlock(
  t: TFunction,
  user: Pick<User, "handle" | "display_name">,
  blocked: boolean,
): Promise<void> {
  if (!blocked) {
    const ok = await confirmDialog({
      title: t("privacy.blockTitle", { name: user.display_name }),
      message: t("privacy.blockConfirm"),
      confirmLabel: t("privacy.block"),
      danger: true,
    });
    if (!ok) return;
  }
  await setBlocked(user.handle, !blocked);
}

/** Profile card of another user with "message" and "block" actions. */
export function UserCard({
  user,
  onClose,
  onModerate,
}: {
  user: User;
  onClose: () => void;
  /** Shown when the viewer may kick or ban this user here. */
  onModerate?: () => void;
}) {
  const { t } = useTranslation();
  const me = useChat((s) => s.me);
  const blocked = useIsBlocked(user.handle);
  const { error, busy, run } = useAction();
  const self = me?.handle === user.handle;
  const profile = useProfile(user.handle);
  const homeServer = useChat((s) => s.homeServer);
  // Reviewers can only act on decorations of their own server's users.
  const reportable =
    self || !user.handle.endsWith(`:${homeServer}`)
      ? []
      : (["frame", "nameplate", "banner"] as const).flatMap((kind) => {
          const hash = kind === "banner" ? profile?.banner : user[kind];
          return hash ? [{ kind, hash }] : [];
        });

  return (
    <Modal title={user.display_name} onClose={onClose}>
      <div className="stack">
        <ProfileCard
          user={user}
          profile={profile}
          badges={blocked && <div className="badge">{t("privacy.blocked")}</div>}
        />
        {reportable.length > 0 && (
          <div className="decoration-report muted small">
            <span>{t("decorations.reportWorn")}</span>
            {reportable.map(({ kind, hash }) => (
              <ReportDecoration key={kind} hash={hash} label={t(`decorations.kinds.${kind}`)} />
            ))}
          </div>
        )}
        {error && <p className="error">{error}</p>}
        {!self && (
          <div className="actions">
            {onModerate && (
              <button type="button" className="secondary" onClick={onModerate}>
                {t("privacy.moderate")}
              </button>
            )}
            <button
              type="button"
              className={blocked ? "secondary" : "danger"}
              disabled={busy}
              onClick={() => void run(() => toggleBlock(t, user, blocked))}
            >
              {blocked ? t("privacy.unblock") : t("privacy.block")}
            </button>
            {!blocked && (
              <button
                type="button"
                disabled={busy}
                onClick={() =>
                  void run(async () => {
                    await openDmWith(user.handle);
                    onClose();
                  })
                }
              >
                {t("privacy.message")}
              </button>
            )}
          </div>
        )}
      </div>
    </Modal>
  );
}
