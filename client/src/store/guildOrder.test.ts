import { describe, expect, it } from "vitest";

import { arrangeGuilds, moveGuild } from "./guildOrder";

const a = "home|1";
const b = "home|2";
const c = "far|1";
const gone = "home|9";
const offline = "off|1";

describe("arrangeGuilds", () => {
  it("keeps the given order without a saved one", () => {
    expect(arrangeGuilds([a, b], null)).toEqual([a, b]);
    expect(arrangeGuilds([a, b], [])).toEqual([a, b]);
  });

  it("puts new guilds last and skips unknown ones", () => {
    expect(arrangeGuilds([a, b, c], [c, gone, a])).toEqual([c, a, b]);
  });
});

describe("moveGuild", () => {
  const connected = new Set(["home", "far"]);

  it("moves in front of another guild or to the end", () => {
    expect(moveGuild([a, b, c], [], connected, c, a)).toEqual([c, a, b]);
    expect(moveGuild([a, b, c], [], connected, a, null)).toEqual([b, c, a]);
    expect(moveGuild([a, b, c], [a, b, c], connected, a, c)).toEqual([b, a, c]);
  });

  it("keeps guilds of unreachable servers in place and drops left ones", () => {
    expect(moveGuild([a, b], [a, offline, gone, b], connected, b, a)).toEqual([b, a, offline]);
  });
});
