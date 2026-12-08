// LiveKit runtime code. Loaded on demand (dynamic import) the first time
// someone joins voice or opens the device settings, so the SDK is not part
// of the main bundle.

import {
  ConnectionState,
  createKeyMaterialFromBuffer,
  createLocalAudioTrack,
  DisconnectReason,
  ExternalE2EEKeyProvider,
  isE2EESupported,
  LocalAudioTrack,
  Room,
  RoomEvent,
  Track,
  type LocalParticipant,
  type LocalTrackPublication,
  type Participant,
  type RemoteParticipant,
  type RemoteTrack,
  type RemoteTrackPublication,
} from "livekit-client";

import type { NoiseSuppression, VoiceDevices, VoiceParticipant, VoiceStatus } from "./voice";

/** What the store needs to know after any room event. */
export interface RoomSnapshot {
  participants: VoiceParticipant[];
  micEnabled: boolean;
  cameraEnabled: boolean;
  screenEnabled: boolean;
  canSpeak: boolean;
  canVideo: boolean;
  status: VoiceStatus | null;
}

export interface RoomHandlers {
  onChange: () => void;
  /** The room closed; `removed` if the server kicked us or deleted it. */
  onDisconnected: (removed: boolean) => void;
  isDeafened: () => boolean;
  /** Playback volume (0–1) chosen for a remote participant. */
  volumeOf: (identity: string) => number;
  /** The currently chosen noise filter. */
  noise: () => NoiseSuppression;
  /** Media of an encrypted call couldn't be encrypted or decrypted. */
  onEncryptionError?: () => void;
}

/**
 * Keys of an end-to-end encrypted call. Every participant derives the key
 * of an MLS epoch from the channel's group (`e2ee.callKey`); the epoch
 * picks the slot in LiveKit's keyring, which travels with every frame, so
 * receivers find the right key while senders switch to a new epoch.
 */
const KEYRING_SIZE = 16;

export class CallKeyProvider extends ExternalE2EEKeyProvider {
  constructor() {
    super({ keyringSize: KEYRING_SIZE });
  }

  /** Adds the key of an MLS epoch and sends with it from now on. */
  async setEpochKey(secret: Uint8Array, epoch: number): Promise<void> {
    const material = await createKeyMaterialFromBuffer(secret.slice().buffer);
    this.onSetEncryptionKey(material, undefined, epoch % KEYRING_SIZE);
  }
}

export interface CallEncryption {
  keyProvider: CallKeyProvider;
  worker: Worker;
}

/** Sets up end-to-end encryption for a call, or `null` if the browser can't. */
export function callEncryption(): CallEncryption | null {
  if (!isE2EESupported()) return null;
  return {
    keyProvider: new CallKeyProvider(),
    worker: new Worker(new URL("livekit-client/e2ee-worker", import.meta.url), { type: "module" }),
  };
}

/** Hidden container for the <audio> elements of remote participants. */
function audioSink(): HTMLElement {
  let el = document.getElementById("voice-audio");
  if (!el) {
    el = document.createElement("div");
    el.id = "voice-audio";
    el.hidden = true;
    document.body.appendChild(el);
  }
  return el;
}

/**
 * Each room keeps its audio elements in its own container, so a late
 * disconnect of an earlier room can't silence the current one.
 */
const roomAudio = new WeakMap<Room, HTMLElement>();

function roomSink(room: Room): HTMLElement {
  let el = roomAudio.get(room);
  if (!el) {
    el = document.createElement("div");
    roomAudio.set(room, el);
  }
  if (!el.isConnected) audioSink().appendChild(el);
  return el;
}

/** Removes the audio elements of one room. */
export function clearAudio(room: Room) {
  roomAudio.get(room)?.remove();
  roomAudio.delete(room);
}

function trackOf(p: Participant, source: Track.Source): Track | null {
  const pub = p.getTrackPublication(source);
  return pub && !pub.isMuted && pub.track ? pub.track : null;
}

function describe(p: Participant, isLocal: boolean): VoiceParticipant {
  return {
    identity: p.identity,
    name: p.name || p.identity,
    isLocal,
    speaking: p.isSpeaking,
    micEnabled: p.isMicrophoneEnabled,
    camera: trackOf(p, Track.Source.Camera),
    screen: trackOf(p, Track.Source.ScreenShare),
  };
}

