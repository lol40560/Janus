import { useEffect, useRef, useState, type FormEvent } from 'react';
import type { FocusAction, FocusNote, FocusTimer as Timer } from '../rail';
import { Icon } from './Icon';

const FIVE_MINUTES = 300_000;
const MAX_MINUTES = 720;

export function focusRemaining(timer: Timer, time: number) {
  const value = timer.endsAt === null ? timer.remainingMs : timer.endsAt - time;
  return Math.max(0, Math.min(timer.totalMs, value));
}

export function formatCountdown(milliseconds: number) {
  const seconds = Math.ceil(milliseconds / 1000);
  const part = (value: number) => String(value).padStart(2, '0');
  return seconds < 3600 ? `${part(Math.floor(seconds / 60))}:${part(seconds % 60)}`
    : `${Math.floor(seconds / 3600)}:${part(Math.floor(seconds / 60) % 60)}:${part(seconds % 60)}`;
}

export function Countdown({ timer, visible, edge = false, act }: {
  timer: Timer; visible: boolean; edge?: boolean; act?: (action: FocusAction) => void;
}) {
  const [now, setNow] = useState(Date.now);
  const { id, endsAt, totalMs } = timer;
  useEffect(() => {
    setNow(Date.now());
    if (endsAt === null || !visible) return;
    const refresh = () => setNow(Date.now());
    const tick = window.setInterval(refresh, 250);
    return () => window.clearInterval(tick);
  }, [endsAt, id, visible]);

  const remaining = focusRemaining(timer, now);
  const tickCount = Math.max(0, Math.ceil(totalMs / FIVE_MINUTES) - 1);
  const labelEvery = Math.max(1, Math.ceil(tickCount / 12));
  const paused = endsAt === null;
  const title = timer.title;
  const readout = formatCountdown(remaining);

  return <div className="focus-countdown" data-kind={timer.kind} data-paused={paused} data-edge={edge}>
    {!edge && <header className="focus-timer-heading">
      <time className="focus-time mono" data-long={readout.length > 7} role="timer" aria-live="off"
        aria-label={`${readout} remaining`}>{readout}</time>
      <span className="focus-timer-title" title={title}>{title}</span>
    </header>}
    <div className="focus-meter" aria-hidden="true">
      <div className="focus-track"><div className="focus-fill" style={{ height: `${100 * remaining / totalMs}%` }} /></div>
      {!edge && Array.from({ length: tickCount }, (_, i) => {
        const tick = i + 1;
        return <span className="focus-mark" key={tick} style={{ bottom: `${100 * tick * FIVE_MINUTES / totalMs}%` }}>
          {tick % labelEvery === 0 && <span className="mono">{tick * 5}m</span>}
        </span>;
      })}
    </div>
    {!edge && <div className="focus-controls">
      <button type="button" onClick={() => act?.({ type: paused ? 'resume' : 'pause', id })}>{paused ? 'Resume' : 'Pause'}</button>
      <button type="button" className="mono" disabled={totalMs + FIVE_MINUTES > MAX_MINUTES * 60_000}
        onClick={() => act?.({ type: 'extend', id })}>+5m</button>
      <button type="button" onClick={() => act?.({ type: 'end', id })}>End</button>
    </div>}
  </div>;
}

export function QuickFocus({ start, close, keyboard, enabled }: {
  start: (minutes: number) => void; close: () => void; keyboard: boolean; enabled: boolean;
}) {
  const [value, setValue] = useState('');
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => { if (keyboard && enabled) field.current?.focus(); }, [keyboard, enabled]);
  const minutes = value ? Number(value) : 25;
  const valid = Number.isInteger(minutes) && minutes >= 1 && minutes <= MAX_MINUTES;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (valid && enabled) start(minutes);
  };
  return <section className="quick-focus" aria-label="Quick focus">
    <div className="quick-focus-header">
      <strong>{enabled ? 'Start focus' : 'Timer running'}</strong>
      <button type="button" className="icon-button" aria-label="Close quick focus" onClick={close}><Icon name="close" /></button>
    </div>
    {enabled && <div className="quick-focus-options">
      <div className="focus-presets">
        {[15, 25, 45, 60].map((preset) => <button key={preset} className="quiet-button mono" type="button"
          onClick={() => start(preset)}>{preset}m</button>)}
      </div>
      <form onSubmit={submit}>
        <input ref={field} type="number" className="mono" aria-label="Custom minutes" placeholder="Minutes"
          min={1} max={MAX_MINUTES} step={1} value={value} onChange={(event) => setValue(event.target.value)} />
        <button type="submit" className="quiet-button" disabled={!valid}>Start</button>
      </form>
    </div>}
  </section>;
}

export function InterruptionParking({ park, report }: { park: (text: string) => Promise<void>; report: (error: unknown) => void }) {
  const [text, setText] = useState('');
  const [saving, setSaving] = useState(false);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!text.trim() || saving) return;
    setSaving(true);
    try { await park(text); setText(''); }
    catch (error) { report(error); }
    finally { setSaving(false); }
  };
  return <form className="parking-form" aria-label="Interruption Parking" onSubmit={(event) => { void submit(event); }}>
    <input type="text" aria-label="Park an interruption" placeholder="Park a thought…" maxLength={500}
      value={text} onChange={(event) => setText(event.target.value)} />
    <button type="submit" className="icon-button" aria-label="Park thought" disabled={saving || !text.trim()}><Icon name="send" /></button>
  </form>;
}

export function ParkedThoughts({ notes, convert }: {
  notes: FocusNote[]; convert: (note: FocusNote, to: 'task' | 'shelf' | 'dismiss') => Promise<void>;
}) {
  const [saving, setSaving] = useState<number>();
  const action = (note: FocusNote, to: 'task' | 'shelf' | 'dismiss') => {
    setSaving(note.id);
    void convert(note, to).finally(() => setSaving(undefined));
  };
  if (!notes.length) return null;
  return <section className="parked-notes" aria-label="Parked thoughts">
    <h2>Parked thoughts</h2>
    <ul>{notes.map((note) => <li key={note.id}>
      <span>{note.text}</span>
      <div>
        <button className="quiet-button" type="button" disabled={saving !== undefined} onClick={() => action(note, 'task')}>Add to Today</button>
        <button className="quiet-button" type="button" disabled={saving !== undefined} onClick={() => action(note, 'shelf')}>Save to Shelf</button>
        <button className="icon-button" type="button" aria-label="Dismiss thought" disabled={saving !== undefined}
          onClick={() => action(note, 'dismiss')}><Icon name="close" /></button>
      </div>
    </li>)}</ul>
  </section>;
}
