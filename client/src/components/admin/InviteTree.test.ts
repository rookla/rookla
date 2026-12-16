import { describe, expect, it } from "vitest";

import type { InviteTreeEntry } from "../../api/moderation";
import type { User } from "../../api/types";
import { branchTargets, buildInviteTree } from "./InviteTree";

const entry = (id: string, invitedBy: string | null, extra: Partial<InviteTreeEntry> = {}): InviteTreeEntry => ({
  user: { id, handle: `@${id}:example.org`, display_name: id } as User,
  invited_by: invitedBy,
  created_at: "2026-12-16T00:00:00Z",
  is_admin: false,
  suspended: false,
  deleted: false,
  ...extra,
});

describe("invite tree", () => {
  it("nests accounts under their inviter", () => {
    const roots = buildInviteTree([entry("admin", null), entry("alice", "admin"), entry("bob", "alice"), entry("carol", "alice")]);
    expect(roots.map((n) => n.entry.user.id)).toEqual(["admin"]);
    expect(roots[0]!.children[0]!.children.map((n) => n.entry.user.id)).toEqual(["bob", "carol"]);
  });

  it("makes accounts whose inviter isn't listed roots", () => {
    const roots = buildInviteTree([entry("bob", "gone"), entry("dave", "bob")]);
    expect(roots.map((n) => n.entry.user.id)).toEqual(["bob"]);
  });

  it("counts what a branch suspension would suspend", () => {
    const [root] = buildInviteTree([
      entry("admin", null, { is_admin: true }),
      entry("alice", "admin"),
      entry("bob", "alice", { suspended: true }),
      entry("dave", "bob"),
      entry("op", "alice", { is_admin: true }),
      entry("erin", "op"),
    ]);
    // alice, dave and erin: not the operators, not bob (already suspended).
    expect(branchTargets(root!)).toBe(3);
  });
});
