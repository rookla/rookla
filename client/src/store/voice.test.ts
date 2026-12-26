import { describe, expect, it, vi } from "vitest";

import type { ApiClient } from "../api/client";
import type { ChannelEntry, GuildEntry } from "./chat";
import { useChat } from "./chat";
import { useE2ee } from "./e2ee";
import { followVoiceMove, useVoice } from "./voice";

const grant = { url: "wss://lk", token: "t", can_speak: true, can_video: true };

const lk = vi.hoisted(() => ({
  callEncryption: vi.fn(),
  createRoom: vi.fn(),
  connectRoom: vi.fn((room: { connect: (url: string, token: string) => Promise<void> }, url: string, token: string) =>
    room.connect(url, token).then(() => true),
  ),
  clearAudio: vi.fn(),
  applyNoise: vi.fn(() => Promise.resolve()),
  snapshot: vi.fn(() => ({
    participants: [],
    micEnabled: false,
    cameraEnabled: false,
    screenEnabled: false,
    canSpeak: false,
    canVideo: false,
    canShare: false,
    status: "connected",
  })),
}));
vi.mock("./livekit", () => lk);

const e2ee = vi.hoisted(() => ({ callKey: vi.fn() }));
vi.mock("./e2ee", async () => {
  const { create } = await import("zustand");
  return { callKey: e2ee.callKey, useE2ee: create(() => ({ epochs: {} as Record<string, number> })) };
});

function fakeRoom() {
  return {
    connect: vi.fn(() => Promise.resolve()),
    setE2EEEnabled: vi.fn(() => Promise.resolve()),
    startAudio: vi.fn(() => Promise.resolve()),
    dispose: vi.fn(() => Promise.resolve()),
  };
}

const dm = { key: "a|50", server: "a", id: "50", kind: "dm", name: "", encrypted: true } as unknown as ChannelEntry;
const listener = { can_speak: false, can_video: false, url: "wss://lk", token: "t" };
const secret = "A".repeat(43);
/** The store's own join (a test below replaces it with a mock). */
const join = useVoice.getState().join;

