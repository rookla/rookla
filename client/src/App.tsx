import { useEffect } from "react";
import { useTranslation } from "react-i18next";

import { AuthScreen } from "./components/AuthScreen";
import { ChatView } from "./components/ChatView";
import { DialogHost } from "./components/dialogs";
import { GuildRail } from "./components/GuildRail";
import { MemberList } from "./components/MemberList";
import { Sidebar } from "./components/Sidebar";
import { useChat } from "./store/chat";
import { useSession } from "./store/session";

function Shell() {
  const { t } = useTranslation();
  const ready = useChat((s) => s.me !== null);
  const guildId = useChat((s) => s.selection.guildId);
  const channelId = useChat((s) => s.selection.channelId);
  const status = useSession((s) => s.status);

  if (!ready) {
    return (
      <div className="splash">
        <p className="muted">{t(`status.${status}`)}</p>
      </div>
    );
  }
  return (
    <div className="shell">
      <GuildRail />
      <Sidebar />
      <ChatView key={channelId ?? "none"} />
      {guildId !== "@me" && <MemberList guildId={guildId} />}
    </div>
  );
}

export function App() {
  const { i18n } = useTranslation();
  const api = useSession((s) => s.api);
  const restore = useSession((s) => s.restore);

  useEffect(() => {
    document.documentElement.lang = i18n.resolvedLanguage ?? "en";
  }, [i18n.resolvedLanguage]);

  useEffect(() => restore(), [restore]);

  return (
    <>
      {api ? <Shell /> : <AuthScreen />}
      <DialogHost />
    </>
  );
}
