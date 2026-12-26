import { useEffect, useRef, useState, type HTMLAttributes, type ReactNode } from "react";
import { useShallow } from "zustand/react/shallow";
import { useTranslation } from "react-i18next";
import type { Track } from "livekit-client";

import { hasPermission, Permission, type User, type VoiceState } from "../../api/types";
import type { ApiClient } from "../../api/client";
import { channelPrefs, serverOf, useChat, type ChannelEntry, type GuildEntry, type Key } from "../../store/chat";
import { useOpenChannel } from "../../store/mobile";
import { notifyCall } from "../../store/notifications";
import { usePresence } from "../../store/presence";
import { useApiFor, useSession } from "../../store/session";
import {
  listDevices,
  loadDevices,
  useVoice,
  type CameraQuality,
  type InputMode,
  type NoiseSuppression,
  type ScreenQuality,
  type VoiceDevices,
  type VoiceParticipant,
} from "../../store/voice";
import { BackButton } from "../BackButton";
import { MembersButton } from "../MembersButton";
import { Avatar, errorText, Modal } from "../common";
import { alertDialog } from "../dialogs";
import { useContextMenu, useMenu, useMenuHost, type Point } from "../Menu";
import { UserMenu } from "../UserMenu";
import { dmTitle } from "../Sidebar";
import { useRing } from "../../ringtone";
import { Icon } from "../icons";

/** Voice states of one channel, in join order. */
function useChannelVoiceStates(guild: GuildEntry, channelId: string): VoiceState[] {
  return (guild.voice_states ?? []).filter((v) => v.channel_id === channelId);
}

/**
 * Leaves voice when the guild or channel disappears (left, kicked, deleted,
 * signed out) and shows voice errors, also those that happen later (a
 * declined microphone prompt, being disconnected by a moderator).
 */
export function useVoiceLifecycle() {
  const { t } = useTranslation();
  const error = useVoice((s) => s.error);
  const guildKey = useVoice((s) => s.guildKey);
  const channelKey = useVoice((s) => s.channelKey);
  const channelGone = useChat((s) => {
    if (!guildKey || !channelKey) return false;
    if (guildKey === "@me") return !(channelKey in s.dms);
    const g = s.guilds[guildKey];
    return !g || !g.channels.some((c) => c.key === channelKey);
  });

  useEffect(() => {
    if (channelGone) void useVoice.getState().leave();
  }, [channelGone]);

  // The channel's audio bitrate, also when an admin changes it during the call.
  const bitrate = useChat((s) =>
    guildKey && guildKey !== "@me" ? s.guilds[guildKey]?.channels.find((c) => c.key === channelKey)?.bitrate : undefined,
  );
  useEffect(() => {
    void useVoice.getState().setBitrate(bitrate ?? null);
  }, [bitrate]);

  useEffect(() => () => void useVoice.getState().leave(), []);

  useSelfStateSync();
  usePushToTalk();

  useEffect(() => {
    if (!error) return;
    useVoice.getState().clearError();
    void alertDialog(t("voice.title"), errorText(t, error));
  }, [error, t]);
}

/** Whether a key event comes from a field where the key would type text. */
function typing(e: KeyboardEvent): boolean {
  const el = e.target as HTMLElement | null;
  if (!el) return false;
  const editable = el.isContentEditable || el.tagName === "TEXTAREA" || el.tagName === "SELECT" ||
    (el.tagName === "INPUT" && !["checkbox", "radio", "range", "button"].includes((el as HTMLInputElement).type));
  return editable && e.key.length === 1;
}

/**
 * Push-to-talk: transmits while the chosen key is held in this window.
 * Keys that would type into a text field don't count there.
 */
function usePushToTalk() {
  const active = useVoice((s) => s.status === "connected" && s.input.mode === "ptt");
  const key = useVoice((s) => s.input.pttKey);
  useEffect(() => {
    if (!active) return;
    const { setPtt } = useVoice.getState();
    const down = (e: KeyboardEvent) => {
      if (e.code !== key || e.repeat || typing(e)) return;
      setPtt(true);
    };
    const up = (e: KeyboardEvent) => {
      if (e.code === key) setPtt(false);
    };
    const release = () => setPtt(false);
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    window.addEventListener("blur", release);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
      window.removeEventListener("blur", release);
      release();
    };
  }, [active, key]);
}

/** Whether I count as muted: push-to-talk counts as muted only when I muted it. */
function selfMuted(s: ReturnType<typeof useVoice.getState>): boolean {
  return s.input.mode === "ptt" ? s.pttMuted || s.deafened || !s.canSpeak : !s.micEnabled;
}

/**
 * Keeps my voice state on the server (seen by others outside the room) in
 * line with the room: sends it whenever they differ, which also repairs a
 * report that arrived before the server knew I had joined.
 */
