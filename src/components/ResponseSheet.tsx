import { useEffect, useState } from 'react';
import { obsidian, shelf, type ParsedObsidianResponse, type RailActionsPlan } from '../rail';
import { Icon } from './Icon';

function stripThinkingForDisplay(raw: string): { text: string; thinking: boolean } {
  let out = '';
  const lower = raw.toLowerCase();
  let cursor = 0;
  let thinking = false;
  while (cursor < raw.length) {
    const relStart = lower.indexOf('<think>', cursor);
    if (relStart === -1) {
      out += raw.slice(cursor);
      break;
    }
    out += raw.slice(cursor, relStart);
    const afterOpen = relStart + 7;
    const relEnd = lower.indexOf('</think>', afterOpen);
    if (relEnd === -1) {
      thinking = true;
      break;
    }
    cursor = relEnd + 8;
  }
  return { text: out.trim(), thinking };
}

function buildActionSelection(plan: RailActionsPlan, skipMemory: boolean): Record<string, boolean> {
  const selected: Record<string, boolean> = {};
  plan.calendar_events.forEach((_, idx) => { selected[`cal:${idx}`] = true; });
  plan.reminders.forEach((_, idx) => { selected[`rem:${idx}`] = true; });
  plan.obsidian_tasks.forEach((_, idx) => { selected[`obs:${idx}`] = true; });
  plan.memory_updates.forEach((_, idx) => { selected[`mem:${idx}`] = !skipMemory; });
  return selected;
}

