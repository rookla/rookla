import type { KeyboardEvent } from "react";

/**
 * Whether the key belongs to an input method (Japanese, Chinese, ...):
 * Enter then picks a word and must not send. Safari reports the closing
 * Enter only through the key code.
 */
export function isComposing(e: KeyboardEvent): boolean {
  return e.nativeEvent.isComposing || e.keyCode === 229;
}