function useSelfStateSync() {
  const local = useVoice(
    useShallow((s) =>
      s.status === "connected"
        ? {
            self_mute: selfMuted(s),
            self_deaf: s.deafened,
            self_video: s.cameraEnabled,
            self_stream: s.screenEnabled,
          }
        : null,
    ),
  );
  const guildKey = useVoice((s) => s.guildKey);
  const channelKey = useVoice((s) => s.channelKey);
  const remote = useChat(
    useShallow((s) => {
      const server = channelKey ? serverOf(channelKey) : undefined;
      const myId = server ? s.meByServer[server]?.id : undefined;
      let channelId: string | undefined;
      let states: VoiceState[] = [];
      if (guildKey === "@me" && channelKey) {
        channelId = s.dms[channelKey]?.id;
        states = s.dmVoice[channelKey] ?? [];
      } else if (guildKey) {
        const guild = s.guilds[guildKey];
        channelId = guild?.channels.find((c) => c.key === channelKey)?.id;
        states = (guild?.voice_states ?? []).filter((v) => v.channel_id === channelId);
      }
      const vs = states.find((v) => v.user.id === myId);
      return {
        server,
        channelId,
        known: !!vs,
        self_mute: !!vs?.self_mute,
        self_deaf: !!vs?.self_deaf,
        self_video: !!vs?.self_video,
        self_stream: !!vs?.self_stream,
      };
    }),
  );
  const api = useSession((s) => (remote.server ? s.clients[remote.server] : undefined));
  const sending = useRef(false);
  // Bumped after each request so a change made meanwhile is sent next.
  const [round, setRound] = useState(0);

  useEffect(() => {
    if (!local || !api || !remote.channelId || !remote.known || sending.current) return;
    const same =
      local.self_mute === remote.self_mute &&
      local.self_deaf === remote.self_deaf &&
      local.self_video === remote.self_video &&
      local.self_stream === remote.self_stream;
    if (same) return;
    sending.current = true;
    void api
      .updateVoiceSelf(remote.channelId, local)
      .catch(() => {})
      .finally(() => {
        setTimeout(() => {
          sending.current = false;
          setRound((n) => n + 1);
        }, 1000);
      });
  }, [local, remote, api, round]);
}

/** Joins a voice channel; failures surface through `useVoiceLifecycle`. */
export function useJoinVoice(guild: GuildEntry) {
  const api = useApiFor(guild.server);
  return (channel: ChannelEntry) => useVoice.getState().join(channel, guild.key, api);
}

function canConnect(channel: ChannelEntry, guild: GuildEntry): boolean {
  return hasPermission(channel.my_permissions ?? guild.my_permissions, Permission.CONNECT);
}

/** A voice channel at its user limit that I may not join anyway. */
function isFull(channel: ChannelEntry, guild: GuildEntry, present: number): boolean {
  if (!channel.user_limit || present < channel.user_limit) return false;
  return !hasPermission(channel.my_permissions ?? guild.my_permissions, Permission.MOVE_MEMBERS);
}

// ------------------------------------------------------- member actions

type VoiceMemberProps = {
  identity: string;
  state: VoiceState | undefined;
  /** Absent in DM calls. */
  guild?: GuildEntry;
  channel: ChannelEntry;
};

/** What I may do with someone in a voice channel; `has` is false if nothing. */
function useVoiceMemberAbilities({ identity, guild, channel }: VoiceMemberProps) {
  const myId = useChat((s) => s.meByServer[channel.server]?.id);
  const inRoom = useVoice((s) => s.channelKey === channel.key);
  const perms = channel.my_permissions ?? guild?.my_permissions;
  const canMute = !!guild && hasPermission(guild.my_permissions, Permission.MUTE_MEMBERS);
  const canMove = !!guild && !!perms && hasPermission(perms, Permission.MOVE_MEMBERS);
  const me = identity === myId;
  const targets = canMove
    ? (guild?.channels ?? []).filter((c) => c.kind === "voice" && c.key !== channel.key && canConnect(c, guild!))
    : [];
  return { inRoom, canMute, canMove, targets, has: !me && (inRoom || canMute || canMove) };
}

/**
 * Someone's volume (just for me) and, with the permissions, server mute,
 * moving to another channel and disconnecting. `close` runs before an action.
 */
