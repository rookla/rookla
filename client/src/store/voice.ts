// Voice connection state. The LiveKit SDK itself lives in `./livekit` and
// is loaded on first use; this module only imports its types.

import type { Room, Track } from "livekit-client";
import { create } from "zustand";

import { ApiError, type ApiClient } from "../api/client";
import type { VoiceJoinResponse } from "../api/types";
import { keyOf, serverOf, useChat, type ChannelEntry, type Key } from "./chat";

/** A participant of the room I am connected to, as rendered by the UI. */
export interface VoiceParticipant {
  /** User id on the server hosting the guild. */
  identity: string;
  name: string;
  isLocal: boolean;
  speaking: boolean;
  micEnabled: boolean;
  camera: Track | null;
  screen: Track | null;
}

export type VoiceStatus = "idle" | "connecting" | "connected" | "reconnecting";

/** End-to-end encryption of the current call: off, on, or on but failing for someone. */
export type CallEncryptionState = "none" | "e2ee" | "e2ee_error";

export interface VoiceDevices {
  audioinput?: string;
  audiooutput?: string;
  videoinput?: string;
}

const DEVICES_KEY = "rookla.voice.devices";

export function loadDevices(): VoiceDevices {
  try {
    const raw = localStorage.getItem(DEVICES_KEY);
    return raw ? (JSON.parse(raw) as VoiceDevices) : {};
  } catch {
    return {};
  }
}

function saveDevices(devices: VoiceDevices) {
  try {
    localStorage.setItem(DEVICES_KEY, JSON.stringify(devices));
  } catch {
    // Not important: defaults are used next time.
  }
}

/** How my microphone transmits. */
export type InputMode = "voice" | "ptt";

/**
 * Background noise filtering of my microphone: none, the browser's own
 * filter, or RNNoise on top of it.
 */
export type NoiseSuppression = "off" | "standard" | "strong";

export interface InputSettings {
  mode: InputMode;
  /** `KeyboardEvent.code` of the push-to-talk key. */
  pttKey: string;
  noise: NoiseSuppression;
}

const INPUT_KEY = "rookla.voice.input";
const DEFAULT_INPUT: InputSettings = { mode: "voice", pttKey: "Backquote", noise: "standard" };

export function loadInput(): InputSettings {
  try {
    const raw = localStorage.getItem(INPUT_KEY);
    return raw ? { ...DEFAULT_INPUT, ...(JSON.parse(raw) as Partial<InputSettings>) } : DEFAULT_INPUT;
  } catch {
    return DEFAULT_INPUT;
  }
}

/** Resolution my camera is sent with. */
export type CameraQuality = "360p" | "720p" | "1080p";

/** Screen share preset: sharp text (15 fps), smooth (720p, 30 fps) or both (1080p, 30 fps). */
export type ScreenQuality = "detail" | "smooth" | "high";

export interface VideoSettings {
  camera: CameraQuality;
  screen: ScreenQuality;
  /** Receive other people's cameras in low quality. */
  dataSaver: boolean;
}

const VIDEO_KEY = "rookla.voice.video";
const DEFAULT_VIDEO: VideoSettings = { camera: "720p", screen: "detail", dataSaver: false };

export function loadVideo(): VideoSettings {
  try {
    const raw = localStorage.getItem(VIDEO_KEY);
    return raw ? { ...DEFAULT_VIDEO, ...(JSON.parse(raw) as Partial<VideoSettings>) } : DEFAULT_VIDEO;
  } catch {
    return DEFAULT_VIDEO;
  }
}

/** Per-person playback volume (0–1), keyed by `server|user id`. */
const VOLUMES_KEY = "rookla.voice.volumes";

function loadVolumes(): Record<Key, number> {
  try {
    const raw = localStorage.getItem(VOLUMES_KEY);
    return raw ? (JSON.parse(raw) as Record<Key, number>) : {};
  } catch {
    return {};
  }
}

function saveJson(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Not important: defaults are used next time.
  }
}

