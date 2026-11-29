// LiveKit runtime code. Loaded on demand (dynamic import) the first time
// someone joins voice or opens the device settings, so the SDK is not part
// of the main bundle.

import {
  ConnectionState,
  DisconnectReason,
  Room,
  RoomEvent,
  Track,
  type LocalParticipant,
  type Participant,
  type RemoteTrack,
  type RemoteTrackPublication,
} from "livekit-client";

import type { VoiceDevices, VoiceParticipant, VoiceStatus } from "./voice";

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

export function clearAudio() {
  document.getElementById("voice-audio")?.replaceChildren();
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

/** Creates a room with the saved devices and wires its events. */
export function createRoom(devices: VoiceDevices, handlers: RoomHandlers): Room {
  const room = new Room({
    adaptiveStream: true,
    dynacast: true,
    audioCaptureDefaults: {
      deviceId: devices.audioinput,
      echoCancellation: true,
      noiseSuppression: true,
      autoGainControl: true,
    },
    videoCaptureDefaults: { deviceId: devices.videoinput },
    audioOutput: { deviceId: devices.audiooutput },
  });
  room
    .on(RoomEvent.TrackSubscribed, (track: RemoteTrack, pub: RemoteTrackPublication) => {
      if (track.kind === Track.Kind.Audio) {
        audioSink().appendChild(track.attach());
        if (handlers.isDeafened()) pub.setEnabled(false);
      }
      handlers.onChange();
    })
    .on(RoomEvent.TrackUnsubscribed, (track: RemoteTrack) => {
      track.detach().forEach((el) => el.remove());
      handlers.onChange();
    })
    .on(RoomEvent.Disconnected, (reason?: DisconnectReason) => {
      clearAudio();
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
  ]) {
    room.on(ev, handlers.onChange);
  }
  return room;
}

export async function listDevices(kind: MediaDeviceKind): Promise<MediaDeviceInfo[]> {
  return Room.getLocalDevices(kind, false).catch(() => []);
}