function VoiceMemberItems({ close, ...props }: VoiceMemberProps & { close: () => void }) {
  const { t } = useTranslation();
  const { identity, state, guild, channel } = props;
  const api = useApiFor(channel.server);
  const volume = useVoice((s) => s.volumeOf(channel.server, identity));
  const { inRoom, canMute, canMove, targets, has } = useVoiceMemberAbilities(props);
  if (!has) return null;

  async function act(fn: () => Promise<void>) {
    close();
    try {
      await fn();
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  return (
    <>
          {inRoom && (
            <label className="voice-volume">
              <span>{t("voice.volume", { value: Math.round(volume * 100) })}</span>
              <input
                type="range"
                data-menu-item
                min={0}
                max={100}
                step={5}
                value={Math.round(volume * 100)}
                onChange={(e) => useVoice.getState().setVolume(identity, Number(e.target.value) / 100)}
              />
            </label>
          )}
          {canMute && (
            <button
              type="button"
              role="menuitem"
              onClick={() => void act(() => api.setServerMute(guild!.id, identity, !state?.server_muted))}
            >
              {state?.server_muted ? t("voice.serverUnmute") : t("voice.serverMute")}
            </button>
          )}
          {targets.length > 0 && (
            <div role="group" aria-label={t("voice.moveTo")} className="menu-group">
              <span className="menu-heading muted small">{t("voice.moveTo")}</span>
              {targets.map((c) => (
                <button
                  key={c.key}
                  type="button"
                  role="menuitem"
                  onClick={() => void act(() => api.moveVoiceMember(guild!.id, identity, c.id))}
                >
                  <Icon name="speaker" size={14} /> {c.name}
                </button>
              ))}
            </div>
          )}
          {canMove && (
            <button
              type="button"
              role="menuitem"
              className="danger"
              onClick={() => void act(() => api.disconnectVoice(channel.id, identity))}
            >
              {t("voice.disconnect")}
            </button>
          )}
    </>
  );
}

/** The "…" button with `VoiceMemberItems`. */
function VoiceMemberMenu({ name, className, ...props }: VoiceMemberProps & { name: string; className: string }) {
  const { t } = useTranslation();
  const menu = useMenu();
  const { has } = useVoiceMemberAbilities(props);
  if (!has) return null;
  return (
    <>
      <button
        type="button"
        className={`icon-button ${className}`}
        {...menu.triggerProps}
        aria-label={t("voice.moderate", { name })}
      >
        <Icon name="more" size={16} />
      </button>
      {menu.open && (
        <div className="menu voice-menu" {...menu.menuProps}>
          <VoiceMemberItems {...props} close={() => menu.close(false)} />
        </div>
      )}
    </>
  );
}

/** Right-click menu of someone in voice: their person menu plus the voice actions. */
function VoiceUserMenu({ user, at, onDone, ...props }: VoiceMemberProps & { user: User; at: Point; onDone: () => void }) {
  return (
    <UserMenu user={user} guildKey={props.guild?.key} at={at} onDone={onDone}>
      <VoiceHostItems {...props} />
    </UserMenu>
  );
}

function VoiceHostItems(props: VoiceMemberProps) {
  const host = useMenuHost();
  const { has } = useVoiceMemberAbilities(props);
  if (!has) return null;
  return (
    <>
      <hr />
      <VoiceMemberItems {...props} close={() => host?.close()} />
    </>
  );
}

/** A list row of someone in voice; right click opens `VoiceUserMenu`. */
function VoiceUserRow({
  className,
  children,
  ...props
}: VoiceMemberProps & { user: User; className?: string; children: ReactNode }) {
  const menu = useContextMenu();
  return (
    <li className={className} onContextMenu={menu.onContextMenu}>
      {children}
      {menu.at && <VoiceUserMenu {...props} at={menu.at} onDone={menu.close} />}
    </li>
  );
}

// ---------------------------------------------------------------- sidebar

/** Voice channels with the people in them. */
/** One voice channel in the sidebar, with who is in it. */
export function VoiceChannelItem({
  guild,
  channel: c,
  gear,
  itemProps,
}: {
  guild: GuildEntry;
  channel: ChannelEntry;
  gear: ReactNode;
  /** Extra props of the list item (drag and drop, context menu). */
  itemProps?: HTMLAttributes<HTMLLIElement>;
}) {
  const { t } = useTranslation();
  const selected = useChat((s) => s.selection.channelId);
  const select = useChat((s) => s.select);
  const myChannel = useVoice((s) => s.channelKey);
  const speakingIds = useVoice(
    useShallow((s) => s.participants.filter((p) => p.speaking).map((p) => p.identity)),
  );
  const speaking = new Set(speakingIds);
  const join = useJoinVoice(guild);

  const present = (guild.voice_states ?? []).filter((v) => v.channel_id === c.id);
  const full = isFull(c, guild, present.length);
  return (
    <li {...itemProps} className={`channel-voice ${itemProps?.className ?? ""}`}>
      <div className="channel-item">
        <button
          type="button"
          className={c.key === selected ? "active" : ""}
          onClick={() => {
            select(guild.key, c.key);
            if (myChannel !== c.key && canConnect(c, guild) && !full) void join(c);
          }}
          title={full ? t("voice.full") : t("voice.joinChannel", { name: c.name })}
        >
          <span className="hash">
            <Icon name="speaker" size={16} />
          </span>
          <span className="channel-name">{c.name}</span>
          {!!c.user_limit && (
            <span
              className={`voice-limit${present.length >= c.user_limit ? " full" : ""}`}
              aria-label={t("voice.occupancy", { count: present.length, limit: c.user_limit })}
            >
              {present.length}/{c.user_limit}
            </span>
          )}
        </button>
        {gear}
      </div>
      {present.length > 0 && (
        <ul className="voice-members">
          {present.map((v) => (
            <VoiceUserRow
              key={v.user.id}
              className={myChannel === c.key && speaking.has(v.user.id) ? "speaking" : ""}
              user={v.user}
              identity={v.user.id}
              state={v}
              guild={guild}
              channel={c}
            >
              <Avatar name={v.user.display_name} user={v.user} size={20} />
              <span className="voice-member-name">{v.user.display_name}</span>
              <VoiceFlags state={v} />
              <VoiceMemberMenu
                identity={v.user.id}
                name={v.user.display_name}
                state={v}
                guild={guild}
                channel={c}
                className="voice-member-menu"
              />
            </VoiceUserRow>
          ))}
        </ul>
      )}
    </li>
  );
}

/** Small icons for someone's mute, sound, camera and screen state. */
function VoiceFlags({ state: v }: { state: VoiceState }) {
  const { t } = useTranslation();
  const flag = (label: string, icon: Parameters<typeof Icon>[0]["name"], className = "") => (
    <span className={`voice-flag ${className}`} title={label} role="img" aria-label={label}>
      <Icon name={icon} size={14} />
    </span>
  );
  return (
    <>
      {v.self_stream && (
        <span className="badge live-badge" title={t("voice.sharingScreen")}>
          {t("voice.live")}
        </span>
      )}
      {v.self_video && flag(t("voice.cameraIsOn"), "camera")}
      {v.server_muted
        ? flag(t("voice.serverMuted"), "micOff", "server")
        : v.self_mute && flag(t("voice.selfMuted"), "micOff")}
      {v.self_deaf && flag(t("voice.selfDeafened"), "headphonesOff")}
    </>
  );
}

/** Mute / deafen / camera / screen / leave buttons. */
function Controls({ compact }: { compact?: boolean }) {
  const { t } = useTranslation();
  const v = useVoice();
  const [settings, setSettings] = useState(false);
  const muted = selfMuted(v);

  const run = (action: () => Promise<void>) => action();

  const button = (
    label: string,
    icon: Parameters<typeof Icon>[0]["name"],
    onClick: () => void,
    opts: { on?: boolean; danger?: boolean; disabled?: boolean } = {},
  ) => (
    <button
      type="button"
      className={`voice-button${opts.on ? " on" : ""}${opts.danger ? " danger" : ""}`}
      onClick={onClick}
      disabled={opts.disabled}
      aria-label={label}
      aria-pressed={opts.on}
      title={label}
    >
      <Icon name={icon} />
    </button>
  );

  return (
    <div className="voice-controls">
      {button(
        muted ? t("voice.unmute") : t("voice.mute"),
        muted ? "micOff" : "mic",
        () => void run(v.toggleMic),
        { on: muted, disabled: !v.canSpeak },
      )}
      {button(
        v.deafened ? t("voice.undeafen") : t("voice.deafen"),
        v.deafened ? "headphonesOff" : "headphones",
        () => void run(v.toggleDeafen),
        { on: v.deafened },
      )}
      {!compact &&
        button(
          v.cameraEnabled ? t("voice.cameraOff") : t("voice.cameraOn"),
          v.cameraEnabled ? "camera" : "cameraOff",
          () => void run(v.toggleCamera),
          { on: v.cameraEnabled, disabled: !v.canVideo },
        )}
      {!compact &&
        button(
          v.screenEnabled ? t("voice.screenOff") : t("voice.screenOn"),
          "screen",
          () => void run(v.toggleScreen),
          { on: v.screenEnabled, disabled: !v.canShare || !navigator.mediaDevices?.getDisplayMedia },
        )}
      {button(t("voice.settings"), "settings", () => setSettings(true))}
      {button(t("voice.leave"), "hangup", () => void v.leave(), { danger: true })}
      {settings && <VoiceSettings onClose={() => setSettings(false)} />}
      {!compact && v.input.mode === "ptt" && !muted && (
        <span className={`ptt-hint muted small${v.pttActive ? " active" : ""}`} role="status">
          {v.pttActive ? t("voice.transmitting") : t("voice.pttHint", { key: keyLabel(v.input.pttKey) })}
        </span>
      )}
    </div>
  );
}

/** Connection status above the user panel while in a voice channel. */
export function VoicePanel() {
  const { t } = useTranslation();
  const status = useVoice((s) => s.status);
  const channelKey = useVoice((s) => s.channelKey);
  const guildKey = useVoice((s) => s.guildKey);
  const channelName = useVoice((s) => s.channelName);
  const encryption = useVoice((s) => s.encryption);
  const place = useChat((s) => {
    if (guildKey === "@me") {
      const dm = channelKey ? s.dms[channelKey] : undefined;
      return dm ? t("voice.callWith", { name: dmTitle(dm, s.me) }) : "";
    }
    return `${channelName ?? ""} · ${guildKey ? (s.guilds[guildKey]?.name ?? "") : ""}`;
  });
  const select = useChat((s) => s.select);
  if (status === "idle" || !guildKey || !channelKey) return null;

  return (
    <section className="voice-panel" aria-label={t("voice.title")}>
      <button type="button" className="voice-panel-info" onClick={() => select(guildKey, channelKey)}>
        <span className={`voice-status status-${status}`}>
          {t(`voice.status.${status}`)}
          {encryption !== "none" && (
            <span
              className={`voice-e2ee${encryption === "e2ee_error" ? " warn" : ""}`}
              title={t(encryption === "e2ee" ? "voice.e2ee" : "voice.e2eeError")}
              aria-label={t(encryption === "e2ee" ? "voice.e2ee" : "voice.e2eeError")}
              role="img"
            >
              <Icon name={encryption === "e2ee" ? "lock" : "warning"} />
            </span>
          )}
        </span>
        <span className="muted small">{place}</span>
      </button>
      <Controls compact />
    </section>
  );
}

// ------------------------------------------------------------- main view

function VideoTrack({ track, mirror }: { track: Track; mirror?: boolean }) {
  const ref = useRef<HTMLVideoElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    track.attach(el);
    return () => {
      track.detach(el);
    };
  }, [track]);
  return <video ref={ref} className={mirror ? "mirror" : ""} autoPlay playsInline muted />;
}