/** Keeps the microphone on briefly after the key is released, so the end of a word isn't cut off. */
const PTT_RELEASE_MS = 200;

const loadLiveKit = () => import("./livekit");

interface VoiceState {
  status: VoiceStatus;
  /** Store keys of the channel and guild I am in (or joining). */
  channelKey: Key | null;
  guildKey: Key | null;
  channelName: string | null;
  room: Room | null;
  participants: VoiceParticipant[];
  micEnabled: boolean;
  cameraEnabled: boolean;
  screenEnabled: boolean;
  deafened: boolean;
  canSpeak: boolean;
  canVideo: boolean;
  /** Screen sharing; a server mute takes it away along with the microphone. */
  canShare: boolean;
  /** Last error (an ApiError with a translatable code). */
  error: unknown;
  /** Calls in encrypted channels are end-to-end encrypted (key from the MLS group). */
  encryption: CallEncryptionState;
  input: InputSettings;
  video: VideoSettings;
  /** Push-to-talk: muted by me, so the key does nothing. */
  pttMuted: boolean;
  /** Push-to-talk: the key is held. */
  pttActive: boolean;
  volumes: Record<Key, number>;

  /** Joins a channel; `grant` is a token the server already issued (moves). */
  join: (channel: ChannelEntry, guildKey: Key, api: ApiClient, grant?: VoiceJoinResponse) => Promise<void>;
  leave: () => Promise<void>;
  toggleMic: () => Promise<void>;
  toggleCamera: () => Promise<void>;
  toggleScreen: () => Promise<void>;
  toggleDeafen: () => Promise<void>;
  setDevice: (kind: keyof VoiceDevices, deviceId: string) => Promise<void>;
  setInput: (input: InputSettings) => Promise<void>;
  setVideo: (video: VideoSettings) => Promise<void>;
  /** The audio bitrate (kbps) of my channel changed; null = default. */
  setBitrate: (kbps: number | null) => Promise<void>;
  /** Push-to-talk key pressed or released. */
  setPtt: (active: boolean) => void;
  /** Playback volume (0–1) of a user on the server of my current room. */
  setVolume: (identity: string, volume: number) => void;
  volumeOf: (server: string, identity: string) => number;
  clearError: () => void;
}

const idle = {
  status: "idle" as VoiceStatus,
  channelKey: null,
  guildKey: null,
  channelName: null,
  room: null,
  participants: [],
  micEnabled: false,
  cameraEnabled: false,
  screenEnabled: false,
  canSpeak: false,
  canVideo: false,
  canShare: false,
  pttActive: false,
  encryption: "none" as CallEncryptionState,
};

function voiceError(code: string, err?: unknown): ApiError {
  if (err instanceof ApiError) return err;
  return new ApiError(0, code, err instanceof Error ? err.message : code);
}

/** Increases with every join/leave, so stale async work can bail out. */
let generation = 0;

/** Stops following the MLS epoch of the current encrypted call. */
let stopRekeying: (() => void) | null = null;

/**
 * Sets the call key of the channel's current MLS epoch and switches to
 * each new epoch's key while the call lasts.
 */
async function startCallKeys(
  channel: ChannelEntry,
  provider: import("./livekit").CallKeyProvider,
  isCurrent: () => boolean,
): Promise<void> {
  const [{ callKey, useE2ee }, { fromB64Url }] = await Promise.all([import("./e2ee"), import("../e2ee/files")]);
  let current = -1;
  // One at a time: the key set last is the one used for sending, so an
  // older epoch must not finish after a newer one.
  let applying: Promise<void> = Promise.resolve();
  const apply = () => {
    const next = applying.then(async () => {
      if (!isCurrent()) return;
      const key = await callKey(channel);
      if (!isCurrent() || key.epoch === current) return;
      await provider.setEpochKey(fromB64Url(key.secret), key.epoch);
      current = key.epoch;
    });
    applying = next.catch(() => {});
    return next;
  };
  await apply();
  if (!isCurrent()) return;
  stopRekeying?.();
  stopRekeying = useE2ee.subscribe((s, prev) => {
    const epoch = s.epochs[channel.key];
    if (epoch === undefined || epoch === prev.epochs[channel.key] || epoch === current) return;
    apply().catch((err: unknown) => console.warn("[voice] call re-key failed", err));
  });
}
let pttRelease: ReturnType<typeof setTimeout> | undefined;

