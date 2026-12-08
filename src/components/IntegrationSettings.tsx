import { listen } from '@tauri-apps/api/event';
import { useCallback, useEffect, useState } from 'react';
import { formatDisplayPath, keyStoreName } from '../platform';
import {
  calendar, isLocalhostUrl, obsidian, remoteAi, type AiSettings, type CalendarList, type CalendarSettings,
  type ColabConfig, type ColabGpu, type ColabRuntimeState, type LocalBackend,
  type ObsidianSettings, type ProfileId,
} from '../rail';
import { Icon } from './Icon';

const LOCAL_DEFAULT_URL: Record<LocalBackend, string> = {
  ollama: 'http://127.0.0.1:11434/v1',
  lmstudio: 'http://127.0.0.1:1234/v1',
};

const GPU_DEFAULT_MODEL: Record<ColabGpu, string> = {
  T4: 'qwen2.5vl:7b',
  L4: 'gemma3:12b',
  A100: 'gemma3:27b',
  H100: 'gemma3:27b',
};
const PRESET_MODELS = new Set(Object.values(GPU_DEFAULT_MODEL).concat(['qwen2.5vl:7b']));

const defaultCalendar: CalendarSettings = {
  calendarEnabled: false, remindersEnabled: false, hiddenCalendars: [],
  targetCalendar: null, writeEvents: false, writeReminders: false,
};

export function AppleSettings({ calendars, report }: { calendars: CalendarList[]; report: (error: unknown) => void }) {
  const [settings, setSettings] = useState<CalendarSettings>(defaultCalendar);
  const [pending, setPending] = useState(true);
  useEffect(() => {
    let alive = true;
    void calendar.settings().then((value) => { if (alive) setSettings(value); }, report)
      .finally(() => { if (alive) setPending(false); });
    return () => { alive = false; };
  }, [report]);

  const update = (change: Partial<CalendarSettings>) => {
    const next = { ...settings, ...change };
    setPending(true);
    void calendar.save(next).then(() => setSettings(next), report).finally(() => setPending(false));
  };

  return (
    <fieldset className="integration-options" disabled={pending} aria-label="Apple integrations">
      <label className="integration-toggle"><input type="checkbox" checked={settings.calendarEnabled}
        onChange={(event) => update({ calendarEnabled:event.target.checked })} /> Apple Calendar</label>
      {settings.calendarEnabled && (
        <div className="integration-nested">
          {calendars.map((item) => (
            <label className="integration-toggle" key={item.id}>
              <input type="checkbox" checked={!settings.hiddenCalendars.includes(item.id)}
                onChange={(event) => update({ hiddenCalendars: event.target.checked
                  ? settings.hiddenCalendars.filter((id) => id !== item.id) : [...settings.hiddenCalendars, item.id] })} />
              <span>{item.name}</span>
            </label>
          ))}
          <label className="integration-toggle"><input type="checkbox" checked={settings.writeEvents}
            onChange={(event) => update({ writeEvents:event.target.checked })} /> Save time blocks to Calendar</label>
          {settings.writeEvents && <label className="integration-field">Destination calendar
            <select value={settings.targetCalendar ?? ''} onChange={(event) => update({ targetCalendar:event.target.value || null })}>
              <option value="">System default</option>
              {calendars.filter((item) => item.writable).map((item) => <option key={item.id} value={item.id}>{item.name}</option>)}
            </select>
          </label>}
        </div>
      )}
      <label className="integration-toggle"><input type="checkbox" checked={settings.remindersEnabled}
        onChange={(event) => update({ remindersEnabled:event.target.checked })} /> Apple Reminders</label>
      {settings.remindersEnabled && <label className="integration-toggle integration-nested">
        <input type="checkbox" checked={settings.writeReminders}
          onChange={(event) => update({ writeReminders:event.target.checked })} /> Create reminders for new tasks
      </label>}
    </fieldset>
  );
}