function Tile({
  participant,
  state,
  guild,
  channel,
  screen,
}: {
  participant: VoiceParticipant;
  state: VoiceState | undefined;
  /** Absent in DM calls, which have no moderation. */
  guild?: GuildEntry;
  channel: ChannelEntry;
  screen?: boolean;
}) {
  const { t } = useTranslation();
  const menu = useContextMenu();
  const track = screen ? participant.screen : participant.camera;
  const name = state?.user.display_name ?? participant.name;

  return (
    <div
      className={`voice-tile${participant.speaking && !screen ? " speaking" : ""}${screen ? " screen" : ""}`}
      onContextMenu={state ? menu.onContextMenu : undefined}
    >
      {menu.at && state && (
        <VoiceUserMenu
          user={state.user}
          identity={participant.identity}
          state={state}
          guild={guild}
          channel={channel}
          at={menu.at}
          onDone={menu.close}
        />
      )}
      {track ? (
        <VideoTrack track={track} mirror={participant.isLocal && !screen} />
      ) : (
        <Avatar name={name} user={state?.user} size={72} />
      )}
      <div className="voice-tile-label">
        {!screen && !participant.micEnabled && <Icon name="micOff" size={14} />}
        <span>{screen ? t("voice.screenOf", { name }) : name}</span>
        {state?.server_muted && <span className="badge">{t("voice.serverMuted")}</span>}
      </div>
      {!participant.isLocal && !screen && (
        <VoiceMemberMenu
          identity={participant.identity}
          name={name}
          state={state}
          guild={guild}
          channel={channel}
          className="voice-tile-menu"
        />
      )}
    </div>
  );
}

