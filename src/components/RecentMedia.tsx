import { listen } from '@tauri-apps/api/event';
import { useEffect, useRef, useState } from 'react';
import { fileManagerName, trashName } from '../platform';
import { media, type MediaThumbnail, type RecentMedia as MediaItem, type RecentMediaList } from '../rail';
import { Icon } from './Icon';

interface Actions {
  onAttach: (item: MediaItem) => void;
  report: (error: unknown) => void;
  notify: (text: string) => void;
}

function relativeTime(timestamp: number, now: number) {
  const minutes = Math.max(0, Math.floor((now - timestamp) / 60_000));
  if (minutes < 1) return 'Just now';
  if (minutes < 60) return `${minutes}m ago`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)}h ago`;
  return `${Math.floor(minutes / 1440)}d ago`;
}

function durationLabel(milliseconds: number) {
  const seconds = Math.round(milliseconds / 1000);
  const parts = [Math.floor(seconds / 60) % 60, seconds % 60];
  if (seconds >= 3600) parts.unshift(Math.floor(seconds / 3600));
  return parts.map((part) => String(part).padStart(2, '0')).join(':');
}

function MediaRow({ item, now, onAttach, report, notify, onTrashed }: Actions & {
  item: MediaItem; now: number; onTrashed: () => void;
}) {
  const [preview, setPreview] = useState<MediaThumbnail>();
  const [trashing, setTrashing] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const { id, version } = item;

  useEffect(() => {
    const node = button.current;
    if (!node) return;
    let alive = true;
    let timer: number | undefined;
    const fetch = (retry: boolean) => {
      void media.thumbnail({ id, version }).then((thumbnail) => {
        if (alive) setPreview(thumbnail);
      }, () => {
        if (alive && retry) timer = window.setTimeout(() => fetch(false), 950);
      });
    };
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      observer.disconnect();
      fetch(true);
    });
    observer.observe(node);
    return () => { alive = false; observer.disconnect(); window.clearTimeout(timer); };
  }, [id, version]);

  const video = item.kind === 'video';
  const copyLabel = video ? 'Copy path' : 'Copy image';
  const details = preview && (video ? durationLabel(preview.durationMs)
    : preview.width && preview.height ? `${preview.width} × ${preview.height}` : '');
  return <li className="shelf-row media-row">
    <button ref={button} className="media-copy" type="button" disabled={trashing}
      title={item.name} aria-label={`${copyLabel}: ${item.name}`}
      onDragStart={(event) => event.preventDefault()}
      onPointerDown={(event) => {
        if (event.button === 0 && event.isPrimary) {
          void media.armDrag({ id, version }, event.clientX, event.clientY).catch(report);
        }
      }}
      onClick={() => { void media.copy({ id, version }).then(() => {
        notify(video ? 'File path copied' : 'Image copied');
      }, report); }}>
      <span className="media-preview" aria-hidden="true">
        {preview ? <img src={preview.src} alt="" draggable={false} /> : <Icon name={item.kind} />}
      </span>
      <span className="item-body">
        <span className="item-name">{item.name}</span>
        <span className="media-meta">
          <time className="item-detail mono" dateTime={new Date(item.timestamp).toISOString()}>{relativeTime(item.timestamp, now)}</time>
          {details && <span className="item-detail mono">{details}</span>}
        </span>
      </span>
    </button>
    <div className="shelf-actions">
      {!video && <button className="icon-button" type="button" title="Attach image to AI"
        aria-label={`Attach ${item.name} to AI`} disabled={trashing} onClick={() => onAttach(item)}><Icon name="ai" /></button>}
      <button className="icon-button" type="button" title={`Reveal in ${fileManagerName}`}
        aria-label={`Reveal ${item.name} in ${fileManagerName}`} disabled={trashing}
        onClick={() => { void media.reveal({ id, version }).catch(report); }}><Icon name="reveal" /></button>
      <button className="icon-button" type="button" title={`Move to ${trashName}`}
        aria-label={`Move ${item.name} to ${trashName}`} disabled={trashing} onClick={() => {
          setTrashing(true);
          void media.trash({ id, version }).then(() => {
            onTrashed();
            notify(`Moved to ${trashName}`);
          }, (error: unknown) => { setTrashing(false); report(error); });
        }}><Icon name="trash" /></button>
    </div>
  </li>;
}

export function RecentMedia(actions: Actions) {
  const [recent, setRecent] = useState<RecentMediaList>();
  const [now, setNow] = useState(Date.now);
  const { report } = actions;

  useEffect(() => {
    let alive = true;
    let request = 0;
    const refresh = () => {
      const version = ++request;
      void media.list().then((list) => {
        if (alive && request === version) setRecent(list);
      }, (error: unknown) => { if (alive) report(error); });
    };
    const subscription = listen('media:changed', refresh, { target: 'rail' });
    void subscription.then(() => { if (alive) refresh(); }, report);
    const clock = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => {
      alive = false;
      window.clearInterval(clock);
      void subscription.then((unlisten) => unlisten(), () => {});
    };
  }, [report]);

  return <section aria-label="Recent media" aria-busy={!recent}>
    {Boolean(recent?.unavailableFolders.length) && <p className="media-unavailable" role="status">
      Some watched folders are unavailable.
    </p>}
    {recent?.items.length === 0 ? <p className="shelf-empty">
      No recent media. Add a Watched Media Folder in Settings.
    </p> : <ul className="media-list" aria-label="Watched media">
      {recent?.items.map((item) => <MediaRow key={`${item.id}:${item.version}`} item={item} now={now} {...actions}
        onTrashed={() => setRecent((current) => current && { ...current, items: current.items.filter(({ id }) => id !== item.id) })} />)}
    </ul>}
  </section>;
}