function canPublish(local: LocalParticipant, source: Track.Source): boolean {
  const perms = local.permissions;
  if (!perms) return true;
  if (!perms.canPublish) return false;
  const sources = perms.canPublishSources ?? [];
  // An empty list means every source is allowed.
  if (sources.length === 0) return true;
  // Protocol TrackSource values: CAMERA = 1, MICROPHONE = 2, SCREEN_SHARE = 3.
  const wanted: Record<string, number> = {
    [Track.Source.Microphone]: 2,
    [Track.Source.Camera]: 1,
    [Track.Source.ScreenShare]: 3,
  };
  return (sources as number[]).includes(wanted[source] ?? -1);
}

export function snapshot(room: Room): RoomSnapshot {
  const local = room.localParticipant;
  const reconnecting =
    room.state === ConnectionState.Reconnecting || room.state === ConnectionState.SignalReconnecting;
  return {
    participants: [
      describe(local, true),
      ...[...room.remoteParticipants.values()].map((p) => describe(p, false)),
    ],
    micEnabled: local.isMicrophoneEnabled,
    cameraEnabled: local.isCameraEnabled,
    screenEnabled: local.isScreenShareEnabled,
    canSpeak: canPublish(local, Track.Source.Microphone),
    canVideo: canPublish(local, Track.Source.Camera),
    status: reconnecting ? "reconnecting" : room.state === ConnectionState.Connected ? "connected" : null,
  };
}

export function applyDeafen(room: Room, deafened: boolean) {
  for (const p of room.remoteParticipants.values()) {
    for (const pub of p.audioTrackPublications.values()) pub.setEnabled(!deafened);
  }
}

export function applyVolume(p: RemoteParticipant, volume: number) {
  p.setVolume(volume, Track.Source.Microphone);
  p.setVolume(volume, Track.Source.ScreenShareAudio);
}

/**
 * Microphone constraints. The browser's noise filter stays on for
 * "strong" too: RNNoise runs on top of it, and if RNNoise can't start the
 * call still has the standard filter.
 */
function capture(noise: NoiseSuppression) {
  return { echoCancellation: true, noiseSuppression: noise !== "off", autoGainControl: true };
}

/** Load the RNNoise code only when someone turns it on. */
const loadRnnoise = () => import("./noiseSuppression");

/** Adds or removes RNNoise on a microphone track. */
async function setStrongFilter(track: LocalAudioTrack, on: boolean): Promise<void> {
  const { RNNOISE_NAME, rnnoiseProcessor } = await loadRnnoise();
  const active = track.getProcessor()?.name === RNNOISE_NAME;
  try {
    if (on && !active) await track.setProcessor(rnnoiseProcessor());
    else if (!on && active) await track.stopProcessor();
  } catch (err) {
    console.warn("noise suppression unavailable", err);
  }
}

function micTrack(room: Room): LocalAudioTrack | null {
  const track = room.localParticipant.getTrackPublication(Track.Source.Microphone)?.track;
  return track instanceof LocalAudioTrack ? track : null;
}

/** Switches the noise filter of a running call. */
export async function applyNoise(room: Room, devices: VoiceDevices, noise: NoiseSuppression): Promise<void> {
  const constraints = capture(noise);
  // Future microphone tracks of this room.
  Object.assign((room.options.audioCaptureDefaults ??= {}), constraints);
  const track = micTrack(room);
  if (!track) return;
  if (track.mediaStreamTrack.getSettings().noiseSuppression !== constraints.noiseSuppression) {
    // Browsers only apply this when the microphone is opened again.
    const deviceId = devices.audioinput || track.mediaStreamTrack.getSettings().deviceId;
    await track.restartTrack({ ...constraints, deviceId }).catch((err: unknown) => console.warn("restarting microphone failed", err));
  }
  await setStrongFilter(track, noise === "strong");
}

/**
 * Push-to-talk: publishes the microphone muted, so later key presses only
 * unmute it (no permission prompt or negotiation while talking).
 */