/** Main area for a selected voice channel. */
export function VoiceView({ guild, channel }: { guild: GuildEntry; channel: ChannelEntry }) {
  const { t } = useTranslation();
  const voice = useVoice();
  const present = useChannelVoiceStates(guild, channel.id);
  const join = useJoinVoice(guild);
  const here = voice.channelKey === channel.key;
  const allowed = canConnect(channel, guild);
  const full = isFull(channel, guild, present.length);
  const byId = new Map(present.map((v) => [v.user.id, v]));

  return (
    <main className="chat voice-view">
      <header className="chat-header">
        <BackButton />
        <h2>
          <Icon name="speaker" /> {channel.name}
        </h2>
        {channel.topic && <span className="muted">{channel.topic}</span>}
        <MembersButton />
      </header>
      {here && voice.status !== "connecting" ? (
        <>
          <div className="voice-grid">
            {voice.participants
              .filter((p) => p.screen)
              .map((p) => (
                <Tile
                  key={`${p.identity}:screen`}
                  participant={p}
                  state={byId.get(p.identity)}
                  guild={guild}
                  channel={channel}
                  screen
                />
              ))}
            {voice.participants.map((p) => (
              <Tile key={p.identity} participant={p} state={byId.get(p.identity)} guild={guild} channel={channel} />
            ))}
          </div>
          <footer className="voice-footer">
            {voice.status === "reconnecting" && <span className="muted">{t("voice.status.reconnecting")}</span>}
            <Controls />
          </footer>
        </>
      ) : (
        <div className="voice-lobby">
          {present.length > 0 ? (
            <ul className="voice-lobby-list">
              {present.map((v) => (
                <VoiceUserRow key={v.user.id} user={v.user} identity={v.user.id} state={v} guild={guild} channel={channel}>
                  <Avatar name={v.user.display_name} user={v.user} size={48} />
                  <span>{v.user.display_name}</span>
                </VoiceUserRow>
              ))}
            </ul>
          ) : (
            <p className="muted">{t("voice.empty")}</p>
          )}
          {!!channel.user_limit && (
            <p className="muted small">
              {t("voice.occupancy", { count: present.length, limit: channel.user_limit })}
            </p>
          )}
          <button
            type="button"
            disabled={!allowed || full || (here && voice.status === "connecting")}
            onClick={() => void join(channel)}
          >
            {here && voice.status === "connecting" ? t("voice.status.connecting") : t("voice.join")}
          </button>
          {!allowed && <p className="muted small">{t("voice.noConnect")}</p>}
          {allowed && full && <p className="muted small">{t("voice.full")}</p>}
        </div>
      )}
    </main>
  );
}

// --------------------------------------------------------------- DM calls

/** How long a new call rings (and the caller hears ringback), in ms. */
const RING_MS = 45_000;

/** The current time, re-rendering every second while `active`. */
function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    const tick = () => setNow(Date.now());
    // Catch up at once: `now` may be stale from an inactive stretch.
    const first = window.setTimeout(tick, 0);
    const id = window.setInterval(tick, 1000);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(id);
    };
  }, [active]);
  return now;
}

/** Whether a call that started at `since` still rings at `now`. */
function stillRinging(since: string, now: number): boolean {
  return now - Date.parse(since) < RING_MS;
}