export function AiSettingsPanel({ report }: { report: (error: unknown) => void }) {
  const [settings, setSettings] = useState<AiSettings>();
  const [colab, setColab] = useState<ColabRuntimeState>();
  const [selected, setSelected] = useState<ProfileId>('cloud');
  const [key, setKey] = useState('');
  const [removeKey, setRemoveKey] = useState(false);
  const [pending, setPending] = useState(false);
  const [status, setStatus] = useState('');
  const [localModels, setLocalModels] = useState<string[]>([]);

  const fetchLocalModels = useCallback(async (
    baseUrl: string,
    backend: LocalBackend,
    credential: string | undefined,
    reportFailure: boolean,
  ) => {
    try {
      const models = await remoteAi.localModels(baseUrl, backend, credential);
      setLocalModels(models);
      if (reportFailure) {
        setStatus(models.length > 0
          ? `Found ${models.length} model${models.length === 1 ? '' : 's'}.`
          : 'Connected, but no models returned.');
      }
      return models;
    } catch (error) {
      setLocalModels([]);
      if (reportFailure) setStatus(String(error));
      return undefined;
    }
  }, []);

  useEffect(() => {
    let alive = true;
    void remoteAi.settings().then((value) => {
      if (alive) {
        setSettings(value);
        setSelected(value.active);
        if (value.active === 'local') {
          void remoteAi.localModels(value.local.baseUrl, value.localBackend)
            .then((models) => { if (alive) setLocalModels(models); }, () => {});
        }
      }
    }, report);
    void remoteAi.colabStatus().then((value) => {
      if (alive) setColab(value);
    }, report);
    const listenColab = listen<ColabRuntimeState>('colab:state', ({ payload }) => {
      if (alive) setColab(payload);
    }, { target: 'rail' });
    const listenSettings = listen<AiSettings>('ai:settings', ({ payload }) => {
      if (alive) setSettings(payload);
    }, { target: 'rail' });
    void listenColab.catch(report);
    void listenSettings.catch(report);
    return () => {
      alive = false;
      void listenColab.then((unlisten) => unlisten(), () => {});
      void listenSettings.then((unlisten) => unlisten(), () => {});
    };
  }, [report]);

  if (!settings) return <p className="shelf-empty">Loading remote AI settings…</p>;
  const profile = settings[selected];
  const runtime = settings.colabRuntime;
  const isManagedColab = selected === 'colab' && runtime.mode === 'managed';
  const isLocal = selected === 'local';

  const change = (field: 'baseUrl' | 'textModel' | 'visionModel', value: string) => {
    setSettings({ ...settings, [selected]: { ...profile, [field]: value } });
    setStatus('');
  };

  const changeLocalBackend = (backend: LocalBackend) => {
    const currentUrl = settings.local.baseUrl.trim();
    const otherDefault = LOCAL_DEFAULT_URL[backend === 'ollama' ? 'lmstudio' : 'ollama'];
    const nextUrl = !currentUrl || currentUrl === otherDefault
      ? LOCAL_DEFAULT_URL[backend]
      : currentUrl;
    setSettings({
      ...settings,
      localBackend: backend,
      local: { ...settings.local, baseUrl: nextUrl },
    });
    setStatus('');
    const credential = removeKey ? '' : key || undefined;
    void fetchLocalModels(nextUrl, backend, credential, false);
  };

  const changeRuntime = (patch: Partial<ColabConfig>) => {
    const nextRuntime = { ...runtime, ...patch };
    let nextProfile = profile;
    if (patch.gpu) {
      const preset = GPU_DEFAULT_MODEL[patch.gpu];
      const text = !profile.textModel.trim() || PRESET_MODELS.has(profile.textModel.trim())
        ? preset : profile.textModel;
      const vision = !profile.visionModel.trim() || PRESET_MODELS.has(profile.visionModel.trim())
        ? preset : profile.visionModel;
      nextProfile = { ...profile, textModel: text, visionModel: vision };
    }
    setSettings({ ...settings, colabRuntime: nextRuntime, [selected]: nextProfile });
    setStatus('');
  };

  const save = async (test: boolean) => {
    setPending(true);
    setStatus('');
    try {
      const credential = removeKey ? '' : key || undefined;
      const runtimeArg = selected === 'colab' ? runtime : undefined;
      const backendArg = isLocal ? settings.localBackend : undefined;
      if (test) {
        setStatus(`Connected · ${await remoteAi.test(selected, profile, credential, runtimeArg, backendArg)} ms`);
      } else {
        setSettings(await remoteAi.save(
          selected,
          profile,
          credential,
          runtimeArg,
          backendArg,
          settings.localModelAutoLifecycle,
          settings.localModelIdleMinutes,
        ));
        setKey('');
        setRemoveKey(false);
        setStatus('Profile saved.');
      }
    } catch (error) { setStatus(String(error)); }
    finally { setPending(false); }
  };

  const refreshModels = async () => {
    setPending(true);
    setStatus('');
    try {
      const credential = removeKey ? '' : key || undefined;
      const models = await fetchLocalModels(profile.baseUrl, settings.localBackend, credential, true);
      if (models && models.length > 0 && (!profile.textModel.trim() || !profile.visionModel.trim())) {
        setSettings((current) => current ? ({
          ...current,
          local: {
            ...current.local,
            textModel: current.local.textModel.trim() || models[0],
            visionModel: current.local.visionModel.trim() || models[0],
          },
        }) : current);
      }
    } finally { setPending(false); }
  };

  const runColabAction = async (action: 'install' | 'start' | 'stop') => {
    setPending(true);
    setStatus('');
    try {
      if (action === 'install') {
        const next = await remoteAi.colabInstallCli();
        setColab(next);
        setStatus('Colab CLI installed.');
      } else if (action === 'start') {
        const next = await remoteAi.colabStart(runtime, profile.textModel, profile.visionModel);
        setColab(next);
        setStatus(`GPU ready${next.detectedGpu ? ` · ${next.detectedGpu}` : ''}`);
      } else {
        const next = await remoteAi.colabStop();
        setColab(next);
        setStatus('Colab runtime stopped.');
      }
    } catch (error) { setStatus(String(error)); }
    finally { setPending(false); }
  };

  const offloadLocal = async () => {
    setPending(true);
    setStatus('');
    try {
      await remoteAi.unloadLocal();
      setStatus('Local model offloaded from memory.');
    } catch (error) { setStatus(String(error)); }
    finally { setPending(false); }
  };

  const phase = colab?.phase ?? 'stopped';
  const runtimeStatus = colab?.error
    || (phase === 'running'
      ? `Running · ${colab?.detectedGpu ?? runtime.gpu}${colab?.localPort ? ` · :${colab.localPort}` : ''}`
      : colab?.stage || '');

  return (
    <form className="integration-options" onSubmit={(event) => { event.preventDefault(); void save(false); }}>
      <fieldset disabled={pending}>
        <label className="integration-field">Profile
          <select value={selected} onChange={(event) => {
            const next = event.target.value === 'colab'
              ? 'colab'
              : event.target.value === 'local'
                ? 'local'
                : 'cloud';
            setSelected(next);
            setKey(''); setRemoveKey(false); setStatus('');
            if (next === 'local') {
              void fetchLocalModels(settings.local.baseUrl, settings.localBackend, undefined, false);
            }
          }}>
            <option value="cloud">Cloud API</option>
            <option value="local">Local (Ollama / LM Studio)</option>
            <option value="colab">Colab GPU (AI Pro)</option>
          </select>
        </label>
        {isLocal && (
          <label className="integration-field">Server
            <select value={settings.localBackend} onChange={(event) => {
              changeLocalBackend(event.target.value === 'lmstudio' ? 'lmstudio' : 'ollama');
            }}>
              <option value="ollama">Ollama (localhost:11434)</option>
              <option value="lmstudio">LM Studio (localhost:1234)</option>
            </select>
          </label>
        )}
        {selected === 'colab' && (
          <label className="integration-field">Connection
            <select value={runtime.mode} onChange={(event) => {
              changeRuntime({ mode: event.target.value === 'tunnel' ? 'tunnel' : 'managed' });
            }}>
              <option value="managed">Google AI Pro (Colab CLI)</option>
              <option value="tunnel">Manual Tunnel (colab_server.py)</option>
            </select>
          </label>
        )}
        {isManagedColab && (
          <>
            <label className="integration-field">GPU Tier
              <select value={runtime.gpu} onChange={(event) => {
                changeRuntime({ gpu: event.target.value as ColabGpu });
              }}>
                <option value="T4">T4 · 16 GB (lowest CU burn)</option>
                <option value="L4">L4 · 24 GB (balanced)</option>
                <option value="A100">A100 · 40/80 GB (large models)</option>
                <option value="H100">H100 · 80 GB (fastest, high burn)</option>
              </select>
            </label>
            <label className="integration-toggle">
              <input type="checkbox" checked={runtime.highMem}
                onChange={(event) => changeRuntime({ highMem: event.target.checked })} />
              <span>High-RAM runtime</span>
            </label>
            <label className="integration-toggle">
              <input type="checkbox" checked={runtime.stopOnQuit}
                onChange={(event) => changeRuntime({ stopOnQuit: event.target.checked })} />
              <span>Stop Colab GPU on quit</span>
            </label>
          </>
        )}
        {!isManagedColab && (
          <>
            <label className="integration-field">Base URL
              <input type="url" className="mono" value={profile.baseUrl} maxLength={1000}
                placeholder={isLocal
                  ? LOCAL_DEFAULT_URL[settings.localBackend]
                  : selected === 'colab'
                    ? 'https://….trycloudflare.com/v1'
                    : 'https://api.openai.com/v1'}
                onChange={(event) => change('baseUrl', event.target.value)} />
            </label>
            <label className="integration-field">API key
              <input type="password" value={key} autoComplete="off"
                placeholder={profile.hasKey && !removeKey
                  ? `Saved in ${keyStoreName}`
                  : isLocal
                    ? 'Optional (if server requires auth)'
                    : 'Optional'}
                onChange={(event) => { setKey(event.target.value); setRemoveKey(false); }} />
            </label>
            {profile.hasKey && <label className="integration-toggle">
              <input type="checkbox" checked={removeKey} onChange={(event) => { setRemoveKey(event.target.checked); setKey(''); }} /> Remove saved key
            </label>}
            {isLocal && settings.localBackend === 'ollama' && isLocalhostUrl(profile.baseUrl) && (
              <label className="integration-toggle">
                <input
                  type="checkbox"
                  checked={settings.localModelAutoLifecycle}
                  onChange={(event) => {
                    setSettings({ ...settings, localModelAutoLifecycle: event.target.checked });
                    setStatus('');
                  }}
                />
                <span>Auto-unload on sleep / {settings.localModelIdleMinutes}m idle &amp; preload on wake</span>
              </label>
            )}
          </>
        )}
        <label className="integration-field">Text model
          <input type="text" className="mono" value={profile.textModel} onChange={(event) => change('textModel', event.target.value)} />
          {isLocal && localModels.length > 0 && (
            <select aria-label="Detected text models" value="" onChange={(event) => {
              if (event.target.value) change('textModel', event.target.value);
            }}>
              <option value="">Use detected model…</option>
              {localModels.map((model) => <option key={model} value={model}>{model}</option>)}
            </select>
          )}
        </label>
        <label className="integration-field">Vision model
          <input type="text" className="mono" value={profile.visionModel} onChange={(event) => change('visionModel', event.target.value)} />
          {isLocal && localModels.length > 0 && (
            <select aria-label="Detected vision models" value="" onChange={(event) => {
              if (event.target.value) change('visionModel', event.target.value);
            }}>
              <option value="">Use detected model…</option>
              {localModels.map((model) => <option key={model} value={model}>{model}</option>)}
            </select>
          )}
        </label>
        {isManagedColab && colab && !colab.cliInstalled && (
          <div className="integration-actions">
            {colab.uvAvailable
              ? <button type="button" onClick={() => { void runColabAction('install'); }}>Install Colab CLI</button>
              : <p className="integration-status mono">Run: uv tool install google-colab-cli</p>}
            <button type="submit">Save</button>
          </div>
        )}
        {isManagedColab && (!colab || colab.cliInstalled) && (
          <div className="integration-actions">
            {phase === 'running' ? (
              <>
                <button type="button" onClick={() => { void runColabAction('stop'); }}>Stop GPU</button>
                <button type="button" onClick={() => { void save(true); }}>Test</button>
              </>
            ) : phase === 'starting' ? (
              <>
                <button type="button" disabled>Starting…</button>
                <button type="button" onClick={() => { void runColabAction('stop'); }}>Stop GPU</button>
              </>
            ) : phase === 'stopping' ? (
              <button type="button" disabled>Stopping…</button>
            ) : (
              <>
                <button type="button" onClick={() => { void runColabAction('start'); }}>Start GPU</button>
                <button type="submit">Save</button>
              </>
            )}
          </div>
        )}
        {!isManagedColab && (
          <div className="integration-actions">
            <button type="submit">Save profile</button>
            <button type="button" disabled={!isLocal && !profile.baseUrl.trim()} onClick={() => { void save(true); }}>Test connection</button>
            {isLocal && <button type="button" onClick={() => { void refreshModels(); }}>Refresh models</button>}
            {isLocal && settings.localBackend === 'ollama' && isLocalhostUrl(profile.baseUrl) && (
              <button
                type="button"
                disabled={!profile.textModel.trim() && !profile.visionModel.trim()}
                onClick={() => { void offloadLocal(); }}
              >Offload model</button>
            )}
          </div>
        )}
      </fieldset>
      {isManagedColab && runtimeStatus && <p className="integration-status mono" role="status">{runtimeStatus}</p>}
      {status && <p className="integration-status mono" role="status">{status}</p>}
    </form>
  );
}

