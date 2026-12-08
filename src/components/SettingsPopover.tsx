import { useEffect, useRef, useState } from 'react';
import { formatDisplayPath, isWindows, shortcuts } from '../platform';
import { Icon } from './Icon';
import { AiSettingsPanel, AppleSettings, ObsidianSettingsPanel } from './IntegrationSettings';
import { media, type CalendarList, type OpenMode } from '../rail';

export type Theme = 'dark' | 'light';

function WatchedFolders({ report }: { report: (error: unknown) => void }) {
  const [folders, setFolders] = useState<string[]>();
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    let live = true;
    void media.folders().then((paths) => { if (live) setFolders(paths); }, report);
    return () => { live = false; };
  }, [report]);

  const update = (operation: () => Promise<string[]>) => {
    setBusy(true);
    void operation().then(setFolders, report).finally(() => setBusy(false));
  };

  return <section className="watched-folders" aria-label="Watched Media Folder">
    <div className="watched-folder-heading">
      <span>Watched Media Folder</span>
      <button className="icon-button" type="button" aria-label="Add watched media folder" title="Add watched media folder"
        disabled={busy || !folders} onClick={() => update(media.choose)}><Icon name="plus" /></button>
    </div>
    {folders && folders.length > 0 && <ul>
      {folders.map((path) => <li key={path}>
        <span className="item-detail mono" title={path}>{formatDisplayPath(path)}</span>
        <button className="icon-button" type="button" aria-label={`Stop watching ${path}`}
          title="Stop watching this folder" disabled={busy} onClick={() => update(() => media.removeFolder(path))}><Icon name="close" /></button>
      </li>)}
    </ul>}
  </section>;
}

interface SettingsProps {
  open: boolean;
  setOpen: (open: boolean) => void;
  ready: boolean;
  theme: Theme;
  delay: number;
  openMode: OpenMode;
  onTheme: (theme: Theme) => void;
  onDelay: (delay: number) => void;
  onOpenMode: (mode: OpenMode) => void;
  focusSound: boolean;
  setFocusSound: (enabled: boolean) => void;
  onQuit: () => void;
  calendars: CalendarList[];
  report: (error: unknown) => void;
}

export function SettingsPopover({
  open, setOpen, ready, theme, delay, openMode, onTheme, onDelay, onOpenMode, focusSound, setFocusSound, onQuit, calendars, report,
}: SettingsProps) {
  const anchor = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const themeSelect = useRef<HTMLSelectElement>(null);
  const [section, setSection] = useState<'General' | 'Integrations' | 'AI'>('General');

  useEffect(() => {
    if (!open) return;
    themeSelect.current?.focus({ preventScroll: true });
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !anchor.current?.contains(event.target)) {
        setOpen(false);
      }
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        setOpen(false);
        trigger.current?.focus({ preventScroll: true });
      }
    };
    document.addEventListener('pointerdown', outside);
    document.addEventListener('keydown', escape, true);
    return () => {
      document.removeEventListener('pointerdown', outside);
      document.removeEventListener('keydown', escape, true);
    };
  }, [open, setOpen]);

  return (
    <div className="settings-anchor" ref={anchor}>
      <button
        aria-label="Janus settings"
        aria-controls={open ? 'rail-settings' : undefined}
        aria-expanded={open}
        className="icon-button"
        onClick={() => setOpen(!open)}
        ref={trigger}
        type="button"
      >
        <Icon name="settings" />
      </button>
      {open && (
        <section id="rail-settings" aria-label="Janus settings" className="settings-popover">
          <nav className="settings-nav" aria-label="Settings sections">
            {(['General', 'Integrations', 'AI'] as const).map((item) => <button type="button" key={item}
              aria-pressed={section === item} onClick={() => setSection(item)}>{item}</button>)}
          </nav>
          {section === 'Integrations' && (
            <>
              {!isWindows && <AppleSettings calendars={calendars} report={report} />}
              <ObsidianSettingsPanel report={report} />
            </>
          )}
          {section === 'AI' && <AiSettingsPanel report={report} />}
          {section === 'General' && <>
          <label className="setting-row">
            <span>Appearance</span>
            <select ref={themeSelect} value={theme} onChange={(event) => {
              onTheme(event.target.value === 'light' ? 'light' : 'dark');
            }}>
              <option value="dark">Dark</option>
              <option value="light">Light</option>
            </select>
          </label>
          <div className="setting-group">
            <div className="setting-row">
              <span>Trigger</span>
              <div className="segmented-control" role="group" aria-label="Edge trigger mode">
                <button
                  type="button"
                  disabled={!ready}
                  aria-pressed={openMode === 'pull_tab'}
                  title="Hover edge → click centered tab to open"
                  onClick={() => onOpenMode('pull_tab')}
                >
                  Pull Tab
                </button>
                <button
                  type="button"
                  disabled={!ready}
                  aria-pressed={openMode === 'instant_hover'}
                  title="Hover edge → expand immediately"
                  onClick={() => onOpenMode('instant_hover')}
                >
                  Instant
                </button>
              </div>
            </div>
            <p className="setting-hint">
              {openMode === 'pull_tab'
                ? 'Hover edge → click tab to open'
                : 'Hover edge → expand immediately'}
            </p>
          </div>
          <label className="setting-row">
            <span>Edge hover delay</span>
            <select className="mono" disabled={!ready} value={delay} onChange={(event) => {
              onDelay(Number(event.target.value));
            }}>
              <option value={0}>None</option>
              <option value={120}>120 ms</option>
              <option value={240}>240 ms</option>
              <option value={400}>400 ms</option>
              <option value={650}>650 ms</option>
              <option value={1000}>1 s</option>
            </select>
          </label>
          <div className="setting-row setting-row--shortcut">
            <span>Toggle Janus</span>
            <kbd className="mono" aria-label={shortcuts.toggleAria}>{shortcuts.toggle}</kbd>
          </div>
          <div className="setting-row setting-row--shortcut">
            <span>Quick focus</span>
            <kbd className="mono" aria-label={shortcuts.focusAria}>{shortcuts.focus}</kbd>
          </div>
          <label className="setting-row">
            <span>Focus end sound</span>
            <input className="focus-sound" type="checkbox" checked={focusSound}
              onChange={(event) => setFocusSound(event.target.checked)} />
          </label>
          <WatchedFolders report={report} />
          <button className="settings-quit" type="button" onClick={onQuit}>Quit Janus</button>
          </>}
        </section>
      )}
    </div>
  );
}
