import { useEffect, useState } from 'react';
import { fileManagerName } from '../platform';
import { shelf, type ShelfItem, type RecentMedia as MediaItem } from '../rail';
import { Icon } from './Icon';
import { RecentMedia } from './RecentMedia';

const filters = ['All', 'Recent', 'Text', 'Image', 'Code', 'File'] as const;
type Filter = typeof filters[number];

interface ShelfProps {
  items: ShelfItem[];
  loading: boolean;
  dragging: boolean;
  vaultPath?: string;
  onCopy: (item: ShelfItem) => void;
  onReveal: (item: ShelfItem) => void;
  onRemove: (item: ShelfItem) => void;
  onAttach: (item: ShelfItem) => void;
  onAttachNote: (item: ShelfItem) => void;
  onAttachMedia: (item: MediaItem) => void;
  report: (error: unknown) => void;
  notify: (text: string) => void;
  onPaste: () => void;
}

function shortPath(path: string) {
  return path.replace(/^\/Users\/[^/]+(?=\/|$)/, '~');
}

function itemMatches(item: ShelfItem, filter: Filter) {
  if (filter === 'All') return true;
  if (filter === 'File') return item.kind === 'file' || item.kind === 'directory';
  if (filter === 'Text') return item.kind === 'text';
  if (filter === 'Code') return item.kind === 'code';
  return item.kind === 'image';
}

function ImagePreview({ id }: { id: number }) {
  const [src, setSrc] = useState('');
  useEffect(() => {
    let disposed = false;
    void shelf.preview(id).then(
      (image) => { if (!disposed) setSrc(image); },
      () => { if (!disposed) setSrc(''); },
    );
    return () => { disposed = true; };
  }, [id]);
  return src ? <img className="shelf-image" src={src} alt="" draggable={false} /> : null;
}

function fileSize(bytes: number) {
  if (bytes < 1000) return `${bytes} B`;
  const units = ['KB', 'MB', 'GB', 'TB', 'PB'];
  const level = Math.min(units.length - 1, Math.floor(Math.log10(bytes) / 3) - 1);
  return `${(bytes / Math.pow(1000, level + 1)).toFixed(1)} ${units[level]}`;
}

function isVaultMarkdown(item: ShelfItem, vaultPath?: string) {
  if (!vaultPath || !item.path || item.isDir) return false;
  if (!item.path.toLowerCase().endsWith('.md')) return false;
  const prefix = vaultPath.endsWith('/') ? vaultPath : `${vaultPath}/`;
  return item.path.startsWith(prefix);
}

export function ShelfTab({
  items, loading, dragging, vaultPath, onCopy, onReveal, onRemove, onAttach, onAttachNote, onAttachMedia, onPaste, report, notify,
}: ShelfProps) {
  const [selected, setSelected] = useState<Filter>('All');
  const showRecent = selected === 'Recent' && !dragging;
  const visible = showRecent ? [] : items.filter((item) => itemMatches(item, dragging ? 'All' : selected));

  return (
    <div className="shelf">
      <nav className="shelf-filters" aria-label="Filter Shelf">
        {filters.map((filter) => (
          <button
            key={filter}
            type="button"
            aria-pressed={selected === filter}
            onClick={() => setSelected(filter)}
          >
            {filter}
          </button>
        ))}
        <button className="shelf-paste" type="button" onClick={onPaste} title="Paste clipboard to Shelf">Paste</button>
      </nav>
      <div className="shelf-content" aria-busy={loading} data-dragging={dragging}>
        {showRecent && <RecentMedia onAttach={onAttachMedia} report={report} notify={notify} />}
        {visible.length > 0 && (
          <ul aria-label="Saved items" className="divide-y divide-[var(--hairline)]">
            {visible.map((item) => (
              <li className="shelf-row" key={item.id}>
                <button
                  className="shelf-copy"
                  type="button"
                  aria-label={item.kind === 'text' ? 'Copy saved text' : `Copy ${item.name}`}
                  title={item.kind === 'text' ? 'Copy text' : `Copy ${item.name}`}
                  onClick={() => onCopy(item)}
                  onDoubleClick={item.path ? () => onReveal(item) : undefined}
                >
                  {item.kind === 'image' ? (
                    <span className="shelf-image-entry">
                      <ImagePreview id={item.id} />
                      <span className="image-caption">
                        <span className="item-name">{item.name}</span>
                        <span className="item-detail mono">{item.width} × {item.height}</span>
                      </span>
                    </span>
                  ) : (
                    <>
                      <span className="item-icon"><Icon name={item.isDir ? 'directory' : item.kind} /></span>
                      <span className="item-body">
                        {item.text !== null && (
                          <span className={`text-preview${item.kind === 'code' ? ' mono' : ''}`}>
                            {item.text}
                          </span>
                        )}
                        {item.path !== null && item.kind !== 'code' && (
                          <>
                            <span className="item-name">{item.name}</span>
                            <span className="item-detail mono">{shortPath(item.path)}
                              {item.sizeBytes != null && ` · ${fileSize(item.sizeBytes)}`}
                            </span>
                          </>
                        )}
                      </span>
                    </>
                  )}
                  {item.badge && item.kind !== 'image' && <span className="shelf-badge mono">{item.badge}</span>}
                </button>
                <div className="shelf-actions">
                  {item.kind === 'image' && (
                    <button className="icon-button" type="button" title="Attach image to AI"
                      aria-label={`Attach ${item.name} to AI`} onClick={() => onAttach(item)}><Icon name="ai" /></button>
                  )}
                  {isVaultMarkdown(item, vaultPath) && (
                    <button className="icon-button" type="button" title="Attach Obsidian note to AI"
                      aria-label={`Attach ${item.name} to AI`} onClick={() => onAttachNote(item)}><Icon name="ai" /></button>
                  )}
                  {item.path && (
                    <button className="icon-button" type="button" aria-label={`Reveal in ${fileManagerName}`} title={`Reveal in ${fileManagerName}`}
                      onClick={() => onReveal(item)}>
                      <Icon name="reveal" />
                    </button>
                  )}
                  <button className="icon-button" type="button" aria-label="Remove from Shelf" title="Remove from Shelf"
                    onClick={() => onRemove(item)}>
                    <Icon name="trash" />
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
        {!showRecent && !loading && visible.length === 0 && !dragging && (
          <p className="shelf-empty">
            {selected === 'All' ? 'Drop files, folders, images, or text here.' : `No ${selected.toLowerCase()} items.`}
          </p>
        )}
        {dragging && <div className="drop-target" role="status">Drop to save to Shelf</div>}
      </div>
    </div>
  );
}
