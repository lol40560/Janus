import { listen } from '@tauri-apps/api/event';
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { shortcuts } from '../platform';
import {
  isLocalhostUrl, obsidian, remoteAi, type AiSettings, type ColabRuntimeState, type ImageAttachment,
  type IntegrationsStatus, type LocalModelState, type ObsidianNoteMeta, type ProfileId,
  type TodayContextSnapshot,
} from '../rail';
import { Icon } from './Icon';
import { ResponseSheet } from './ResponseSheet';

function matchMention(value: string, caret: number) {
  const before = value.slice(0, caret);
  const match = before.match(/(?:^|\s)@([^\s@]*)$/);
  if (!match) return null;
  const query = match[1];
  const atStart = before.length - query.length - 1;
  return { query, atStart, end: caret };
}

export function AiComposer({
  images,
  notes,
  vaultConfigured,
  localModelState,
  todayContext,
  integrationsStatus,
  onRefreshToday,
  discard,
  attachNote,
  discardNote,
  addToToday,
  notify,
  report,
}: {
  images: ImageAttachment[];
  notes: ObsidianNoteMeta[];
  vaultConfigured: boolean;
  localModelState: LocalModelState;
  todayContext: TodayContextSnapshot;
  integrationsStatus?: IntegrationsStatus;
  onRefreshToday: () => void;
  discard: (id: ImageAttachment['id']) => void;
  attachNote: (note: ObsidianNoteMeta) => void;
  discardNote: (relPath: string) => void;
  addToToday: (text: string) => Promise<void>;
  notify: (text: string) => void;
  report: (error: unknown) => void;
}) {
  const [prompt, setPrompt] = useState('');
  const [capture, setCapture] = useState('');
  const [response, setResponse] = useState('');
  const [pending, setPending] = useState(false);
  const [aiSettings, setAiSettings] = useState<AiSettings>();
  const [colab, setColab] = useState<ColabRuntimeState>();
  const [runtimeBusy, setRuntimeBusy] = useState(false);
  const [localBusy, setLocalBusy] = useState<'loading' | 'unloading' | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [vaultNotes, setVaultNotes] = useState<ObsidianNoteMeta[]>([]);
  const [mention, setMention] = useState<{ query: string; atStart: number; end: number } | null>(null);
  const [mentionIndex, setMentionIndex] = useState(0);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const requestId = useRef<string | null>(null);
  const nextRequest = useRef(0);

  useEffect(() => {
    let alive = true;
    void remoteAi.settings().then((value) => { if (alive) setAiSettings(value); }, report);
    void remoteAi.colabStatus().then((value) => { if (alive) setColab(value); }, report);
    const captureListener = listen<string>('ai:capture', ({ payload }) => { if (alive) setCapture(payload); }, { target:'rail' });
    const chunkListener = listen<{ requestId: string; text: string }>('ai:chunk', ({ payload }) => {
      if (alive && payload.requestId === requestId.current) setResponse((text) => text + payload.text);
    }, { target:'rail' });
    const settingsListener = listen<AiSettings>('ai:settings', ({ payload }) => {
      if (alive) setAiSettings(payload);
    }, { target:'rail' });
    const colabListener = listen<ColabRuntimeState>('colab:state', ({ payload }) => {
      if (alive) { setColab(payload); setNowMs(Date.now()); }
    }, { target:'rail' });
    const obsidianListener = listen<unknown>('obsidian:changed', () => {
      if (alive) {
        void obsidian.listNotes().then((list) => { if (alive) setVaultNotes(list); }, () => {});
      }
    }, { target:'rail' });
    void captureListener.catch(report);
    void chunkListener.catch(report);
    void settingsListener.catch(report);
    void colabListener.catch(report);
    void obsidianListener.catch(report);
    return () => {
      alive = false;
      void captureListener.then((unlisten) => unlisten(), () => {});
      void chunkListener.then((unlisten) => unlisten(), () => {});
      void settingsListener.then((unlisten) => unlisten(), () => {});
      void colabListener.then((unlisten) => unlisten(), () => {});
      void obsidianListener.then((unlisten) => unlisten(), () => {});
    };
  }, [report]);

  useEffect(() => {
    if (!vaultConfigured) {
      setVaultNotes([]);
      setMention(null);
      return;
    }
    let alive = true;
    void obsidian.listNotes().then((list) => { if (alive) setVaultNotes(list); }, () => {});
    return () => { alive = false; };
  }, [vaultConfigured]);

  useEffect(() => {
    if (colab?.phase !== 'running') return;
    setNowMs(Date.now());
    const interval = window.setInterval(() => setNowMs(Date.now()), 30_000);
    return () => window.clearInterval(interval);
  }, [colab?.phase]);

  const selectProfile = (next: ProfileId) => {
    if (!aiSettings || pending || next === aiSettings.active) return;
    void remoteAi.setActive(next).then(setAiSettings, report);
  };

  const runColab = async (action: 'install' | 'start' | 'stop') => {
    if (runtimeBusy) return;
    setRuntimeBusy(true);
    try {
      const next = action === 'install'
        ? await remoteAi.colabInstallCli()
        : action === 'start'
          ? await remoteAi.colabStart()
          : await remoteAi.colabStop();
      setColab(next);
    } catch (error) { report(error); }
    finally { setRuntimeBusy(false); }
  };

  const runLocalLifecycle = async (action: 'load' | 'unload') => {
    if (localBusy || pending) return;
    setLocalBusy(action === 'unload' ? 'unloading' : 'loading');
    try {
      if (action === 'unload') {
        await remoteAi.unloadLocal();
        notify('Local model offloaded.');
      } else {
        await remoteAi.preloadLocal();
        notify('Local model loaded.');
      }
    } catch (error) { report(error); }
    finally { setLocalBusy(null); }
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!prompt.trim() || pending) return;
    const id = `${Date.now()}-${++nextRequest.current}`;
    requestId.current = id;
    setMention(null);
    setResponse('');
    setPending(true);
    try {
      const answer = await remoteAi.chat({
        prompt, requestId: id, useCapture: Boolean(capture),
        shelfIds: images.flatMap((item) => 'version' in item ? [] : [item.id]),
        mediaItems: images.flatMap((item) => 'version' in item ? [{ id: item.id, version: item.version }] : []),
        obsidianNotes: notes.map((note) => note.relPath),
        includeTodayContext: true,
        todayContext,
        integrationsStatus,
      });
      setResponse(answer);
      setPrompt('');
    } catch (error) { report(error); }
    finally { requestId.current = null; setPending(false); }
  };

  const filteredNotes = mention && vaultConfigured
    ? vaultNotes
      .filter((note) => {
        const q = mention.query.toLowerCase();
        return !q || note.title.toLowerCase().includes(q) || note.relPath.toLowerCase().includes(q);
      })
      .slice(0, 8)
    : [];

  const pickMention = (note: ObsidianNoteMeta) => {
    if (!mention) return;
    attachNote(note);
    const before = prompt.slice(0, mention.atStart);
    const after = prompt.slice(mention.end).replace(/^\s*/, '');
    const nextPrompt = `${before}${after}`;
    setPrompt(nextPrompt);
    setMention(null);
    setMentionIndex(0);
    queueMicrotask(() => {
      const input = textareaRef.current;
      if (input) {
        input.focus();
        input.setSelectionRange(before.length, before.length);
      }
    });
  };

  const isColab = aiSettings?.active === 'colab';
  const isLocal = aiSettings?.active === 'local';
  const isManaged = aiSettings?.colabRuntime.mode !== 'tunnel';
  const phase = colab?.phase ?? 'stopped';
  const gpuLabel = aiSettings?.colabRuntime.gpu ?? colab?.gpu ?? 'L4';
  const elapsedMin = colab?.startedAtMs && phase === 'running'
    ? Math.max(0, Math.floor((nowMs - colab.startedAtMs) / 60_000))
    : null;
  const colabLabel = isManaged
    ? `Colab · ${gpuLabel}${elapsedMin !== null ? ` · ${elapsedMin}m` : ''}`
    : 'Colab · Tunnel';
  const localLabel = aiSettings?.localBackend === 'lmstudio'
    ? 'Local · LM Studio'
    : 'Local · Ollama';
  const localModelName = aiSettings?.local.textModel.trim() || aiSettings?.local.visionModel.trim();
  const canManageLocalOllama = Boolean(
    isLocal
    && aiSettings
    && aiSettings.localBackend === 'ollama'
    && isLocalhostUrl(aiSettings.local.baseUrl)
    && localModelName,
  );

  return (
    <div className="ai-dock">
      <ResponseSheet
        response={response}
        pending={pending}
        vaultConfigured={vaultConfigured}
        dismiss={() => setResponse('')}
        addToToday={addToToday}
        onRefreshToday={onRefreshToday}
        notify={notify}
        report={report}
      />
      <form className="ai-composer" aria-label="Remote AI" data-pending={pending} onSubmit={(event) => { void submit(event); }}>
        {mention && filteredNotes.length > 0 && (
          <div className="obsidian-mention-menu" role="listbox" aria-label="Obsidian notes">
            {filteredNotes.map((note, idx) => (
              <button
                type="button"
                role="option"
                aria-selected={idx === mentionIndex}
                className="obsidian-mention-item"
                key={note.relPath}
                onMouseDown={(event) => { event.preventDefault(); pickMention(note); }}
              >
                <span className="obsidian-mention-title">{note.title}</span>
                <span className="obsidian-mention-path mono">{note.relPath}</span>
              </button>
            ))}
          </div>
        )}
        {aiSettings && (
          <div className="ai-bar">
            <div className="ai-provider-wrap">
              {isColab && isManaged && <i className="ai-dot" data-phase={phase} aria-hidden="true" />}
              {canManageLocalOllama && (
                <i
                  className="ai-dot"
                  data-phase={localModelState === 'loaded' ? 'running' : localModelState === 'loading' ? 'starting' : 'stopped'}
                  aria-hidden="true"
                  title={`Local Ollama model: ${localModelState}`}
                />
              )}
              <select className="ai-provider" aria-label="AI provider" disabled={pending}
                value={aiSettings.active}
                onChange={(event) => {
                  const value = event.target.value;
                  selectProfile(value === 'colab' ? 'colab' : value === 'local' ? 'local' : 'cloud');
                }}>
                <option value="cloud">Cloud</option>
                <option value="local">{localLabel}</option>
                <option value="colab">{colabLabel}</option>
              </select>
            </div>
            {isLocal && (
              <div className="ai-bar-actions">
                <span className="ai-bar-note mono" title={localModelName || 'Set model in Settings → AI'}>
                  {localModelName || 'Set model in Settings'}
                </span>
                {canManageLocalOllama && (
                  localBusy === 'unloading' ? (
                    <button type="button" className="ai-runtime-btn" disabled>Offloading…</button>
                  ) : localBusy === 'loading' || localModelState === 'loading' ? (
                    <button type="button" className="ai-runtime-btn" disabled>Loading…</button>
                  ) : localModelState === 'loaded' || !aiSettings?.localModelAutoLifecycle ? (
                    <button
                      type="button"
                      className="ai-runtime-btn"
                      disabled={pending}
                      title={pending ? 'Wait for the current response to finish' : 'Offload local model from memory'}
                      onClick={() => { void runLocalLifecycle('unload'); }}
                    >Offload</button>
                  ) : (
                    <button
                      type="button"
                      className="ai-runtime-btn"
                      disabled={pending}
                      title="Preload local model into memory"
                      onClick={() => { void runLocalLifecycle('load'); }}
                    >Load</button>
                  )
                )}
              </div>
            )}
            {isColab && isManaged && (
              <div className="ai-bar-actions">
                {colab && !colab.cliInstalled ? (
                  colab.uvAvailable
                    ? <button type="button" className="ai-runtime-btn" disabled={runtimeBusy}
                        onClick={() => { void runColab('install'); }}>Install CLI</button>
                    : <span className="ai-bar-note mono" title="Run: uv tool install google-colab-cli">CLI missing</span>
                ) : phase === 'running' ? (
                  <button type="button" className="ai-runtime-btn" disabled={runtimeBusy || pending}
                    onClick={() => { void runColab('stop'); }}>Stop GPU</button>
                ) : phase === 'starting' ? (
                  <>
                    <span className="ai-bar-note" title={colab?.stage}>{colab?.stage || 'Starting…'}</span>
                    <button type="button" className="ai-runtime-btn" disabled={runtimeBusy}
                      onClick={() => { void runColab('stop'); }}>Stop</button>
                  </>
                ) : phase === 'stopping' ? (
                  <span className="ai-bar-note">Stopping…</span>
                ) : (
                  <button type="button" className="ai-runtime-btn" disabled={runtimeBusy}
                    onClick={() => { void runColab('start'); }}>Start GPU</button>
                )}
              </div>
            )}
          </div>
        )}
        {(capture || images.length > 0 || notes.length > 0) && <div className="ai-attachments">
          {capture && <button type="button" onClick={() => setCapture('')} disabled={pending} title="Remove screenshot">
            <img src={capture} alt="" /> Screenshot <Icon name="close" />
          </button>}
          {notes.map((note) => (
            <button type="button" className="ai-note-chip" key={note.relPath} disabled={pending}
              onClick={() => discardNote(note.relPath)} title={`Remove ${note.relPath}`}>
              <span className="obsidian-badge mono">NOTE</span>
              <span>{note.relPath}</span>
              <Icon name="close" />
            </button>
          ))}
          {images.map((item) => <button type="button" onClick={() => discard(item.id)} key={item.id} disabled={pending}
            title={`Remove ${item.name}`}><span>{item.name}</span><Icon name="close" /></button>)}
        </div>}
        <div className="ai-compose-row">
          <textarea
            ref={textareaRef}
            rows={1}
            aria-label="AI prompt"
            placeholder={vaultConfigured ? 'Ask AI… (@ to attach note)' : 'Ask AI…'}
            value={prompt}
            maxLength={32000}
            onChange={(event) => {
              const next = event.target.value;
              setPrompt(next);
              const hit = vaultConfigured ? matchMention(next, event.target.selectionStart ?? next.length) : null;
              setMention(hit);
              setMentionIndex(0);
              if (hit && vaultNotes.length === 0) {
                void obsidian.listNotes().then(setVaultNotes, () => {});
              }
            }}
            onKeyDown={(event) => {
              if (mention && filteredNotes.length > 0) {
                if (event.key === 'ArrowDown') {
                  event.preventDefault();
                  setMentionIndex((idx) => (idx + 1) % filteredNotes.length);
                  return;
                }
                if (event.key === 'ArrowUp') {
                  event.preventDefault();
                  setMentionIndex((idx) => (idx - 1 + filteredNotes.length) % filteredNotes.length);
                  return;
                }
                if ((event.key === 'Enter' || event.key === 'Tab') && !event.nativeEvent.isComposing) {
                  event.preventDefault();
                  pickMention(filteredNotes[mentionIndex] ?? filteredNotes[0]);
                  return;
                }
                if (event.key === 'Escape') {
                  event.preventDefault();
                  event.stopPropagation();
                  setMention(null);
                  return;
                }
              }
              if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
                event.preventDefault(); event.currentTarget.form?.requestSubmit();
              }
            }} />
          <button className="icon-button" type="button" title={`Capture screen (${shortcuts.capture})`} aria-label="Capture screen for AI"
            disabled={pending} onClick={() => { void remoteAi.capture().catch(report); }}><Icon name="capture" /></button>
          <button className="icon-button" type="submit" title="Send to remote AI" aria-label="Send to remote AI"
            disabled={pending || !prompt.trim()}><Icon name="send" /></button>
        </div>
      </form>
    </div>
  );
}
