import { describe, expect, it, vi } from "vitest";

import type { ApiClient } from "../api/client";
import type { GuildEntry } from "./chat";
import { useChat } from "./chat";
import { followVoiceMove, useVoice } from "./voice";

const grant = { url: "wss://lk", token: "t", can_speak: true, can_video: true };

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
});
