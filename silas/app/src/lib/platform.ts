const platform = navigator.platform || navigator.userAgent;

const appleKeyboard = /^Mac|Macintosh|iPhone|iPad|iPod/.test(platform);

// iPadOS Safari reports itself as a Mac; only its touch screen tells them apart.
export const isMac = /^Mac|Macintosh/.test(platform) && navigator.maxTouchPoints <= 1;

export const shortcutKey = appleKeyboard ? "⌘" : "Ctrl";

export function holdsShortcutKey(event: KeyboardEvent): boolean {
  return appleKeyboard ? event.metaKey && !event.ctrlKey : event.ctrlKey || event.metaKey;
}

export function shortcutLabel(key: string): string {
  return appleKeyboard ? `${shortcutKey}${key}` : `${shortcutKey} ${key}`;
}