/** Marks a DM's call declined by me here at once, and tells everyone. */
function declineCall(channelKey: Key, api: ApiClient): void {
  const s = useChat.getState();
  const server = serverOf(channelKey);
  const myId = s.meByServer[server]?.id;
  const channel = s.dms[channelKey];
  if (!myId || !channel) return;
  s.apply({ t: "CALL_DECLINE", d: { channel_id: channel.id, user_id: myId } }, server);
  void api.declineCall(channel.id).catch(() => {});
}

/** Starts or joins the call of a DM. */
export function useJoinCall(channel: ChannelEntry) {
  const api = useApiFor(channel.server);
  return () => useVoice.getState().join(channel, "@me", api);
}

/** Header button of a DM: start or join its call (hidden without voice). */
export function CallButton({ channel }: { channel: ChannelEntry }) {
  const { t } = useTranslation();
  const join = useJoinCall(channel);
  const here = useVoice((s) => s.channelKey === channel.key);
  const active = useChat((s) => (s.dmVoice[channel.key]?.length ?? 0) > 0);
  const available = useChat((s) => !!s.voiceAvailable[channel.server]);
  if (here || !available) return null;
  const label = active ? t("voice.joinCall") : t("voice.startCall");
  return (
    <button type="button" className="icon-button header-call" title={label} aria-label={label} onClick={() => void join()}>
      <Icon name="phone" size={16} />
    </button>
  );
}

/** The call of a DM, above its messages: tiles while I'm in it, otherwise who is. */
export function DmCall({ channel }: { channel: ChannelEntry }) {
  const { t } = useTranslation();
  const voice = useVoice();
  const api = useApiFor(channel.server);
  const present = useChat(useShallow((s) => s.dmVoice[channel.key] ?? []));
  const myId = useChat((s) => s.meByServer[channel.server]?.id);
  const declines = useChat(useShallow((s) => s.callDeclines[channel.key] ?? []));
  const join = useJoinCall(channel);
  const here = voice.channelKey === channel.key;
  const byId = new Map(present.map((v) => [v.user.id, v]));
  const since = present.map((v) => v.joined_at).sort()[0];
  const maybeRinging = !here && !!since && !!myId && !declines.includes(myId);
  const now = useNow(maybeRinging);
  const ringing = maybeRinging && stillRinging(since, now);

  if (here && voice.status !== "connecting") {
    const declinedBy = declines
      .filter((id) => id !== myId)
      .map((id) => channel.recipients?.find((u) => u.id === id)?.display_name ?? t("chat.unknownUser"));
    return (
      <section className="dm-call" aria-label={t("voice.dmCall")}>
        <div className="voice-grid">
          {voice.participants
            .filter((p) => p.screen)
            .map((p) => (
              <Tile key={`${p.identity}:screen`} participant={p} state={byId.get(p.identity)} channel={channel} screen />
            ))}
          {voice.participants.map((p) => (
            <Tile key={p.identity} participant={p} state={byId.get(p.identity)} channel={channel} />
          ))}
        </div>
        <footer className="voice-footer">
          {voice.participants.length < 2 && (
            <span className="muted" role="status">
              {declinedBy.length > 0 ? t("voice.declined", { names: declinedBy.join(", ") }) : t("voice.waiting")}
            </span>
          )}
          {voice.status === "reconnecting" && <span className="muted">{t("voice.status.reconnecting")}</span>}
          <Controls />
        </footer>
      </section>
    );
  }
  if (present.length === 0 && !here) return null;
  return (
    <section className="dm-call-banner" aria-label={t("voice.dmCall")}>
      <Icon name="phone" size={16} />
      <span>{t("voice.inCall", { names: present.map((v) => v.user.display_name).join(", ") })}</span>
      <button type="button" disabled={here} onClick={() => void join()}>
        {here ? t("voice.status.connecting") : t("voice.joinCall")}
      </button>
      {ringing && (
        <button type="button" className="secondary" onClick={() => declineCall(channel.key, api)}>
          {t("voice.decline")}
        </button>
      )}
    </section>
  );
}

interface IncomingRing {
  key: Key;
  caller: string;
  callerUser: Pick<User, "handle" | "avatar">;
  /** When the call started. */
  since: string;
  /** The DM is muted: show the call, but don't ring or notify. */
  muted: boolean;
}

/** Calls in my DMs that I'm not in and haven't declined. */
function useIncomingRings(): IncomingRing[] {
  // Strings, so the shallow comparison keeps the selection stable.
  const ids = useChat(
    useShallow((s) => {
      const out: string[] = [];
      for (const [key, states] of Object.entries(s.dmVoice)) {
        const myId = s.meByServer[serverOf(key)]?.id;
        if (!myId || states.length === 0 || !s.dms[key]) continue;
        if (states.some((v) => v.user.id === myId) || s.callDeclines[key]?.includes(myId)) continue;
        const first = [...states].sort((a, b) => a.joined_at.localeCompare(b.joined_at))[0]!;
        const { display_name, handle, avatar } = first.user;
        out.push(
          JSON.stringify([key, display_name, handle, avatar ?? null, first.joined_at, channelPrefs(s, key).muted]),
        );
      }
      return out;
    }),
  );
  return ids.map((id) => {
    const [key, caller, handle, avatar, since, muted] = JSON.parse(id) as [
      Key,
      string,
      string,
      string | null,
      string,
      boolean,
    ];
    return { key, caller, callerUser: { handle, avatar: avatar ?? undefined }, since, muted };
  });
}

