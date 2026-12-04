import type { GuildEntry } from "../store/chat";
import { useGuildIconUrl } from "../store/files";
import { initials } from "./common";

/** A guild's icon image, or its initials. */
export function GuildIcon({ guild, size }: { guild: Pick<GuildEntry, "id" | "name" | "server" | "icon">; size: number }) {
  const url = useGuildIconUrl(guild.server, guild.id, guild.icon);
  if (url) {
    return <img className="guild-icon" src={url} alt="" aria-hidden="true" width={size} height={size} draggable={false} />;
  }
  return <>{initials(guild.name)}</>;
}
