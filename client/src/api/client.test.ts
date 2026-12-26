import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ApiClient, HOME_SESSION_KEY, loadSession } from "./client";

const API = "https://chat.example/api/v1";

function memoryStorage(): Storage {
  const data = new Map<string, string>();
  return {
    get length() {
      return data.size;
    },
    clear: () => data.clear(),
    getItem: (k) => data.get(k) ?? null,
    key: (i) => [...data.keys()][i] ?? null,
    removeItem: (k) => void data.delete(k),
    setItem: (k, v) => void data.set(k, v),
  };
}

function tokens(refresh: string) {
  return {
    access_token: `access-${refresh}`,
    refresh_token: refresh,
    expires_in: 900,
    user: { id: "1", handle: "alice@chat.example", display_name: "Alice" },
  };
}

function store(refreshToken: string) {
  localStorage.setItem(
    HOME_SESSION_KEY,
    JSON.stringify({ serverUrl: "https://chat.example", apiBaseUrl: API, refreshToken, serverName: "chat.example" }),
  );
}

let fetchMock: ReturnType<typeof vi.fn>;

beforeEach(() => {
  vi.stubGlobal("localStorage", memoryStorage());
  fetchMock = vi.fn((_url: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body ?? "{}")) as { refresh_token?: string };
    const next = `${body.refresh_token ?? "x"}+`;
    return Promise.resolve(new Response(JSON.stringify(tokens(next)), { status: 200 }));
  });
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("ApiClient refresh across tabs", () => {
  it("refreshes with the token another tab rotated", async () => {
    store("r1");
    const client = new ApiClient("https://chat.example", API, "r1", "chat.example");
    store("r2");
    await client.getAccessToken();
    const sent = JSON.parse(String((fetchMock.mock.calls[0]![1] as RequestInit).body)) as { refresh_token: string };
    expect(sent.refresh_token).toBe("r2");
  });

  it("doesn't refresh after another tab signed out", async () => {
    store("r1");
    const client = new ApiClient("https://chat.example", API, "r1", "chat.example");
    const lost = vi.fn();
    client.onSessionLost = lost;
    // The other tab removed the entry (its logout request may have failed).
    localStorage.removeItem(HOME_SESSION_KEY);
    await expect(client.getAccessToken()).rejects.toMatchObject({ status: 401 });
    expect(fetchMock).not.toHaveBeenCalled();
    expect(lost).toHaveBeenCalled();
    expect(loadSession()).toBeNull();
  });

  it("keeps an in-memory session when the storage is unavailable", async () => {
    const broken = memoryStorage();
    broken.setItem = () => {
      throw new Error("quota");
    };
    vi.stubGlobal("localStorage", broken);
    const client = new ApiClient("https://chat.example", API, null, "chat.example");
    await client.login("alice", "pw");
    // Force a refresh: the token only lives in this tab and must keep working.
    (client as unknown as { accessToken: string | null }).accessToken = null;
    await expect(client.getAccessToken()).resolves.toBe("access-x++");
  });

  it("never takes over another account's session", async () => {
    const as = (id: string) => ({ ...tokens(`${id}-next`), user: { ...tokens("").user, id } });
    const alice = new ApiClient("https://chat.example", API, null, "chat.example");
    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify(as("1"))));
    await alice.login("alice", "pw");
    const replaced = vi.fn();
    alice.onReplaced = replaced;
    // Another tab signs in as someone else at the same server.
    const bob = new ApiClient("https://chat.example", API, null, "chat.example");
    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify(as("2"))));
    await bob.login("bob", "pw");

    (alice as unknown as { accessToken: string | null }).accessToken = null;
    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify(as("1"))));
    await alice.getAccessToken();
    const sent = JSON.parse(String((fetchMock.mock.calls.at(-1)![1] as RequestInit).body)) as { refresh_token: string };
    expect(sent.refresh_token).toBe("1-next");
    expect(replaced).toHaveBeenCalledTimes(1);
    expect(loadSession()).toMatchObject({ refreshToken: "2-next", userId: "2" });
    await alice.logout();
    expect(loadSession()?.userId).toBe("2");
  });

  it("discard leaves a newer stored session alone", async () => {
    store("old");
    const stale = new ApiClient("https://chat.example", API, "old", "chat.example");
    store("new");
    await stale.discard();
    expect(loadSession()?.refreshToken).toBe("new");
    const revoked = JSON.parse(String((fetchMock.mock.calls[0]![1] as RequestInit).body)) as { refresh_token: string };
    expect(revoked.refresh_token).toBe("old");

    const own = new ApiClient("https://chat.example", API, "new", "chat.example");
    await own.discard();
    expect(loadSession()).toBeNull();
  });
});

describe("answers that aren't the server's", () => {
  beforeEach(() => store("r"));
  const client = () => new ApiClient("https://chat.example", API, "r", "chat.example");

  it("reports a proxy's error page as unavailable and keeps the session", async () => {
    fetchMock.mockResolvedValue(new Response("<html>Bad Gateway</html>", { status: 502 }));
    const api = client();
    await expect(api.getAccessToken()).rejects.toMatchObject({ status: 502, code: "server_unavailable" });
    expect(api.isAuthenticated).toBe(true);
  });

  it("reports a login page of a hotspot", async () => {
    fetchMock.mockResolvedValue(new Response("<html>Welcome</html>", { status: 200 }));
    await expect(client().getAccessToken()).rejects.toMatchObject({ code: "invalid_response" });
  });

  it("gives up without an answer, so the next attempt can start", async () => {
    fetchMock.mockRejectedValueOnce(new DOMException("timed out", "TimeoutError"));
    const api = client();
    await expect(api.getAccessToken()).rejects.toMatchObject({ code: "server_unavailable" });
    await expect(api.getAccessToken()).resolves.toMatch(/^access-/);
  });
});