/**
 * Incoming DM calls: a toast to join or decline (except for the open DM,
 * which shows a banner), a desktop notification and a ringtone; and the
 * ringback while my own call waits for the other side. Muted DMs and Do
 * Not Disturb stay silent.
 */
export function IncomingCalls() {
  const { t } = useTranslation();
  const rings = useIncomingRings();
  const myCall = useVoice((s) => s.channelKey);
  const myStatus = useVoice((s) => s.status);
  const alone = useVoice((s) => s.participants.length < 2);
  const dnd = usePresence((s) => s.pref === "dnd");
  // My DM call: when I joined and whether the other side declined.
  const outgoing = useChat((s) => {
    if (!myCall || !(myCall in s.dms)) return null;
    const myId = s.meByServer[serverOf(myCall)]?.id;
    const mine = s.dmVoice[myCall]?.find((v) => v.user.id === myId);
    const declined = (s.callDeclines[myCall] ?? []).some((id) => id !== myId);
    return mine && !declined ? mine.joined_at : null;
  });
  const open = useOpenChannel();
  const audible = rings.filter((r) => r.key !== myCall && !r.muted);
  const waiting = !!outgoing && myStatus === "connected" && alone;
  const now = useNow(audible.length > 0 || waiting);
  const ringingNow = audible.filter((r) => stillRinging(r.since, now));
  const visible = rings.filter((r) => r.key !== myCall && r.key !== open);
  const notified = useRef(new Set<string>());

  useRing(
    dnd ? null : ringingNow.length > 0 ? "incoming" : waiting && stillRinging(outgoing, now) ? "outgoing" : null,
  );

  useEffect(() => {
    for (const r of ringingNow) {
      const id = `${r.key}@${r.since}`;
      if (notified.current.has(id)) continue;
      notified.current.add(id);
      notifyCall(r.key, r.caller);
    }
  }, [ringingNow]);

  if (visible.length === 0) return null;
  return (
    <div className="incoming-calls" role="status">
      {visible.map((r) => (
        <IncomingCall
          key={r.key}
          channelKey={r.key}
          caller={r.caller}
          callerUser={r.callerUser}
          label={t("voice.incomingCall", { name: r.caller })}
        />
      ))}
    </div>
  );
}

function IncomingCall({
  channelKey,
  caller,
  callerUser,
  label,
}: {
  channelKey: Key;
  caller: string;
  callerUser: Pick<User, "handle" | "avatar">;
  label: string;
}) {
  const { t } = useTranslation();
  const channel = useChat((s) => s.dms[channelKey]);
  const api = useApiFor(serverOf(channelKey));
  return (
    <div className="incoming-call">
      <Avatar name={caller} user={callerUser} size={32} />
      <span>{label}</span>
      <button
        type="button"
        onClick={() => {
          useChat.getState().select("@me", channelKey);
          if (channel) void useVoice.getState().join(channel, "@me", api);
        }}
      >
        {t("voice.joinCall")}
      </button>
      <button type="button" className="secondary" onClick={() => declineCall(channelKey, api)}>
        {t("voice.decline")}
      </button>
    </div>
  );
}

// ---------------------------------------------------------------- devices

function DeviceSelect({
  kind,
  label,
  devices,
  value,
  onChange,
}: {
  kind: MediaDeviceKind;
  label: string;
  devices: MediaDeviceInfo[];
  value: string | undefined;
  onChange: (kind: keyof VoiceDevices, id: string) => void;
}) {
  const { t } = useTranslation();
  return (
    <label>
      {label}
      <select value={value ?? ""} onChange={(e) => onChange(kind as keyof VoiceDevices, e.target.value)}>
        <option value="">{t("voice.defaultDevice")}</option>
        {devices.map((d, i) => (
          <option key={d.deviceId || i} value={d.deviceId}>
            {d.label || t("voice.deviceN", { n: i + 1 })}
          </option>
        ))}
      </select>
    </label>
  );
}

/** A readable name for a `KeyboardEvent.code`. */
function keyLabel(code: string): string {
  if (code.startsWith("Key")) return code.slice(3);
  if (code.startsWith("Digit")) return code.slice(5);
  if (code === "Backquote") return "^ / `";
  return code;
}

/** Push-to-talk key: click, then press the key to use. */
function KeyRecorder({ value, onChange }: { value: string; onChange: (code: string) => void }) {
  const { t } = useTranslation();
  const [recording, setRecording] = useState(false);
  return (
    <button
      type="button"
      className="secondary key-recorder"
      aria-live="polite"
      onClick={() => setRecording(true)}
      onBlur={() => setRecording(false)}
      onKeyDown={(e) => {
        if (!recording) return;
        e.preventDefault();
        e.stopPropagation();
        if (e.key !== "Escape") onChange(e.code);
        setRecording(false);
      }}
    >
      {recording ? t("voice.pressKey") : keyLabel(value)}
    </button>
  );
}