const defaultObsidian: ObsidianSettings = {
  vaultPath: '',
  dailyNotePattern: '{{YYYY-MM-DD}}.md',
  autoCreateDaily: true,
  memoryNotePath: 'Janus/Memory.md',
  autoSaveMemory: false,
};

export function ObsidianSettingsPanel({ report }: { report: (error: unknown) => void }) {
  const [settings, setSettings] = useState<ObsidianSettings>(defaultObsidian);
  const [pending, setPending] = useState(true);
  const [status, setStatus] = useState('');

  useEffect(() => {
    let alive = true;
    void obsidian.settings().then((value) => { if (alive) setSettings(value); }, report)
      .finally(() => { if (alive) setPending(false); });
    const unlisten = listen<ObsidianSettings>('obsidian:changed', ({ payload }) => {
      if (alive) setSettings(payload);
    }, { target: 'rail' });
    void unlisten.catch(report);
    return () => {
      alive = false;
      void unlisten.then((fn) => fn(), () => {});
    };
  }, [report]);

  const save = (next: ObsidianSettings, message?: string) => {
    setPending(true);
    setStatus('');
    void obsidian.saveSettings(next).then((saved) => {
      setSettings(saved);
      if (message) setStatus(message);
    }, (error) => setStatus(String(error))).finally(() => setPending(false));
  };

  const pickVault = () => {
    setPending(true);
    setStatus('');
    void obsidian.chooseVault().then((saved) => {
      setSettings(saved);
      if (saved.vaultPath) setStatus('Vault linked.');
    }, (error) => setStatus(String(error))).finally(() => setPending(false));
  };

  const shortVault = settings.vaultPath
    ? formatDisplayPath(settings.vaultPath)
    : 'Not linked';

  return (
    <form className="integration-options obsidian-settings" aria-label="Obsidian Vault"
      onSubmit={(event) => { event.preventDefault(); save(settings, 'Saved.'); }}>
      <fieldset disabled={pending}>
        <div className="obsidian-heading">
          <span>Obsidian Vault</span>
          <div className="obsidian-heading-actions">
            {settings.vaultPath && (
              <button type="button" className="icon-button" aria-label="Unlink Obsidian vault"
                title="Unlink vault" onClick={() => save({ ...settings, vaultPath: '' }, 'Vault unlinked.')}>
                <Icon name="close" />
              </button>
            )}
            <button type="button" className="quiet-button" onClick={pickVault}>Choose…</button>
          </div>
        </div>
        <div className="obsidian-vault-path mono" title={settings.vaultPath || 'No vault selected'}>
          {shortVault}
        </div>
        <label className="integration-field">Daily note pattern
          <input type="text" className="mono" value={settings.dailyNotePattern} maxLength={200}
            placeholder="Daily/{{YYYY-MM-DD}}.md"
            onChange={(event) => { setSettings({ ...settings, dailyNotePattern: event.target.value }); setStatus(''); }} />
        </label>
        <label className="integration-toggle">
          <input type="checkbox" checked={settings.autoCreateDaily}
            onChange={(event) => save({ ...settings, autoCreateDaily: event.target.checked })} />
          <span>Auto-create daily note</span>
        </label>
        <label className="integration-field">Memory note path
          <input type="text" className="mono" value={settings.memoryNotePath} maxLength={200}
            placeholder="Janus/Memory.md"
            onChange={(event) => { setSettings({ ...settings, memoryNotePath: event.target.value }); setStatus(''); }} />
        </label>
        <label className="integration-toggle">
          <input type="checkbox" checked={settings.autoSaveMemory}
            onChange={(event) => save({ ...settings, autoSaveMemory: event.target.checked })} />
          <span>Auto-save learned memory</span>
        </label>
        <div className="integration-actions">
          <button type="submit">Save vault</button>
        </div>
      </fieldset>
      {status && <p className="integration-status mono" role="status">{status}</p>}
    </form>
  );
}
