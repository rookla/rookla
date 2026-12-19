import type { User } from "../api/types";
import { useChat } from "../store/chat";
import { useDecorationImage, useDecorationPrefs } from "../store/decorations";

/**
 * A decoration that fills its parent. Animated ones show a still picture;
 * styles.css swaps in the moving one while the row, card or tile around it
 * is pointed at.
 */
export function DecorationPicture({ hash, server, className }: { hash: string | undefined; server?: string; className: string }) {
  const image = useDecorationImage(hash, server);
  if (!image) return null;
  return (
    <span className={`decor ${className}${image.moving ? " decor-animated" : ""}`} aria-hidden="true">
      <img className="decor-still" src={image.still} alt="" draggable={false} />
      {image.moving && <img className="decor-moving" src={image.moving} alt="" draggable={false} />}
    </span>
  );
}

const serverOfHandle = (handle: string) => handle.slice(handle.indexOf(":") + 1);

/** `hash`, unless the viewer hides other people's decorations. */
export function useVisibleDecoration(handle: string | undefined, hash: string | undefined): string | undefined {
  const hidden = useDecorationPrefs((s) => s.hideOthers);
  const mine = useChat((s) => s.me?.handle === handle);
  return hidden && !mine ? undefined : hash;
}

/** A decoration worn by a user, loaded from their home server's images. */
export function WornDecoration({
  handle,
  hash,
  className,
}: {
  handle: string;
  hash: string | undefined;
  className: string;
}) {
  const visible = useVisibleDecoration(handle, hash);
  return <DecorationPicture hash={visible} server={serverOfHandle(handle)} className={className} />;
}

/** The picture behind a user's row; the row needs the class `has-nameplate`. */
export function Nameplate({ user }: { user: Pick<User, "handle" | "nameplate"> | undefined }) {
  if (!user?.nameplate) return null;
  return <WornDecoration handle={user.handle} hash={user.nameplate} className="nameplate" />;
}
