import { useEffect } from "react";
import { useTranslation } from "react-i18next";

import { AuthScreen } from "./components/AuthScreen";
import { ChatView } from "./components/ChatView";
import { DialogHost } from "./components/dialogs";
import { OwnDeviceAlert } from "./components/e2ee/OwnDeviceAlert";
import { GuildRail } from "./components/GuildRail";
import { MemberList } from "./components/MemberList";
import { Sidebar } from "./components/Sidebar";
import { IncomingCalls, VoiceView, useVoiceLifecycle } from "./components/voice/Voice";
import { useChat } from "./store/chat";
import { useReadTracking } from "./store/notifications";
import { useSession } from "./store/session";

function Shell() {
  const { t } = useTranslation();
  const ready = useChat((s) => s.me !== null);
  const guildId = useChat((s) => s.selection.guildId);
  const channelId = useChat((s) => s.selection.channelId);
  const status = useSession((s) => s.status);
  const guild = useChat((s) => (guildId === "@me" ? undefined : s.guilds[guildId]));
  const voiceChannel = guild?.channels.find((c) => c.key === channelId && c.kind === "voice");
  useVoiceLifecycle();
  useReadTracking();

  if (!ready) {
    return (
      <div className="splash">
        <p className="muted">{t(`status.${status}`)}</p>
      </div>
    );
  }
  return (
    <div className="shell">
      <a
        className="skip-link"
        href="#composer"
        onClick={(e) => {
          const field = document.querySelector<HTMLElement>("#composer textarea");
          if (field) {
            e.preventDefault();
            field.focus();
          }
        }}
      >
        {t("a11y.skipToComposer")}
      </a>
      <GuildRail />
      <Sidebar />
      {guild && voiceChannel ? (
        <VoiceView key={voiceChannel.key} guild={guild} channel={voiceChannel} />
      ) : (
        <ChatView key={channelId ?? "none"} />
      )}
      {guildId !== "@me" && <MemberList guildId={guildId} />}
      <OwnDeviceAlert />
      <IncomingCalls />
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
