import { useMemo, type CSSProperties, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import type { User, UserProfile } from "../api/types";
import { parseMarkdown } from "../markdown";
import { isColor } from "../store/theme";
import { Avatar } from "./common";
import { WornDecoration } from "./Decor";
import { Markdown, type MentionRenderer } from "./Markdown";

const noMentions: MentionRenderer = (node) => (node.t === "everyone" || node.t === "here" ? `@${node.t}` : null);

/** The colour or undefined (values from other servers are re-checked). */
const color = (value: string | undefined) => (isColor(value) ? value : undefined);

/** Banner, avatar, name and bio of a user. */
export function ProfileCard({
  user,
  profile,
  avatar,
  badges,
}: {
  user: Pick<User, "handle" | "display_name" | "avatar">;
  /** undefined while loading, null if none. */
  profile: UserProfile | null | undefined;
  /** Replaces the plain avatar (e.g. with a status dot). */
  avatar?: ReactNode;
  badges?: ReactNode;
}) {
  const { t } = useTranslation();
  const bio = profile?.bio ?? "";
  const blocks = useMemo(() => parseMarkdown(bio), [bio]);
  const accent = color(profile?.accent_color);
  const banner = color(profile?.banner_color) ?? accent;
  const style = {
    ...(accent ? { "--profile-accent": accent } : {}),
    ...(banner ? { "--profile-banner": banner } : {}),
  } as CSSProperties;

  return (
    <div className="profile-card" style={style}>
      <div className={profile?.banner ? "profile-banner with-image" : "profile-banner"} aria-hidden="true">
        {profile?.banner && <WornDecoration handle={user.handle} hash={profile.banner} className="profile-banner-image" />}
      </div>
      <div className="profile-body">
        <div className="profile-avatar">{avatar ?? <Avatar name={user.display_name} user={user} size={72} />}</div>
        <div className="profile-names">
          <div className="profile-name">{user.display_name}</div>
          <div className="muted small profile-handle">
            {user.handle}
          </div>
          {badges}
        </div>
        {profile === undefined ? (
          <p className="muted small">{t("common.loading")}</p>
        ) : (
          bio && (
            <section className="profile-bio" aria-label={t("profile.about")}>
              <h3 className="section-title">{t("profile.about")}</h3>
              <Markdown blocks={blocks} mention={noMentions} />
            </section>
          )
        )}
      </div>
    </div>
  );
}
