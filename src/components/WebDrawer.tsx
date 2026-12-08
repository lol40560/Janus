import { useEffect, useLayoutEffect, useRef, useState, type FormEvent } from 'react';
import { shortcuts } from '../platform';
import { web, type BrowserAction, type WebApp, type WebDraft } from '../rail';
import { Icon } from './Icon';

const emptyDraft: WebDraft = { title: '', url: '', mobile: false };
const actions = [
  ['back', 'Go back'], ['forward', 'Go forward'], ['reload', `Reload (${shortcuts.reload})`],
] as const;
const signInLabels = { discord: 'Discord QR sign-in', spotify: 'Spotify email sign-in' };

interface Props {
  active: boolean;
  available: boolean;
  focusId?: number;
  resume: number;
  close: () => void;
  report: (error: unknown) => void;
}

export function WebDrawer({ active, available, focusId, resume, close, report }: Props) {
  const [apps, setApps] = useState<WebApp[]>([]);
  const [selected, setSelected] = useState<number>();
  const [draft, setDraft] = useState<WebDraft>();
  const [busy, setBusy] = useState(false);
  const [overrideId, setOverrideId] = useState<number>();
  const [retry, setRetry] = useState(0);
  const [failure, setFailure] = useState('');
  const host = useRef<HTMLDivElement>(null);
  const current = apps.find(({ id }) => id === selected) ?? apps[0];
  const editing = apps.find(({ id }) => id === draft?.id);
  const paused = focusId !== undefined && focusId !== overrideId;
  const browserId = current?.id;
  const signInLabel = current?.signIn ? signInLabels[current.signIn] : 'Open Web sign-in window';
  const showBrowser = active && available && !paused && !draft && browserId !== undefined;

  useEffect(() => {
    if (!active) return;
    let live = true;
    void web.list().then((apps) => { if (live) setApps(apps); }, report);
    return () => { live = false; };
  }, [active, report]);

  useLayoutEffect(() => {
    if (!showBrowser || browserId === undefined || !host.current) return;
    const node = host.current;
    const shell = node.closest('.rail-shell');
    let live = true;
    let frame = 0;
    let inFlight = false;
    let dirty = false;
    const measure = () => {
      frame = 0;
      if (!live || shell?.getAnimations().some(({ playState }) => playState === 'running')) return;
      const bounds = node.getBoundingClientRect();
      if (bounds.width < 20 || bounds.height < 20) return;
      if (inFlight) { dirty = true; return; }
      inFlight = true;
      void web.present(browserId, bounds).then(() => {
        if (live) setFailure('');
      }, (error: unknown) => {
        if (live) {
          setFailure(String(error));
          report(error);
        }
      }).finally(() => {
        inFlight = false;
        if (dirty && live) { dirty = false; requestMeasure(); }
      });
    };
    const requestMeasure = () => { if (!frame) frame = requestAnimationFrame(measure); };
    const observer = new ResizeObserver(requestMeasure);
    observer.observe(node);
    shell?.addEventListener('transitionend', requestMeasure);
    shell?.addEventListener('transitioncancel', requestMeasure);
    requestMeasure();
    return () => {
      live = false;
      cancelAnimationFrame(frame);
      observer.disconnect();
      shell?.removeEventListener('transitionend', requestMeasure);
      shell?.removeEventListener('transitioncancel', requestMeasure);
      void web.hide(browserId).catch(report);
    };
  }, [browserId, showBrowser, resume, retry, report]);

  const navigate = (action: BrowserAction) => {
    if (showBrowser && browserId !== undefined) void web.action(browserId, action).catch(report);
  };

  useEffect(() => {
    if (!showBrowser || browserId === undefined) return;
    const reload = (event: KeyboardEvent) => {
      if (!event.metaKey || event.key.toLowerCase() !== 'r' || event.defaultPrevented) return;
      event.preventDefault();
      void web.action(browserId, 'reload').catch(report);
    };
    window.addEventListener('keydown', reload);
    return () => window.removeEventListener('keydown', reload);
  }, [browserId, showBrowser, report]);

  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (!draft || busy) return;
    setBusy(true);
    try {
      const saved = await web.save(draft);
      setApps((items) => items.some(({ id }) => id === saved.id)
        ? items.map((item) => item.id === saved.id ? saved : item) : [...items, saved]);
      setSelected(saved.id);
      setDraft(undefined);
    } catch (error) { report(error); }
    finally { setBusy(false); }
  };

  const remove = async (id: number) => {
    setBusy(true);
    try {
      await web.remove(id);
      setApps((items) => items.filter((item) => item.id !== id));
      setSelected(undefined);
      setDraft(undefined);
    } catch (error) { report(error); }
    finally { setBusy(false); }
  };

  if (!active) return null;
  return <section className="web-drawer" aria-label="Web apps">
    <div className="web-toolbar">
      <div className="web-apps" aria-label="Pinned web apps">
        {apps.map((item) => <button type="button" className="quiet-button web-pill" key={item.id}
          aria-pressed={current?.id === item.id} title={item.title}
          onClick={() => { setDraft(undefined); setFailure(''); setSelected(item.id); }}>{item.title}</button>)}
      </div>
      <button className="icon-button" type="button" aria-label="Manage web apps" title="Manage web apps" aria-expanded={Boolean(draft)}
        onClick={() => setDraft(draft ? undefined : emptyDraft)}><Icon name="plus" /></button>
      <div className="web-controls">
        {actions.map(([action, label]) => <button key={action} className="icon-button" type="button"
          aria-label={label} title={label} disabled={!showBrowser} onClick={() => navigate(action)}><Icon name={action} /></button>)}
        <button className="icon-button" type="button" aria-label={signInLabel}
          title={signInLabel} disabled={!showBrowser} onClick={() => navigate('signin')}><Icon name="lock" /></button>
        <button className="icon-button" type="button" aria-label="Open in System Browser"
          title="Open in System Browser (uses the browser’s session)" disabled={!showBrowser}
          onClick={() => navigate('external')}><Icon name="reveal" /></button>
      </div>
    </div>
    {draft ? <form className="web-editor" onSubmit={(event) => { void save(event); }}>
      <label className="integration-field">Web app
        <select aria-label="Web app" value={draft.id ?? ''} disabled={busy} onChange={(event) => {
          setDraft(apps.find(({ id }) => id === Number(event.target.value)) ?? emptyDraft);
        }}>
          <option value="">Add a web app</option>
          {apps.map((item) => <option value={item.id} key={item.id}>{item.title}</option>)}
        </select>
      </label>
      <label className="integration-field">Name
        <input type="text" required maxLength={36} disabled={busy || editing?.builtin} value={draft.title}
          onChange={(event) => setDraft({ ...draft, title: event.target.value })} />
      </label>
      <label className="integration-field">URL
        <input type="url" required maxLength={2048} disabled={busy || editing?.builtin} value={draft.url} placeholder="https://"
          onChange={(event) => setDraft({ ...draft, url: event.target.value })} />
      </label>
      <label className="web-mobile">
        <input type="checkbox" checked={draft.mobile} disabled={busy}
          onChange={(event) => setDraft({ ...draft, mobile: event.target.checked })} /> Request mobile site
      </label>
      <div className="integration-actions">
        <button type="submit" disabled={busy}>{editing ? 'Save' : 'Add'}</button>
        <button type="button" disabled={busy} onClick={() => setDraft(undefined)}>Cancel</button>
        {editing && !editing.builtin && <button type="button" disabled={busy} onClick={() => { void remove(editing.id); }}>Remove</button>}
      </div>
    </form> : paused ? <div className="web-paused">
      <span><Icon name="lock" /> Focus active — Web paused</span>
      <button type="button" className="quiet-button" onClick={() => setOverrideId(focusId)}>Open anyway</button>
    </div> : <div className="web-host" ref={host}>
      {failure && <div className="web-paused"><span>{failure}</span>
        <button className="quiet-button" onClick={() => setRetry((count) => count + 1)}>Retry</button>
      </div>}
    </div>}
    <div className="web-footer"><button type="button" className="quiet-button" onClick={close}>Hide Web</button></div>
  </section>;
}
