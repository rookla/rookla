import { afterEach, describe, expect, it, vi } from "vitest";

import type { PushDevice } from "../api/push";
import { notifyCall, onPushUndelivered } from "./notifications";
import { usePush } from "./push";

describe("notifications left to pushes", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    usePush.setState({ device: null });
  });

  it("are shown here when the hosting server reports the push failed", () => {
    const shown: string[] = [];
    class FakeNotification {
      static permission = "granted";
      constructor(title: string) {
        shown.push(title);
      }
    }
    vi.stubGlobal("Notification", FakeNotification);
    vi.stubGlobal("window", { Notification: FakeNotification });
    vi.stubGlobal("document", { visibilityState: "hidden", hasFocus: () => false });
    usePush.setState({ device: { id: "1" } as PushDevice });

    notifyCall("chat.example|5", "Alice");
    expect(shown).toEqual([]);
    // Another channel's failure doesn't show it.
    onPushUndelivered("chat.example", { event: "call", channel_id: "6" });
    expect(shown).toEqual([]);
    onPushUndelivered("chat.example", { event: "call", channel_id: "5" });
    expect(shown).toEqual(["Alice"]);
    // Only once.
    onPushUndelivered("chat.example", { event: "call", channel_id: "5" });
    expect(shown).toEqual(["Alice"]);
  });

  it("are shown when the report came before the notification was due", () => {
    const shown: string[] = [];
    class FakeNotification {
      static permission = "granted";
      constructor(title: string) {
        shown.push(title);
      }
    }
    vi.stubGlobal("Notification", FakeNotification);
    vi.stubGlobal("window", { Notification: FakeNotification });
    vi.stubGlobal("document", { visibilityState: "hidden", hasFocus: () => false });
    usePush.setState({ device: { id: "1" } as PushDevice });

    // E.g. an encrypted message still being decrypted when the report comes.
    onPushUndelivered("chat.example", { event: "call", channel_id: "7" });
    expect(shown).toEqual([]);
    notifyCall("chat.example|7", "Bob");
    expect(shown).toEqual(["Bob"]);
  });
});
