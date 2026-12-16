import { WELCOME_USER_PLACEHOLDER } from "./api/types";

/**
 * Splits a custom join notice into text pieces with the new member between
 * them: `["Welcome, ", "!"]` for "Welcome, {user}!". A text without the
 * placeholder gets the member at its end.
 */
export function welcomeParts(text: string): string[] {
  const parts = text.split(WELCOME_USER_PLACEHOLDER);
  return parts.length > 1 ? parts : [`${text} — `, ""];
}

/** The notice as plain text, e.g. for screen readers. */
export function welcomeText(text: string, name: string): string {
  return welcomeParts(text).join(name);
}
