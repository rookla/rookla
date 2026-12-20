import { useTranslation } from "react-i18next";

import { useChat } from "../../store/chat";
import { useApiFor } from "../../store/session";
import { Modal } from "../common";
import { OverwritePanel } from "./OverwritePanel";

/** Permissions of a category, which its channels inherit. */
export function CategoryPermissions({
  guildKey,
  categoryId,
  onClose,
}: {
  guildKey: string;
  categoryId: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const guild = useChat((s) => s.guilds[guildKey]);
  const api = useApiFor(guild?.server ?? "");
  const category = guild?.categories.find((c) => c.id === categoryId);
  // Deleted, or an edit hid it from me.
  if (!guild || !category) return null;
  // The gateway's CATEGORIES_UPDATE brings the changes.
  return (
    <Modal title={t("settings.categoryPermissions", { name: category.name })} onClose={onClose} wide>
      <OverwritePanel
        guild={guild}
        overwrites={category.overwrites ?? []}
        myPerms={guild.my_permissions}
        hint={t("settings.overwrite.categoryHint", { view: t("perms.VIEW_CHANNELS.name") })}
        onSave={async (id, kind, allow, deny) => {
          await api.setCategoryOverwrite(guild.id, category.id, id, kind, allow, deny);
        }}
        onRemove={async (id) => {
          await api.deleteCategoryOverwrite(guild.id, category.id, id);
        }}
      />
    </Modal>
  );
}
