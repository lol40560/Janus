export const isWindows = typeof navigator !== 'undefined' && /Win/i.test(navigator.platform || navigator.userAgent);
export const isMac = !isWindows;

export const fileManagerName = isWindows ? 'File Explorer' : 'Finder';
export const trashName = isWindows ? 'Recycle Bin' : 'Trash';
export const keyStoreName = isWindows ? 'Credential Manager' : 'Keychain';
export const platformName = isWindows ? 'Windows' : 'Mac';

export const shortcuts = {
  toggle: isWindows ? 'Ctrl+Alt+E' : '⌘⇧E',
  toggleAria: isWindows ? 'Control Alt E' : 'Command Shift E',
  focus: isWindows ? 'Ctrl+Alt+F' : '⌘⇧F',
  focusAria: isWindows ? 'Control Alt F' : 'Command Shift F',
  capture: isWindows ? 'Ctrl+Alt+S' : '⌘⇧S',
  reload: isWindows ? 'Ctrl+R' : '⌘R',
};

export function formatDisplayPath(path: string): string {
  if (isWindows) {
    return path.replace(/^\\\\\?\\/, '');
  }
  return path.replace(/^\/Users\/[^/]+(?=\/|$)/, '~');
}