export async function publishMutedMic(room: Room, devices: VoiceDevices, noise: NoiseSuppression): Promise<void> {
  const track = await createLocalAudioTrack({ ...capture(noise), deviceId: devices.audioinput });
  await track.mute();
  await room.localParticipant.publishTrack(track, { source: Track.Source.Microphone });
}

/**
 * Creates a room with the saved devices and wires its events. With
 * `encryption`, media is end-to-end encrypted once a key is set and
 * `room.setE2EEEnabled(true)` was called.
 */
export function createRoom(
  devices: VoiceDevices,
  noise: NoiseSuppression,
  handlers: RoomHandlers,
  encryption?: CallEncryption,
): Room {
  const room = new Room({
    adaptiveStream: true,
    dynacast: true,
    audioCaptureDefaults: { ...capture(noise), deviceId: devices.audioinput },
    videoCaptureDefaults: { deviceId: devices.videoinput },
    audioOutput: { deviceId: devices.audiooutput },
    ...(encryption ? { encryption } : {}),
  });
  room
    .on(RoomEvent.ParticipantConnected, (p: RemoteParticipant) => {
      applyVolume(p, handlers.volumeOf(p.identity));
    })
    .on(RoomEvent.TrackSubscribed, (track: RemoteTrack, pub: RemoteTrackPublication, p: RemoteParticipant) => {
      if (track.kind === Track.Kind.Audio) {
        applyVolume(p, handlers.volumeOf(p.identity));
        roomSink(room).appendChild(track.attach());
        if (handlers.isDeafened()) pub.setEnabled(false);
      }
      handlers.onChange();
    })
    .on(RoomEvent.LocalTrackPublished, (pub: LocalTrackPublication) => {
      // Every new microphone track (first publish, republish after a
      // reconnect) gets the strong filter if it is chosen.
      if (pub.source === Track.Source.Microphone && pub.track instanceof LocalAudioTrack && handlers.noise() === "strong") {
        void setStrongFilter(pub.track, true);
      }
    })
    .on(RoomEvent.TrackUnsubscribed, (track: RemoteTrack) => {
      track.detach().forEach((el) => el.remove());
      handlers.onChange();
    })
    .on(RoomEvent.EncryptionError, (err: Error) => {
      console.warn("[voice] encryption error", err);
      handlers.onEncryptionError?.();
    })
    .on(RoomEvent.Disconnected, (reason?: DisconnectReason) => {
      clearAudio(room);
      handlers.onDisconnected(
        reason === DisconnectReason.PARTICIPANT_REMOVED || reason === DisconnectReason.ROOM_DELETED,
      );
    });
  for (const ev of [
    RoomEvent.ParticipantConnected,
    RoomEvent.ParticipantDisconnected,
    RoomEvent.TrackMuted,
    RoomEvent.TrackUnmuted,
    RoomEvent.TrackPublished,
    RoomEvent.TrackUnpublished,
    RoomEvent.LocalTrackPublished,
    RoomEvent.LocalTrackUnpublished,
    RoomEvent.ActiveSpeakersChanged,
    RoomEvent.ParticipantPermissionsChanged,
    RoomEvent.ParticipantNameChanged,
    RoomEvent.ConnectionStateChanged,
    RoomEvent.ParticipantEncryptionStatusChanged,
  ]) {
    room.on(ev, handlers.onChange);
  }
  return room;
}

/**
 * Connects the room. Resolves `true`, or `false` when the signal connection
 * came up but the media connection didn't: then the voice server's media
 * ports are blocked, typically by a VPN, proxy or firewall. Other
 * failures (voice server unreachable, rejected token) throw.
 */
export async function connectRoom(room: Room, url: string, token: string): Promise<boolean> {
  let signaled = false;
  const onSignal = () => {
    signaled = true;
  };
  room.once(RoomEvent.SignalConnected, onSignal);
  try {
    await room.connect(url, token);
    return true;
  } catch (err) {
    if (signaled) {
      console.warn("[voice] media connection failed", err);
      return false;
    }
    throw err;
  } finally {
    room.off(RoomEvent.SignalConnected, onSignal);
  }
}

export async function listDevices(kind: MediaDeviceKind): Promise<MediaDeviceInfo[]> {
  return Room.getLocalDevices(kind, false).catch(() => []);
}