describe("voice", () => {
  it("keeps per-person volumes per server, clamped to 0–1", () => {
    useVoice.setState({ channelKey: "a|10" });
    const v = useVoice.getState();
    v.setVolume("7", 0.5);
    expect(useVoice.getState().volumeOf("a", "7")).toBe(0.5);
    expect(useVoice.getState().volumeOf("b", "7")).toBe(1);
    v.setVolume("7", 3);
    expect(useVoice.getState().volumes["a|7"]).toBeUndefined();
    v.setVolume("7", -1);
    expect(useVoice.getState().volumeOf("a", "7")).toBe(0);
    useVoice.setState({ channelKey: null });
  });

  it("push-to-talk does nothing in voice activity mode or while muted", () => {
    useVoice.setState({ input: { mode: "voice", pttKey: "KeyT", noise: "standard" }, canSpeak: true });
    useVoice.getState().setPtt(true);
    expect(useVoice.getState().pttActive).toBe(false);
    useVoice.setState({ input: { mode: "ptt", pttKey: "KeyT", noise: "standard" }, pttMuted: true });
    useVoice.getState().setPtt(true);
    expect(useVoice.getState().pttActive).toBe(false);
  });

  it("follows a move only from the channel I'm in", () => {
    const join = vi.fn(() => Promise.resolve());
    const target = { id: "21", key: "a|21", kind: "voice", name: "stage" };
    useChat.setState({
      guilds: { "a|1": { key: "a|1", channels: [target] } as unknown as GuildEntry },
    });
    useVoice.setState({ channelKey: "a|20", join });
    const api = {} as ApiClient;
    const move = { guild_id: "1", from_channel_id: "99", channel_id: "21", voice: grant };
    followVoiceMove(api, "a", move);
    expect(join).not.toHaveBeenCalled();
    followVoiceMove(api, "a", { ...move, from_channel_id: "20" });
    expect(join).toHaveBeenCalledWith(target, "a|1", api, grant);
  });

  it("never joins an encrypted call without encryption", async () => {
    lk.callEncryption.mockReturnValue(null);
    lk.createRoom.mockClear();
    const api = { joinVoice: vi.fn(() => Promise.resolve(listener)) } as unknown as ApiClient;
    await join(dm, "@me", api);
    expect(lk.createRoom).not.toHaveBeenCalled();
    expect((useVoice.getState().error as { code: string }).code).toBe("voice_e2ee_unsupported");
    expect(useVoice.getState().status).toBe("idle");
  });

  it("encrypts calls in encrypted channels and re-keys on a new epoch", async () => {
    const setEpochKey = vi.fn(() => Promise.resolve());
    const worker = { terminate: vi.fn() };
    lk.callEncryption.mockReturnValue({ keyProvider: { setEpochKey }, worker });
    const room = fakeRoom();
    lk.createRoom.mockReturnValue(room);
    e2ee.callKey.mockResolvedValue({ epoch: 3, secret });
    const api = { joinVoice: vi.fn(() => Promise.resolve(listener)) } as unknown as ApiClient;

    await join(dm, "@me", api);
    expect(useVoice.getState().encryption).toBe("e2ee");
    expect(setEpochKey).toHaveBeenCalledWith(expect.any(Uint8Array), 3);
    // Encryption is on before any media can flow.
    expect(lk.createRoom.mock.calls[0]?.[4]).toBeDefined();
    expect(room.setE2EEEnabled).toHaveBeenCalledWith(true);
    expect(room.setE2EEEnabled.mock.invocationCallOrder[0]).toBeLessThan(room.connect.mock.invocationCallOrder[0]!);

    // A device joined the group: the call switches to the new epoch's key.
    e2ee.callKey.mockResolvedValue({ epoch: 4, secret });
    useE2ee.setState({ epochs: { "a|50": 4 } });
    await vi.waitFor(() => expect(setEpochKey).toHaveBeenLastCalledWith(expect.any(Uint8Array), 4));

    await useVoice.getState().leave();
    expect(room.dispose).toHaveBeenCalled();
    expect(useVoice.getState().encryption).toBe("none");
    // No more re-keying after leaving.
    setEpochKey.mockClear();
    e2ee.callKey.mockResolvedValue({ epoch: 5, secret });
    useE2ee.setState({ epochs: { "a|50": 5 } });
    await new Promise((r) => setTimeout(r, 10));
    expect(setEpochKey).not.toHaveBeenCalled();
  });

  it("ends with the newest key when epochs follow each other quickly", async () => {
    const setEpochKey = vi.fn<(key: Uint8Array, epoch: number) => Promise<void>>(() => Promise.resolve());
    lk.callEncryption.mockReturnValue({ keyProvider: { setEpochKey }, worker: { terminate: vi.fn() } });
    lk.createRoom.mockReturnValue(fakeRoom());
    e2ee.callKey.mockResolvedValue({ epoch: 3, secret });
    const api = { joinVoice: vi.fn(() => Promise.resolve(listener)) } as unknown as ApiClient;
    await join(dm, "@me", api);

    // Setting the key of epoch 4 takes longer than that of epoch 5.
    let finish!: () => void;
    const applied: number[] = [];
    setEpochKey.mockImplementation(async (_key, epoch) => {
      if (epoch === 4) await new Promise<void>((r) => (finish = r));
      applied.push(epoch);
    });
    e2ee.callKey.mockResolvedValueOnce({ epoch: 4, secret }).mockResolvedValue({ epoch: 5, secret });
    useE2ee.setState({ epochs: { "a|50": 4 } });
    useE2ee.setState({ epochs: { "a|50": 5 } });
    await vi.waitFor(() => expect(finish).toBeDefined());
    await new Promise((r) => setTimeout(r, 10));
    finish();
    await vi.waitFor(() => expect(applied).toEqual([4, 5]));
    await useVoice.getState().leave();
  });

  it("tells a blocked media connection apart from an unreachable voice server", async () => {
    const voice = { key: "a|60", server: "a", id: "60", kind: "voice", name: "talk" } as unknown as ChannelEntry;
    const api = { joinVoice: vi.fn(() => Promise.resolve(grant)) } as unknown as ApiClient;
    lk.callEncryption.mockReturnValue(null);

    // Signal connection up, media connection not (e.g. a VPN extension).
    const blocked = fakeRoom();
    lk.createRoom.mockReturnValue(blocked);
    lk.connectRoom.mockResolvedValueOnce(false);
    await join(voice, "a|1", api);
    expect(useVoice.getState().error).toMatchObject({ code: "voice_media_blocked" });
    expect(useVoice.getState().status).toBe("idle");
    expect(blocked.dispose).toHaveBeenCalled();

    // Voice server not reachable at all.
    const unreachable = fakeRoom();
    unreachable.connect.mockRejectedValueOnce(new Error("could not establish signal connection"));
    lk.createRoom.mockReturnValue(unreachable);
    await join(voice, "a|1", api);
    expect(useVoice.getState().error).toMatchObject({ code: "voice_connect_failed" });
  });

  it("joins with the channel's bitrate and my video settings", async () => {
    const music = { key: "a|70", server: "a", id: "70", kind: "voice", name: "music", bitrate: 96 } as unknown as ChannelEntry;
    const api = { joinVoice: vi.fn(() => Promise.resolve(listener)) } as unknown as ApiClient;
    lk.callEncryption.mockReturnValue(null);
    lk.createRoom.mockClear();
    lk.createRoom.mockReturnValue(fakeRoom());
    const video = { camera: "1080p", screen: "smooth", dataSaver: true } as const;
    useVoice.setState({ video });
    await join(music, "a|1", api);
    expect(lk.createRoom.mock.calls[0]?.[2]).toEqual({ video, bitrate: 96 });
    await useVoice.getState().leave();
  });

  it("goes on only with the last of several joins in a row", async () => {
    const channel = (id: string) => ({ key: `a|${id}`, server: "a", id, kind: "voice", name: id }) as unknown as ChannelEntry;
    const api = { joinVoice: vi.fn(() => Promise.resolve(listener)) } as unknown as ApiClient;
    lk.callEncryption.mockReturnValue(null);
    lk.createRoom.mockImplementation(fakeRoom);
    await join(channel("1"), "a|1", api);
    lk.createRoom.mockClear();
    await Promise.all([join(channel("2"), "a|1", api), join(channel("3"), "a|1", api)]);
    expect(useVoice.getState()).toMatchObject({ channelKey: "a|3", status: "connected" });
    expect(lk.createRoom).toHaveBeenCalledTimes(1);
    await useVoice.getState().leave();
  });

  it("closes the microphone when the push-to-talk key changes while talking", async () => {
    const setMicrophoneEnabled = vi.fn<(on: boolean) => Promise<void>>(() => Promise.resolve());
    const room = { ...fakeRoom(), localParticipant: { setMicrophoneEnabled, setScreenShareEnabled: vi.fn(() => Promise.resolve()) } };
    const input = { mode: "ptt", pttKey: "KeyT", noise: "standard" } as const;
    useVoice.setState({ input, pttMuted: false, pttActive: false, deafened: false, canSpeak: true, room: room as never });
    useVoice.getState().setPtt(true);
    expect(useVoice.getState().pttActive).toBe(true);
    await useVoice.getState().setInput({ ...input, pttKey: "KeyU" });
    expect(useVoice.getState().pttActive).toBe(false);
    expect(setMicrophoneEnabled).toHaveBeenLastCalledWith(false);

    // The noise filter doesn't touch the key: releasing it still counts.
    useVoice.setState({ canSpeak: true });
    useVoice.getState().setPtt(true);
    await useVoice.getState().setInput({ ...input, pttKey: "KeyU", noise: "off" });
    expect(useVoice.getState().pttActive).toBe(true);
    useVoice.getState().setPtt(false);
    await vi.waitFor(() => expect(setMicrophoneEnabled).toHaveBeenLastCalledWith(false));
    useVoice.setState({ room: null });
  });
});