function InputSettingsFields() {
  const { t } = useTranslation();
  const input = useVoice((s) => s.input);
  const setInput = useVoice((s) => s.setInput);
  return (
    <>
      <fieldset className="kind-choice">
        <legend>{t("voice.inputMode")}</legend>
        {(["voice", "ptt"] as InputMode[]).map((mode) => (
          <label key={mode} className="radio">
            <input
              type="radio"
              name="voice-input-mode"
              checked={input.mode === mode}
              onChange={() => void setInput({ ...input, mode })}
            />
            {t(`voice.inputModes.${mode}`)}
          </label>
        ))}
      </fieldset>
      {input.mode === "ptt" && (
        <div className="field-row">
          <span>{t("voice.pttKey")}</span>
          <KeyRecorder value={input.pttKey} onChange={(code) => void setInput({ ...input, pttKey: code })} />
          <span className="muted small">{t("voice.pttWindowOnly")}</span>
        </div>
      )}
      <fieldset className="kind-choice">
        <legend>{t("voice.noise")}</legend>
        {(["off", "standard", "strong"] as NoiseSuppression[]).map((noise) => (
          <label key={noise} className="radio">
            <input
              type="radio"
              name="voice-noise"
              checked={input.noise === noise}
              onChange={() => void setInput({ ...input, noise })}
            />
            {t(`voice.noiseModes.${noise}`)}
          </label>
        ))}
      </fieldset>
      <p className="muted small">{t(`voice.noiseHints.${input.noise}`)}</p>
    </>
  );
}

function VideoSettingsFields() {
  const { t } = useTranslation();
  const video = useVoice((s) => s.video);
  const setVideo = useVoice((s) => s.setVideo);
  const screenEnabled = useVoice((s) => s.screenEnabled);
  return (
    <>
      <label>
        {t("voice.cameraQuality")}
        <select
          value={video.camera}
          onChange={(e) => void setVideo({ ...video, camera: e.target.value as CameraQuality })}
        >
          {(["360p", "720p", "1080p"] as CameraQuality[]).map((q) => (
            <option key={q} value={q}>
              {t(`voice.cameraQualities.${q}`)}
            </option>
          ))}
        </select>
      </label>
      <fieldset className="kind-choice">
        <legend>{t("voice.screenQuality")}</legend>
        {(["detail", "smooth", "high"] as ScreenQuality[]).map((screen) => (
          <label key={screen} className="radio">
            <input
              type="radio"
              name="voice-screen-quality"
              checked={video.screen === screen}
              onChange={() => void setVideo({ ...video, screen })}
            />
            {t(`voice.screenQualities.${screen}`)}
          </label>
        ))}
      </fieldset>
      <p className="muted small">
        {t(`voice.screenQualityHints.${video.screen}`)}
        {screenEnabled && ` ${t("voice.screenQualityNextTime")}`}
      </p>
      <label className="check-row">
        <input
          type="checkbox"
          checked={video.dataSaver}
          onChange={(e) => void setVideo({ ...video, dataSaver: e.target.checked })}
        />
        {t("voice.dataSaver")}
      </label>
      <p className="muted small">{t("voice.dataSaverHint")}</p>
    </>
  );
}

/** Devices and input mode; in the voice controls and the account dialog. */
export function VoiceSettingsFields() {
  const { t } = useTranslation();
  const setDevice = useVoice((s) => s.setDevice);
  const [chosen, setChosen] = useState<VoiceDevices>(loadDevices);
  const [devices, setDevices] = useState<Record<string, MediaDeviceInfo[]>>({});

  useEffect(() => {
    let cancelled = false;
    void Promise.all(
      (["audioinput", "audiooutput", "videoinput"] as const).map(
        async (k) => [k, await listDevices(k)] as const,
      ),
    ).then((entries) => !cancelled && setDevices(Object.fromEntries(entries)));
    return () => {
      cancelled = true;
    };
  }, []);

  const change = (kind: keyof VoiceDevices, id: string) => {
    setChosen((c) => ({ ...c, [kind]: id }));
    void setDevice(kind, id);
  };

  return (
    <>
      <DeviceSelect
        kind="audioinput"
        label={t("voice.microphone")}
        devices={devices.audioinput ?? []}
        value={chosen.audioinput}
        onChange={change}
      />
      <DeviceSelect
        kind="audiooutput"
        label={t("voice.speakers")}
        devices={devices.audiooutput ?? []}
        value={chosen.audiooutput}
        onChange={change}
      />
      <DeviceSelect
        kind="videoinput"
        label={t("voice.camera")}
        devices={devices.videoinput ?? []}
        value={chosen.videoinput}
        onChange={change}
      />
      <InputSettingsFields />
      <VideoSettingsFields />
    </>
  );
}

export function VoiceSettings({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  return (
    <Modal title={t("voice.settings")} onClose={onClose}>
      <div className="stack">
        <VoiceSettingsFields />
        <div className="actions">
          <button type="button" onClick={onClose}>
            {t("common.close")}
          </button>
        </div>
      </div>
    </Modal>
  );
}
