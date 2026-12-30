import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { AuthScreen } from "./components/AuthScreen";
import { ChatView } from "./components/ChatView";
import { alertDialog, DialogHost } from "./components/dialogs";
import { OwnDeviceAlert } from "./components/e2ee/OwnDeviceAlert";
import { GuildRail } from "./components/GuildRail";
import { GlobalContextMenu } from "./components/Menu";
import { MemberList } from "./components/MemberList";
import { JoinGuildModal } from "./components/modals/GuildModals";
import { Sidebar } from "./components/Sidebar";
import { IncomingCalls, VoiceView, useVoiceLifecycle } from "./components/voice/Voice";
import { useChat } from "./store/chat";
import { clearInviteLink, useInviteLink } from "./store/inviteLinks";
import { closeMembers, showContent, showNav, usePane } from "./store/mobile";
import { useReadTracking } from "./store/notifications";
import { usePushSetup } from "./store/push";
import { useSession } from "./store/session";

/** Shown until the home server's first READY; never a dead end. */
function Splash() {
  const { t } = useTranslation();
  const status = useSession((s) => s.status);
  const server = useSession((s) => s.api?.serverName ?? "");
  const retryHome = useSession((s) => s.retryHome);
  const signOut = useSession((s) => s.signOut);
  const [signingOut, setSigningOut] = useState(false);
  const unreachable = status === "reconnecting" || status === "closed";

  return (
    <div className="splash">
      <div className="splash-box">
        <p className="muted">{unreachable ? t("splash.unreachable", { server }) : t(`status.${status}`)}</p>
        {unreachable && <p className="small muted">{t("splash.hint")}</p>}
        <div className="splash-actions">
          {status === "reconnecting" && (
            <button type="button" onClick={retryHome}>
              {t("status.retryNow")}
            </button>
          )}
          <button
            type="button"
            className="secondary"
            disabled={signingOut}
            onClick={() => {
              setSigningOut(true);
              void signOut().finally(() => setSigningOut(false));
            }}
          >
            {t("sidebar.logout")}
          </button>
        </div>
      </div>
    </div>
  );
}

function Shell() {
  const { t } = useTranslation();
  const ready = useChat((s) => s.me !== null);
  const guildId = useChat((s) => s.selection.guildId);
  const channelId = useChat((s) => s.selection.channelId);
  const guild = useChat((s) => (guildId === "@me" ? undefined : s.guilds[guildId]));
  const voiceChannel = guild?.channels.find((c) => c.key === channelId && c.kind === "voice");
  const opened = useChat((s) => s.opened);
  const pane = usePane((s) => s.pane);
  const membersOpen = usePane((s) => s.members);
  const invite = useInviteLink((s) => s.invite);
  useVoiceLifecycle();
  useReadTracking();
  usePushSetup();

  // One-pane layout: opening a channel shows it; losing it shows the list.
  useEffect(() => {
    if (opened > 0) showContent();
  }, [opened]);
  useEffect(() => {
    if (!channelId) showNav();
  }, [channelId]);
  // The member list belongs to the channel it was opened from.
  useEffect(() => closeMembers, [guildId, channelId]);

  if (!ready) return <Splash />;
  return (
    <div className={`shell pane-${pane}`}>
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
      {/* Keyed: a dialog opened there must not move on to the next guild. */}
      {guildId !== "@me" && <MemberList key={guildId} guildId={guildId} channelKey={channelId} />}
      {guildId !== "@me" && membersOpen && <MemberList key={`${guildId} drawer`} guildId={guildId} channelKey={channelId} onClose={closeMembers} />}
      {invite && <JoinGuildModal key={invite} link={invite} onClose={clearInviteLink} />}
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

  const { t } = useTranslation();
  const accountReplaced = useSession((s) => s.accountReplaced);
  useEffect(() => {
    if (!accountReplaced) return;
    useSession.setState({ accountReplaced: false });
    void alertDialog(t("auth.replacedTitle"), t("auth.replaced"));
  }, [accountReplaced, t]);

  return (
    <>
      {api ? <Shell /> : <AuthScreen />}
      <DialogHost />
      <GlobalContextMenu />
    </>
  );
}
