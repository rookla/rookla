import { describe, expect, it } from "vitest";

import type { PushDevice } from "../api/push";
import { nativeError, pushActive, usePush } from "./push";
import { useSession } from "./session";

describe("push registration", () => {
  it("is forgotten on sign-out", async () => {
    usePush.setState({ device: { id: "1" } as PushDevice });
    expect(pushActive()).toBe(true);
    await useSession.getState().signOut();
    expect(pushActive()).toBe(false);
  });
});

describe("nativeError", () => {
  it("keeps Errors", () => {
    const err = new Error("timeout");
    expect(nativeError(err)).toBe(err);
  });

  it("reads the plugin's {message, code} rejections", () => {
    expect(nativeError({ message: "SERVICE_NOT_AVAILABLE", code: "fcm_failed" }).message).toBe(
      "fcm_failed: SERVICE_NOT_AVAILABLE",
    );
    expect(nativeError({ message: "superseded" }).message).toBe("superseded");
    expect(nativeError({ code: "invalid_args" }).message).toBe("invalid_args");
  });

  it("never yields [object Object]", () => {
    expect(nativeError({ other: 1 }).message).toBe('{"other":1}');
    expect(nativeError("plain").message).toBe("plain");
  });
});
