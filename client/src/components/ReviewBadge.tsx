import { useTranslation } from "react-i18next";

/** How many reports or submissions wait for me; nothing when there are none. */
export function ReviewBadge({ count }: { count: number }) {
  const { t } = useTranslation();
  if (count <= 0) return null;
  const label = t("reviews.open", { count });
  return (
    <span className="review-badge" role="img" aria-label={label} title={label}>
      {count > 99 ? "99+" : count}
    </span>
  );
}
