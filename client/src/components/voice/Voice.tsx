import { useEffect, useRef, useState, type ReactNode } from "react";
import { useShallow } from "zustand/react/shallow";
import { useTranslation } from "react-i18next";
import type { Track } from "livekit-client";

import { hasPermission, Permission, type VoiceState } from "../../api/types";
import type { ApiClient } from "../../api/client";
import { channelPrefs, serverOf, useChat, type ChannelEntry, type GuildEntry, type Key } from "../../store/chat";
import { notifyCall } from "../../store/notifications";
import { usePresence } from "../../store/presence";
import { useApiFor, useSession } from "../../store/session";
import { listDevices, loadDevices, useVoice, type VoiceDevices, type VoiceParticipant } from "../../store/voice";
import { Avatar, errorText, Modal } from "../common";
import { alertDialog } from "../dialogs";
import { useMenu } from "../Menu";
import { dmTitle } from "../Sidebar";
import { useRing } from "../../ringtone";
import { Icon } from "./icons";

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

  useEffect(() => () => void useVoice.getState().leave(), []);

  useSelfStateSync();

  useEffect(() => {
    if (!error) return;
    useVoice.getState().clearError();
    void alertDialog(t("voice.title"), errorText(t, error));
  }, [error, t]);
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
            self_mute: !s.micEnabled,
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

// ---------------------------------------------------------------- sidebar

/** Voice channels with the people in them. */
export function VoiceChannelList({
  guild,
  channels,
  renderGear,
}: {
  guild: GuildEntry;
  channels: ChannelEntry[];
  renderGear: (c: ChannelEntry) => ReactNode;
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

  return (
    <ul className="channel-list">
      {channels.map((c) => {
        const present = (guild.voice_states ?? []).filter((v) => v.channel_id === c.id);
        return (
          <li key={c.key} className="channel-voice">
            <div className="channel-item">
              <button
                type="button"
                className={c.key === selected ? "active" : ""}
                onClick={() => {
                  select(guild.key, c.key);
                  if (myChannel !== c.key && canConnect(c, guild)) void join(c);
                }}
                title={t("voice.joinChannel", { name: c.name })}
              >
                <span className="hash">
                  <Icon name="speaker" size={16} />
                </span>
                {c.name}
              </button>
              {renderGear(c)}
            </div>
            {present.length > 0 && (
              <ul className="voice-members">
                {present.map((v) => (
                  <li
                    key={v.user.id}
                    className={myChannel === c.key && speaking.has(v.user.id) ? "speaking" : ""}
                  >
                    <Avatar name={v.user.display_name} user={v.user} size={20} />
                    <span className="voice-member-name">{v.user.display_name}</span>
                    <VoiceFlags state={v} />
                  </li>
                ))}
              </ul>
            )}
          </li>
        );
      })}
    </ul>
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
        v.micEnabled ? t("voice.mute") : t("voice.unmute"),
        v.micEnabled ? "mic" : "micOff",
        () => void run(v.toggleMic),
        { on: !v.micEnabled, disabled: !v.canSpeak },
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
          { on: v.screenEnabled, disabled: !v.canVideo || !navigator.mediaDevices?.getDisplayMedia },
        )}
      {button(t("voice.settings"), "settings", () => setSettings(true))}
      {button(t("voice.leave"), "hangup", () => void v.leave(), { danger: true })}
      {settings && <VoiceSettings onClose={() => setSettings(false)} />}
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
        <span className={`voice-status status-${status}`}>{t(`voice.status.${status}`)}</span>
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
  const api = useApiFor(channel.server);
  const menu = useMenu();
  const canMute = !!guild && hasPermission(guild.my_permissions, Permission.MUTE_MEMBERS);
  const canMove =
    !!guild && hasPermission(channel.my_permissions ?? guild.my_permissions, Permission.MOVE_MEMBERS);
  const track = screen ? participant.screen : participant.camera;
  const name = state?.user.display_name ?? participant.name;

  async function act(fn: () => Promise<void>) {
    menu.close(false);
    try {
      await fn();
    } catch (err) {
      await alertDialog(t("common.error"), errorText(t, err));
    }
  }

  return (
    <div className={`voice-tile${participant.speaking && !screen ? " speaking" : ""}${screen ? " screen" : ""}`}>
      {track ? (
        <VideoTrack track={track} mirror={participant.isLocal && !screen} />
      ) : (
        <Avatar name={name} size={72} />
      )}
      <div className="voice-tile-label">
        {!screen && !participant.micEnabled && <Icon name="micOff" size={14} />}
        <span>{screen ? t("voice.screenOf", { name }) : name}</span>
        {state?.server_muted && <span className="badge">{t("voice.serverMuted")}</span>}
      </div>
      {!participant.isLocal && !screen && (canMute || canMove) && (
        <>
          <button
            type="button"
            className="icon-button voice-tile-menu"
            {...menu.triggerProps}
            aria-label={t("voice.moderate", { name })}
          >
            ⋯
          </button>
          {menu.open && (
            <div className="menu voice-menu" {...menu.menuProps}>
              {canMute && (
                <button
                  type="button"
                  role="menuitem"
                  onClick={() =>
                    void act(() => api.setServerMute(guild!.id, participant.identity, !state?.server_muted))
                  }
                >
                  {state?.server_muted ? t("voice.serverUnmute") : t("voice.serverMute")}
                </button>
              )}
              {canMove && (
                <button
                  type="button"
                  role="menuitem"
                  className="danger"
                  onClick={() => void act(() => api.disconnectVoice(channel.id, participant.identity))}
                >
                  {t("voice.disconnect")}
                </button>
              )}
            </div>
          )}
        </>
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
  const byId = new Map(present.map((v) => [v.user.id, v]));

  return (
    <main className="chat voice-view">
      <header className="chat-header">
        <h2>
          <Icon name="speaker" /> {channel.name}
        </h2>
        {channel.topic && <span className="muted">{channel.topic}</span>}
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
                <li key={v.user.id}>
                  <Avatar name={v.user.display_name} user={v.user} size={48} />
                  <span>{v.user.display_name}</span>
                </li>
              ))}
            </ul>
          ) : (
            <p className="muted">{t("voice.empty")}</p>
          )}
          <button type="button" disabled={!allowed || (here && voice.status === "connecting")} onClick={() => void join(channel)}>
            {here && voice.status === "connecting" ? t("voice.status.connecting") : t("voice.join")}
          </button>
          {!allowed && <p className="muted small">{t("voice.noConnect")}</p>}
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
        out.push(JSON.stringify([key, first.user.display_name, first.joined_at, channelPrefs(s, key).muted]));
      }
      return out;
    }),
  );
  return ids.map((id) => {
    const [key, caller, since, muted] = JSON.parse(id) as [Key, string, string, boolean];
    return { key, caller, since, muted };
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
  const open = useChat((s) => s.selection.channelId);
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
          label={t("voice.incomingCall", { name: r.caller })}
        />
      ))}
    </div>
  );
}

function IncomingCall({ channelKey, caller, label }: { channelKey: Key; caller: string; label: string }) {
  const { t } = useTranslation();
  const channel = useChat((s) => s.dms[channelKey]);
  const api = useApiFor(serverOf(channelKey));
  return (
    <div className="incoming-call">
      <Avatar name={caller} size={32} />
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

export function VoiceSettings({ onClose }: { onClose: () => void }) {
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
    <Modal title={t("voice.settings")} onClose={onClose}>
      <div className="stack">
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
        <div className="actions">
          <button type="button" onClick={onClose}>
            {t("common.close")}
          </button>
        </div>
      </div>
    </Modal>
  );
}
