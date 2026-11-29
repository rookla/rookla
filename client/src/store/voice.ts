// Voice connection state. The LiveKit SDK itself lives in `./livekit` and
// is loaded on first use; this module only imports its types.

import type { Room, Track } from "livekit-client";
import { create } from "zustand";

import { ApiError, type ApiClient } from "../api/client";
import type { ChannelEntry, Key } from "./chat";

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

export interface VoiceDevices {
  audioinput?: string;
  audiooutput?: string;
  videoinput?: string;
}

const DEVICES_KEY = "opencom.voice.devices";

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
  /** Last error (an ApiError with a translatable code). */
  error: unknown;

  join: (channel: ChannelEntry, guildKey: Key, api: ApiClient) => Promise<void>;
  leave: () => Promise<void>;
  toggleMic: () => Promise<void>;
  toggleCamera: () => Promise<void>;
  toggleScreen: () => Promise<void>;
  toggleDeafen: () => Promise<void>;
  setDevice: (kind: keyof VoiceDevices, deviceId: string) => Promise<void>;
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
};

function voiceError(code: string, err?: unknown): ApiError {
  if (err instanceof ApiError) return err;
  return new ApiError(0, code, err instanceof Error ? err.message : code);
}

/** Increases with every join/leave, so stale async work can bail out. */
let generation = 0;

export const useVoice = create<VoiceState>((set, get) => {
  /** Re-reads the room into the store after any room event. */
  const refresh = async () => {
    const room = get().room;
    if (!room) return;
    const { snapshot } = await loadLiveKit();
    if (get().room !== room) return;
    const { status, ...rest } = snapshot(room);
    set({ ...rest, ...(status ? { status } : {}) });
  };

  return {
    ...idle,
    deafened: false,
    error: null,

    join: async (channel, guildKey, api) => {
      if (get().channelKey === channel.key) return;
      await get().leave();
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
        const [grant, lk] = await Promise.all([api.joinVoice(channel.id), loadLiveKit()]);
        if (gen !== generation) return;
        room = lk.createRoom(loadDevices(), {
          onChange: () => void refresh(),
          isDeafened: () => get().deafened,
          onDisconnected: (removed) => {
            if (get().room !== room) return;
            generation++;
            set({ ...idle, error: removed ? voiceError("voice_removed") : get().error });
          },
        });
        try {
          await room.connect(grant.url, grant.token);
        } catch (err) {
          throw voiceError("voice_connect_failed", err);
        }
        if (gen !== generation) {
          await room.disconnect();
          return;
        }
        set({ room, status: "connected", canSpeak: grant.can_speak, canVideo: grant.can_video });
        await refresh();
        // Joining is a user gesture, so audio playback may start now.
        await room.startAudio().catch(() => {});
        if (grant.can_speak && !get().deafened) {
          // Not awaited: the permission prompt may stay open for a while.
          void room.localParticipant
            .setMicrophoneEnabled(true)
            .catch((err: unknown) => set({ error: voiceError("voice_mic_denied", err) }))
            .then(refresh);
        }
      } catch (err) {
        if (gen !== generation) return;
        await room?.disconnect().catch(() => {});
        set({ ...idle, error: voiceError("voice_connect_failed", err) });
      }
    },

    leave: async () => {
      const room = get().room;
      generation++;
      set({ ...idle });
      if (room) {
        (await loadLiveKit()).clearAudio();
        await room.disconnect().catch(() => {});
      }
    },

    toggleMic: async () => {
      const { room, micEnabled, deafened } = get();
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
        await room.localParticipant.setScreenShareEnabled(!screenEnabled, { audio: true });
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

    clearError: () => set({ error: null }),
  };
});

/** Lists media devices of a kind (labels need a granted permission). */
export async function listDevices(kind: MediaDeviceKind): Promise<MediaDeviceInfo[]> {
  return (await loadLiveKit()).listDevices(kind);
}