export const useVoice = create<VoiceState>((set, get) => {
  /** Re-reads the room into the store after any room event. */
  const refresh = async () => {
    const room = get().room;
    if (!room) return;
    const { snapshot } = await loadLiveKit();
    if (get().room !== room) return;
    const { status, ...rest } = snapshot(room);
    set({ ...rest, ...(status ? { status } : {}) });
    // LiveKit unpublishes a source whose right was taken away (server
    // mute); also end the capture so the browser stops sharing.
    if (rest.screenEnabled && !rest.canShare) {
      await room.localParticipant.setScreenShareEnabled(false).catch(() => {});
    }
  };

  return {
    ...idle,
    deafened: false,
    error: null,

    input: loadInput(),
    video: loadVideo(),
    pttMuted: false,
    volumes: loadVolumes(),

    join: async (channel, guildKey, api, preGrant) => {
      if (get().channelKey === channel.key) return;
      // Both take effect right away: of several joins in a row only the last
      // one goes on.
      const left = get().leave();
      const gen = ++generation;
      set({
        status: "connecting",
        channelKey: channel.key,
        guildKey,
        channelName: channel.name,
        error: null,
      });
      let room: Room | null = null;
      try {
        await left;
        if (gen !== generation) return;
        const [grant, lk] = await Promise.all([preGrant ?? api.joinVoice(channel.id), loadLiveKit()]);
        if (gen !== generation) return;
        const server = serverOf(channel.key);
        // Encrypted channels only get encrypted calls: never fall back to
        // media the voice server could read.
        const encryption = channel.encrypted ? lk.callEncryption() : null;
        if (channel.encrypted && !encryption) throw voiceError("voice_e2ee_unsupported");
        if (encryption) {
          try {
            await startCallKeys(channel, encryption.keyProvider, () => gen === generation);
          } catch (err) {
            encryption.worker.terminate();
            throw voiceError("voice_e2ee_failed", err);
          }
          if (gen !== generation) {
            encryption.worker.terminate();
            return;
          }
        }
        const quality = { video: get().video, bitrate: channel.bitrate ?? null };
        room = lk.createRoom(loadDevices(), get().input.noise, quality, {
          onChange: () => void refresh(),
          noise: () => get().input.noise,
          isDeafened: () => get().deafened,
          dataSaver: () => get().video.dataSaver,
          volumeOf: (identity) => get().volumeOf(server, identity),
          onDisconnected: (removed) => {
            if (get().room !== room) return;
            generation++;
            stopRekeying?.();
            stopRekeying = null;
            set({ ...idle, error: removed ? voiceError("voice_removed") : get().error });
            // Also ends the encryption worker.
            void room?.dispose().catch(() => {});
          },
          onEncryptionError: () => {
            if (get().room === room && get().encryption === "e2ee") set({ encryption: "e2ee_error" });
          },
        }, encryption ?? undefined);
        if (encryption) await room.setE2EEEnabled(true);
        let connected: boolean;
        try {
          connected = await lk.connectRoom(room, grant.url, grant.token);
        } catch (err) {
          throw voiceError("voice_connect_failed", err);
        }
        if (!connected) throw voiceError("voice_media_blocked");
        if (gen !== generation) {
          await room.dispose();
          return;
        }
        set({
          room,
          status: "connected",
          canSpeak: grant.can_speak,
          canVideo: grant.can_video,
          canShare: grant.can_share_screen ?? grant.can_video,
          encryption: encryption ? "e2ee" : "none",
        });
        await refresh();
        // Joining is a user gesture, so audio playback may start now.
        await room.startAudio().catch(() => {});
        if (grant.can_speak && !get().deafened) {
          // Not awaited: the permission prompt may stay open for a while.
          // With push-to-talk the microphone is published muted, so the
          // first key press doesn't wait for the prompt.
          const ptt = get().input.mode === "ptt";
          const r = room;
          void (ptt ? lk.publishMutedMic(r, loadDevices(), get().input.noise) : r.localParticipant.setMicrophoneEnabled(true))
            .catch((err: unknown) => set({ error: voiceError("voice_mic_denied", err) }))
            // Deafened while the prompt was open.
            .then(() => (get().room === r && get().deafened ? r.localParticipant.setMicrophoneEnabled(false) : undefined))
            .catch(() => {})
            .then(refresh);
        }
      } catch (err) {
        if (gen !== generation) {
          // Left while connecting; also ends the encryption worker.
          await room?.dispose().catch(() => {});
          return;
        }
        stopRekeying?.();
        stopRekeying = null;
        await room?.dispose().catch(() => {});
        set({ ...idle, error: voiceError("voice_connect_failed", err) });
      }
    },

    leave: async () => {
      const room = get().room;
      generation++;
      stopRekeying?.();
      stopRekeying = null;
      clearTimeout(pttRelease);
      set({ ...idle });
      if (room) {
        (await loadLiveKit()).clearAudio(room);
        await room.dispose().catch(() => {});
      }
    },

    toggleMic: async () => {
      const { room, micEnabled, deafened, input, pttMuted } = get();
      if (input.mode === "ptt") {
        // The button mutes push-to-talk; unmuting also undeafens.
        const next = !(pttMuted || deafened);
        set({ pttMuted: next });
        if (next) get().setPtt(false);
        if (!next && deafened && room) {
          (await loadLiveKit()).applyDeafen(room, false);
          set({ deafened: false });
        }
        if (!room) return;
        await refresh();
        return;
      }
      if (!room) return;
      try {
        await room.localParticipant.setMicrophoneEnabled(!micEnabled);
        // Unmuting also undeafens, like in other voice apps.
        if (!micEnabled && deafened) {
          (await loadLiveKit()).applyDeafen(room, false);
          set({ deafened: false });
        }
      } catch (err) {
        set({ error: voiceError("voice_mic_denied", err) });
      }
      await refresh();
    },

    toggleCamera: async () => {
      const { room, cameraEnabled } = get();
      if (!room) return;
      try {
        await room.localParticipant.setCameraEnabled(!cameraEnabled);
      } catch (err) {
        set({ error: voiceError("voice_camera_denied", err) });
      }
      await refresh();
    },

    toggleScreen: async () => {
      const { room, screenEnabled } = get();
      if (!room) return;
      try {
        const { capture, publish } = (await loadLiveKit()).screenShareOptions(get().video.screen, get().canSpeak);
        await room.localParticipant.setScreenShareEnabled(!screenEnabled, capture, publish);
      } catch (err) {
        // Cancelling the picker is not an error worth showing.
        if (!(err instanceof Error && err.name === "NotAllowedError")) {
          set({ error: voiceError("voice_screen_failed", err) });
        }
      }
      await refresh();
    },

    toggleDeafen: async () => {
      const { room, deafened } = get();
      const next = !deafened;
      set({ deafened: next });
      if (!room) return;
      (await loadLiveKit()).applyDeafen(room, next);
      if (next && room.localParticipant.isMicrophoneEnabled) {
        await room.localParticipant.setMicrophoneEnabled(false).catch(() => {});
      }
      await refresh();
    },

    setDevice: async (kind, deviceId) => {
      saveDevices({ ...loadDevices(), [kind]: deviceId });
      const room = get().room;
      if (room) await room.switchActiveDevice(kind, deviceId).catch(() => {});
    },

    setInput: async (input) => {
      const before = get().input;
      saveJson(INPUT_KEY, input);
      set({ input });
      const { room } = get();
      if (before.mode !== input.mode || before.pttKey !== input.pttKey) {
        // The release of the old key isn't noticed any more: stop now.
        const talking = get().pttActive;
        clearTimeout(pttRelease);
        set({ pttActive: false });
        if (room && talking) {
          await room.localParticipant.setMicrophoneEnabled(false).catch(() => {});
          await refresh();
        }
      }
      if (room && before.noise !== input.noise) {
        await (await loadLiveKit()).applyNoise(room, loadDevices(), input.noise);
      }
      if (!room || before.mode === input.mode) return;
      const { deafened, canSpeak } = get();
      if (input.mode === "ptt") {
        // Talking stops until the key is pressed; an explicit mute carries over.
        set({ pttMuted: !room.localParticipant.isMicrophoneEnabled && !deafened });
        await room.localParticipant.setMicrophoneEnabled(false).catch(() => {});
      } else if (canSpeak && !get().pttMuted && !deafened) {
        await room.localParticipant
          .setMicrophoneEnabled(true)
          .catch((err: unknown) => set({ error: voiceError("voice_mic_denied", err) }));
      }
      await refresh();
    },

    setVideo: async (video) => {
      const before = get().video;
      saveJson(VIDEO_KEY, video);
      set({ video });
      const room = get().room;
      if (!room) return;
      const lk = await loadLiveKit();
      if (before.dataSaver !== video.dataSaver) lk.applyDataSaver(room, video.dataSaver);
      if (before.camera !== video.camera) {
        await lk
          .applyCameraQuality(room, loadDevices(), video.camera)
          .catch((err: unknown) => set({ error: voiceError("voice_camera_denied", err) }));
        await refresh();
      }
      // A running screen share keeps its preset: sharing again would open the picker.
    },

    setBitrate: async (kbps) => {
      const room = get().room;
      if (room) await (await loadLiveKit()).applyBitrate(room, kbps);
    },

    setPtt: (active) => {
      const { room, input, pttMuted, deafened, canSpeak, pttActive } = get();
      if (input.mode !== "ptt") return;
      const on = active && !pttMuted && !deafened && canSpeak && !!room;
      clearTimeout(pttRelease);
      if (on === pttActive) return;
      const apply = () => {
        set({ pttActive: on });
        const r = get().room;
        if (!r) return;
        void r.localParticipant
          .setMicrophoneEnabled(on)
          .catch((err: unknown) => on && set({ error: voiceError("voice_mic_denied", err) }))
          .then(refresh);
      };
      if (on) apply();
      else pttRelease = setTimeout(apply, PTT_RELEASE_MS);
    },

    setVolume: (identity, volume) => {
      const { channelKey, room } = get();
      if (!channelKey) return;
      const key = `${serverOf(channelKey)}|${identity}`;
      const volumes = { ...get().volumes };
      const v = Math.min(1, Math.max(0, volume));
      if (v === 1) delete volumes[key];
      else volumes[key] = v;
      saveJson(VOLUMES_KEY, volumes);
      set({ volumes });
      const p = room?.remoteParticipants.get(identity);
      if (p) void loadLiveKit().then((lk) => lk.applyVolume(p, v));
    },

    volumeOf: (server, identity) => get().volumes[`${server}|${identity}`] ?? 1,

    clearError: () => set({ error: null }),
  };
});

/** Lists media devices of a kind (labels need a granted permission). */
export async function listDevices(kind: MediaDeviceKind): Promise<MediaDeviceInfo[]> {
  return (await loadLiveKit()).listDevices(kind);
}

/**
 * `VOICE_MOVE`: a moderator moved me to another voice channel. Follows if
 * I'm still in the channel I was moved from, with the token from the event.
 */
export function followVoiceMove(
  api: ApiClient,
  server: string,
  move: { guild_id: string; from_channel_id: string; channel_id: string; voice: VoiceJoinResponse },
): void {
  const voice = useVoice.getState();
  if (voice.channelKey !== keyOf(server, move.from_channel_id)) return;
  const guildKey = keyOf(server, move.guild_id);
  const channel = useChat.getState().guilds[guildKey]?.channels.find((c) => c.id === move.channel_id);
  if (!channel) return;
  void voice.join(channel, guildKey, api, move.voice);
}