export function ResponseSheet({
  response,
  pending,
  vaultConfigured,
  dismiss,
  addToToday,
  onRefreshToday,
  notify,
  report,
}: {
  response: string;
  pending: boolean;
  vaultConfigured: boolean;
  dismiss: () => void;
  addToToday: (text: string) => Promise<void>;
  onRefreshToday: () => void;
  notify: (text: string) => void;
  report: (error: unknown) => void;
}) {
  const [parsed, setParsed] = useState<ParsedObsidianResponse>();
  const [applied, setApplied] = useState(false);
  const [actionSelection, setActionSelection] = useState<Record<string, boolean>>({});
  const [actionsApplied, setActionsApplied] = useState<{ touchedObsidian: boolean } | null>(null);
  const [autoSavedMemory, setAutoSavedMemory] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    setApplied(false);
    setActionsApplied(null);
    setAutoSavedMemory(false);
    setActionSelection({});
    if (pending || !response) {
      setParsed(undefined);
      return;
    }
    let alive = true;
    void obsidian.parseResponse(response).then(
      async (result) => {
        if (!alive) return;
        setParsed(result);
        const actions = result.actions;
        if (!actions) return;

        let autoSaved = false;
        if (result.autoSaveMemory && vaultConfigured && actions.memory_updates.length > 0) {
          try {
            await obsidian.applyActions({
              calendar_events: [],
              reminders: [],
              obsidian_tasks: [],
              memory_updates: actions.memory_updates,
            });
            if (!alive) return;
            autoSaved = true;
            setAutoSavedMemory(true);
            notify('Saved learned memory to Obsidian');
          } catch (error) {
            if (alive) report(error);
          }
        }
        setActionSelection(buildActionSelection(actions, autoSaved));
      },
      () => { if (alive) setParsed(undefined); },
    );
    return () => { alive = false; };
  }, [response, pending, vaultConfigured, notify, report]);

  if (!response) return null;

  const live = stripThinkingForDisplay(response);
  const displayText = !pending && parsed ? parsed.cleanText : live.text;
  const preview = parsed?.preview ?? null;
  const actions = parsed?.actions ?? null;

  const selectedActions: RailActionsPlan | null = actions ? {
    calendar_events: actions.calendar_events.filter((_, idx) => actionSelection[`cal:${idx}`]),
    reminders: actions.reminders.filter((_, idx) => actionSelection[`rem:${idx}`]),
    obsidian_tasks: actions.obsidian_tasks.filter((_, idx) => actionSelection[`obs:${idx}`]),
    memory_updates: actions.memory_updates.filter((_, idx) => actionSelection[`mem:${idx}`]),
  } : null;

  const selectedCount = selectedActions
    ? selectedActions.calendar_events.length
      + selectedActions.reminders.length
      + selectedActions.obsidian_tasks.length
      + selectedActions.memory_updates.length
    : 0;

  const onlyMemorySelected = Boolean(
    selectedActions
    && selectedActions.memory_updates.length > 0
    && selectedActions.calendar_events.length === 0
    && selectedActions.reminders.length === 0
    && selectedActions.obsidian_tasks.length === 0,
  );

  const applyEdit = async () => {
    if (!parsed?.plan || busy) return;
    setBusy(true);
    try {
      await obsidian.applyEdit(parsed.plan);
      setApplied(true);
      notify(`Updated ${parsed.plan.target_path}`);
    } catch (error) { report(error); }
    finally { setBusy(false); }
  };

  const undoEdit = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const restored = await obsidian.undoEdit();
      setApplied(false);
      setActionsApplied(null);
      setAutoSavedMemory(false);
      notify(`Reverted ${restored}`);
    } catch (error) { report(error); }
    finally { setBusy(false); }
  };

  const applyActions = async () => {
    if (!selectedActions || selectedCount === 0 || busy) return;
    setBusy(true);
    try {
      const res = await obsidian.applyActions(selectedActions);
      setActionsApplied({ touchedObsidian: res.touchedObsidian });
      if (res.touchedToday) onRefreshToday();
      notify(res.summaries[0] || `Applied ${res.appliedCount} action(s)`);
    } catch (error) { report(error); }
    finally { setBusy(false); }
  };

  const appendDaily = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const result = await obsidian.appendDailyNote(displayText || response);
      notify(`${result.created ? 'Created' : 'Appended to'} ${result.relPath}`);
    } catch (error) { report(error); }
    finally { setBusy(false); }
  };

  const toggleAction = (key: string) => {
    setActionSelection((current) => ({ ...current, [key]: !current[key] }));
  };

  const disabled = pending || busy;

  return (
    <section className="ai-response" aria-label="AI response">
      <header>
        <span>{pending && live.thinking ? 'Thinking…' : 'Response'}</span>
        <button type="button" className="icon-button" aria-label="Dismiss response"
          onClick={dismiss} disabled={disabled}><Icon name="close" /></button>
      </header>
      {(displayText || (pending && !live.thinking)) && (
        <pre tabIndex={0}>{displayText || (live.thinking ? '' : response)}</pre>
      )}
      {!pending && parsed?.actionsError && !actions && (
        <div className="obsidian-diff-error" role="status">
          <strong>Actions skipped</strong>
          <p>{parsed.actionsError}</p>
        </div>
      )}
      {!pending && actions && (
        <div className="rail-actions-card" aria-label="Proposed Rail actions">
          <div className="rail-actions-header">
            <span>Proposed Actions</span>
            {autoSavedMemory && <span className="obsidian-badge mono">MEMORY SAVED</span>}
          </div>
          <div className="rail-actions-list">
            {actions.calendar_events.map((item, idx) => (
              <label className="rail-action-row" key={`cal:${idx}`}>
                <input type="checkbox" checked={Boolean(actionSelection[`cal:${idx}`])}
                  disabled={disabled || Boolean(actionsApplied)}
                  onChange={() => toggleAction(`cal:${idx}`)} />
                <span className="rail-action-tag mono" data-kind="cal">CAL</span>
                <span className="rail-action-body">
                  <span className="rail-action-title">{item.title}</span>
                  <span className="rail-action-meta mono">{item.date || 'Today'} {item.start_time} · {item.duration_mins}m</span>
                </span>
              </label>
            ))}
            {actions.reminders.map((item, idx) => (
              <label className="rail-action-row" key={`rem:${idx}`}>
                <input type="checkbox" checked={Boolean(actionSelection[`rem:${idx}`])}
                  disabled={disabled || Boolean(actionsApplied)}
                  onChange={() => toggleAction(`rem:${idx}`)} />
                <span className="rail-action-tag mono" data-kind="task">TASK</span>
                <span className="rail-action-body">
                  <span className="rail-action-title">{item.title}</span>
                  <span className="rail-action-meta mono">{item.due_date || 'Today'} · {item.duration_mins}m</span>
                </span>
              </label>
            ))}
            {actions.obsidian_tasks.map((item, idx) => (
              <label className="rail-action-row" key={`obs:${idx}`}>
                <input type="checkbox" checked={Boolean(actionSelection[`obs:${idx}`])}
                  disabled={disabled || Boolean(actionsApplied)}
                  onChange={() => toggleAction(`obs:${idx}`)} />
                <span className="rail-action-tag mono" data-kind="note">NOTE</span>
                <span className="rail-action-body">
                  <span className="rail-action-title">{item.content}</span>
                  <span className="rail-action-meta mono">{item.target || 'daily_note'}</span>
                </span>
              </label>
            ))}
            {actions.memory_updates.map((item, idx) => (
              <label className="rail-action-row" key={`mem:${idx}`}>
                <input type="checkbox" checked={Boolean(actionSelection[`mem:${idx}`])}
                  disabled={disabled || Boolean(actionsApplied) || autoSavedMemory}
                  onChange={() => toggleAction(`mem:${idx}`)} />
                <span className="rail-action-tag mono" data-kind="mem">MEM</span>
                <span className="rail-action-body">
                  <span className="rail-action-title">{item.content}</span>
                  <span className="rail-action-meta mono">{item.heading || '## Notes & Facts'}</span>
                </span>
              </label>
            ))}
          </div>
        </div>
      )}
      {!pending && parsed?.parseError && !preview && (
        <div className="obsidian-diff-error" role="status">
          <strong>Note patch skipped</strong>
          <p>{parsed.parseError}</p>
        </div>
      )}
      {!pending && preview && (
        <div className="obsidian-diff-card" aria-label="Obsidian note diff preview">
          <div className="obsidian-diff-header">
            <div className="obsidian-diff-target">
              <span className="obsidian-badge mono">NOTE</span>
              <span className="mono" title={preview.targetPath}>{preview.targetPath}</span>
            </div>
            <div className="obsidian-diff-stats mono">
              <span className="diff-add-count">+{preview.addedLines}</span>
              <span className="diff-remove-count">-{preview.removedLines}</span>
            </div>
          </div>
          <div className="obsidian-diff-meta">
            <span>{preview.operationLabels.join(' · ')}</span>
            {preview.summary && <span className="obsidian-diff-summary">{preview.summary}</span>}
          </div>
          <div className="obsidian-diff-lines mono" tabIndex={0}>
            {preview.diff.map((line, idx) => (
              <div className="obsidian-diff-line" data-kind={line.kind} key={idx}>
                <span className="diff-gutter" aria-hidden="true">
                  {line.kind === 'add' ? '+' : line.kind === 'remove' ? '-' : ' '}
                </span>
                <span>{line.text || ' '}</span>
              </div>
            ))}
          </div>
        </div>
      )}
      <footer>
        {!pending && actions && (
          actionsApplied ? (
            actionsApplied.touchedObsidian ? (
              <button type="button" className="ai-secondary-btn" disabled={disabled}
                onClick={() => { void undoEdit(); }}>Undo Obsidian</button>
            ) : (
              <span className="ai-bar-note mono">Applied</span>
            )
          ) : selectedCount > 0 ? (
            <button type="button" className="ai-primary-btn" disabled={disabled}
              onClick={() => { void applyActions(); }}>
              {onlyMemorySelected ? 'Save to Memory' : 'Apply Actions'}
            </button>
          ) : autoSavedMemory ? (
            <button type="button" className="ai-secondary-btn" disabled={disabled}
              onClick={() => { void undoEdit(); }}>Undo Memory</button>
          ) : null
        )}
        {!pending && preview && (
          applied ? (
            <button type="button" className="ai-secondary-btn" disabled={disabled}
              onClick={() => { void undoEdit(); }}>Undo Edit</button>
          ) : (
            <button type="button" className="ai-primary-btn" disabled={disabled}
              onClick={() => { void applyEdit(); }}>Apply to Note</button>
          )
        )}
        {!pending && vaultConfigured && (
          <button type="button" disabled={disabled}
            onClick={() => { void appendDaily(); }}>Append to Daily Note</button>
        )}
        <button type="button" disabled={disabled}
          onClick={() => { void shelf.copyText(displayText || response).catch(report); }}>Copy</button>
        <button type="button" disabled={disabled}
          onClick={() => { void shelf.saveText(displayText || response).catch(report); }}>Save to Shelf</button>
        <button type="button" disabled={disabled}
          onClick={() => { void addToToday((displayText || response).slice(0, 500)).catch(report); }}>Add to Today</button>
      </footer>
    </section>
  );
}
