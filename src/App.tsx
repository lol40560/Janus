import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { EdgeTimeline, type TimelineBlock } from './components/EdgeTimeline';
import { AiComposer } from './components/AiComposer';
import { TodayTab } from './components/TodayTab';
import { Icon } from './components/Icon';
import { SettingsPopover, type Theme } from './components/SettingsPopover';
import { ShelfTab } from './components/ShelfTab';
import { DateHeader, MonthGrid } from './components/MonthGrid';
import { WebDrawer } from './components/WebDrawer';
import { MusicTab } from './components/MusicTab';
import { InterruptionParking, ParkedThoughts, QuickFocus } from './components/FocusTimer';
import { PullTab } from './components/PullTab';
import { civilDate, dayKey, monthDays, monthKey } from './dates';
import { calendar, focusTimer, obsidian, rail, shelf, today, type CalendarEvent, type CalendarSettings,
  type CalendarMonth, type CalendarSnapshot, type Day, type ImageAttachment, type IntegrationsStatus,
  type ObsidianNoteMeta, type ObsidianSettings, type PanelState, type RailState, type ShelfItem,
  type TodayContextSnapshot, type FocusAction, type FocusNote, type FocusState, type TaskTarget } from './rail';

const textInput = [
  'textarea', 'input:not([type])', 'input[type="text"]', 'input[type="search"]',
  'input[type="email"]', 'input[type="password"]', 'input[type="url"]', 'input[type="tel"]',
  'input[type="number"]', 'input[type="time"]', '[contenteditable]:not([contenteditable="false"])',
].join(',');

function textEditor(target: EventTarget | null) {
  if (!(target instanceof HTMLElement)) return null;
  const editor = target.closest<HTMLElement>(textInput);
  if (editor instanceof HTMLInputElement || editor instanceof HTMLTextAreaElement) {
    return editor.matches(':disabled, [readonly]') ? null : editor;
  }
  return target.isContentEditable ? editor : null;
}

type Interaction = 'settings' | 'text' | 'taskDrag' | 'focusPicker' | 'musicConsent';

function mergeShelf(current: ShelfItem[], incoming: ShelfItem[]) {
  const byId = new Map(current.map((item) => [item.id, item]));
  for (const item of incoming) byId.set(item.id, item);
  return [...byId.values()].sort((a, b) => b.id - a.id);
}

const emptyCalendar: CalendarSnapshot = {
  calendars: [], events: [], reminders: [], calendarAuthorized: true, remindersAuthorized: true,
};
const emptyQueue: Day = { tasks: [], blocks: [] };
const tabs = { Today: 'day', Shelf: 'shelf', Web: 'web', Cal: 'month', Music: 'music' } as const;
type View = keyof typeof tabs;
function legacyFocus(): Extract<FocusAction, { type: 'restoreLegacy' }> | undefined {
  try {
    const raw = localStorage.getItem('rail-focus');
    const session = raw ? JSON.parse(raw) : null;
    if (typeof session?.title === 'string' && Number.isSafeInteger(session.ends) && session.ends > Date.now()) {
      return { type: 'restoreLegacy', title: session.title, ends: session.ends };
    }
  } catch { /* A corrupt saved session is treated as ended. */ }
}

function atMinute(day: string, minute: number) {
  const date = civilDate(day);
  date.setMinutes(minute);
  return date.getTime();
}

function minuteOf(time: number, day: string) {
  if (time <= atMinute(day, 0)) return 0;
  if (time >= atMinute(day, 1440)) return 1440;
  const date = new Date(time);
  return date.getHours() * 60 + date.getMinutes() + date.getSeconds() / 60;
}

function formatMinuteHhmm(minute: number) {
  const clamped = Math.max(0, Math.min(1440, Math.round(minute)));
  const hh = Math.floor(clamped / 60);
  const mm = clamped % 60;
  return `${String(hh).padStart(2, '0')}:${String(mm).padStart(2, '0')}`;
}

export function App() {
  const [state, setState] = useState<RailState>();
  const [panelState, setPanelState] = useState<PanelState>('collapsed');
  const [items, setItems] = useState<ShelfItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [readyToSlide, setReadyToSlide] = useState(false);
  const [theme, setTheme] = useState<Theme>(() =>
    localStorage.getItem('rail-appearance') === 'light' ? 'light' : 'dark',
  );
  const [tab, setTab] = useState<View>('Today');
  const [currentDay, setCurrentDay] = useState(() => dayKey());
  const [pickedDay, setPickedDay] = useState<string>();
  const day = pickedDay ?? currentDay;
  const [openMonth, setOpenMonth] = useState(false);
  const [pickedMonth, setPickedMonth] = useState<string>();
  const month = pickedMonth ?? monthKey(day);
  const [daily, setDaily] = useState<{ day: string; data: Day }>();
  const [appleDaily, setAppleDaily] = useState<{ day: string; data: CalendarSnapshot }>();
  const [monthly, setMonthly] = useState<{ month: string; data: CalendarMonth }>();
  const [revision, setRevision] = useState(0);
  const [resumeWeb, setResumeWeb] = useState(0);
  const [focus, setFocus] = useState<FocusState>();
  const [quickFocus, setQuickFocus] = useState<'pointer' | 'keyboard'>();
  const timer = focus?.timer ?? null;
  const queue = daily?.day === day ? daily.data : emptyQueue;
  const apple = appleDaily?.day === day ? appleDaily.data : emptyCalendar;
  const [appleSettings, setAppleSettings] = useState<CalendarSettings>();
  const [eventDetail, setEventDetail] = useState<{ title: string; detail: string }>();
  const [schedule, setSchedule] = useState<TaskTarget>();
  const [attachments, setAttachments] = useState<ImageAttachment[]>([]);
  const [obsidianNotes, setObsidianNotes] = useState<ObsidianNoteMeta[]>([]);
  const [obsidianSettings, setObsidianSettings] = useState<ObsidianSettings>();
  const obsidianVaultPath = obsidianSettings?.vaultPath.trim() ?? '';
  const [scheduleTime, setScheduleTime] = useState('09:00');
  const [notice, setNotice] = useState('');
  const shell = useRef<HTMLElement>(null);
  const interactions = useRef(new Set<Interaction>());
  const report = useCallback((error: unknown) => setNotice(String(error)), []);
  const acceptFocus = useCallback((snapshot: FocusState) => {
    setFocus((current) => current && current.revision > snapshot.revision ? current : snapshot);
  }, []);
  const applyFocus = useCallback(async (action: FocusAction) => {
    acceptFocus(await focusTimer.act(action));
  }, [acceptFocus]);
  const focusAction = (action: FocusAction) => { void applyFocus(action).catch(report); };
  const attachImage = (item: ImageAttachment) => {
    const existing = attachments.find(({ id }) => id === item.id);
    if (existing && (!('version' in item) || ('version' in existing && existing.version === item.version))) return;
    if (attachments.length >= 4 && !existing) {
      setNotice('Up to four images can be attached.');
      return;
    }
    setAttachments((current) => [...current.filter(({ id }) => id !== item.id), item]);
  };
  const attachObsidianNote = useCallback((note: ObsidianNoteMeta) => {
    setObsidianNotes((current) => {
      if (current.some((item) => item.relPath === note.relPath)) return current;
      if (current.length >= 3) {
        setNotice('Up to three Obsidian notes can be attached.');
        return current;
      }
      return [...current, note];
    });
  }, []);
  const attachShelfMarkdown = useCallback((item: ShelfItem) => {
    if (!item.path) return;
    void obsidian.resolvePath(item.path).then((resolved) => {
      if (resolved) {
        attachObsidianNote(resolved);
        setNotice(`Attached ${resolved.relPath}`);
      } else {
        setNotice('Markdown file is outside the configured Obsidian vault.');
      }
    }, report);
  }, [attachObsidianNote, report]);

  const refresh = useCallback(() => setRevision((value) => value + 1), []);

  useEffect(() => {
    const checkDate = () => setCurrentDay(dayKey());
    const clock = window.setInterval(checkDate, 15_000);
    window.addEventListener('focus', checkDate);
    return () => { window.removeEventListener('focus', checkDate); window.clearInterval(clock); };
  }, []);

  useEffect(() => {
    let live = true;
    const fail = (error: unknown) => { if (live) report(error); };
    void today.list(day).then((data) => { if (live) setDaily({ day, data }); }, fail);
    void calendar.snapshot(day).then((data) => { if (live) setAppleDaily({ day, data }); }, fail);
    void calendar.settings().then((settings) => { if (live) setAppleSettings(settings); }, fail);
    return () => { live = false; };
  }, [day, revision, report]);

  const loadMonth = tab === 'Cal' || (tab === 'Today' && openMonth);
  useEffect(() => {
    if (!loadMonth) return;
    let live = true;
    const { start, end } = monthDays(month);
    void calendar.month(start, end).then((data) => {
      if (live) setMonthly({ month, data });
    }, report);
    return () => { live = false; };
  }, [loadMonth, month, revision, report]);

  useEffect(() => {
    void shelf.active(tab === 'Shelf').catch(report);
    if (tab !== 'Shelf') return;
    const paste = (event: ClipboardEvent) => {
      if (!shell.current?.contains(document.activeElement) || textEditor(document.activeElement)) return;
      event.preventDefault();
      void shelf.paste().catch(report);
    };
    window.addEventListener('paste', paste);
    return () => window.removeEventListener('paste', paste);
  }, [tab, report]);

  const updateInteraction = useCallback((source: Interaction, active: boolean) => {
    const sources = interactions.current;
    const wasLocked = sources.size > 0;
    const wasEditing = sources.has('text');
    if (active) sources.add(source);
    else sources.delete(source);
    const locked = sources.size > 0;
    const editingText = sources.has('text');
    if (wasLocked !== locked || wasEditing !== editingText) {
      void rail.interaction(locked, editingText).catch(report);
    }
  }, [report]);

  const toggleSettings = useCallback((open: boolean) => {
    updateInteraction('settings', open);
    setSettingsOpen(open);
  }, [updateInteraction]);

  const holdForMusicConsent = useCallback((active: boolean) => {
    updateInteraction('musicConsent', active);
  }, [updateInteraction]);

  const openQuickFocus = useCallback((source: 'pointer' | 'keyboard') => {
    updateInteraction('focusPicker', true);
    toggleSettings(false);
    setTab('Today');
    setQuickFocus(source);
  }, [toggleSettings, updateInteraction]);

  const closeQuickFocus = useCallback(() => {
    updateInteraction('focusPicker', false);
    setQuickFocus(undefined);
  }, [updateInteraction]);

  const taskDrag = useCallback((active: boolean) => {
    updateInteraction('taskDrag', active);
  }, [updateInteraction]);

  const expanded = state?.expanded ?? false;
  const reduceMotion = state?.reduceMotion ?? false;
  const presented = expanded && (readyToSlide || reduceMotion);
  const closeId = state?.closeId;
  const [nativeLayout, setNativeLayout] = useState<(typeof tabs)[View]>();

  useLayoutEffect(() => {
    let live = true;
    const layout = tabs[tab];
    void rail.layout(layout).then(() => { if (live) setNativeLayout(layout); }, report);
    return () => { live = false; };
  }, [tab, report]);

  useLayoutEffect(() => {
    if (!expanded) {
      setReadyToSlide(false);
      return;
    }
    if (reduceMotion) return;
    let slideFrame = 0;
    // Let WebKit commit the transparent, offscreen frame before moving the rail.
    const firstFrame = requestAnimationFrame(() => {
      slideFrame = requestAnimationFrame(() => setReadyToSlide(true));
    });
    return () => {
      cancelAnimationFrame(firstFrame);
      cancelAnimationFrame(slideFrame);
    };
  }, [expanded, reduceMotion]);

  useLayoutEffect(() => {
    const node = shell.current;
    if (!node || closeId == null) return;
    let cancelled = false;
    // Flush the new transform, then let WebKit report the actual slide end.
    void getComputedStyle(node).transform;
    const running = node.getAnimations();
    void Promise.allSettled(running.map((animation) => animation.finished)).then(() => {
      if (!cancelled) void rail.finishClose(closeId).catch(report);
    });
    return () => { cancelled = true; };
  }, [closeId, report]);

  useEffect(() => {
    const editorInRail = (target: EventTarget | null) => {
      const editor = textEditor(target);
      return editor && shell.current?.contains(editor) ? editor : null;
    };
    const syncFocus = () => updateInteraction('text', Boolean(editorInRail(document.activeElement)));
    const afterBlur = () => queueMicrotask(syncFocus);
    const leftWindow = () => updateInteraction('text', false);

    const focusOnFirstClick = (event: PointerEvent) => {
      if (event.button !== 0) return;
      const editor = editorInRail(event.target);
      if (!editor) return;
      // A non-key WKWebView may not establish DOM focus on its own. Leave the
      // default pointer action intact so WebKit still places the caret.
      editor.focus({ preventScroll: true });
      if (editorInRail(document.activeElement) === editor) updateInteraction('text', true);
    };

    document.addEventListener('pointerdown', focusOnFirstClick, true);
    document.addEventListener('focusin', syncFocus);
    document.addEventListener('focusout', afterBlur);
    window.addEventListener('blur', leftWindow);
    return () => {
      document.removeEventListener('pointerdown', focusOnFirstClick, true);
      document.removeEventListener('focusin', syncFocus);
      document.removeEventListener('focusout', afterBlur);
      window.removeEventListener('blur', leftWindow);
    };
  }, [updateInteraction]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem('rail-appearance', theme);
  }, [theme]);

  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(''), 5000);
    return () => window.clearTimeout(timer);
  }, [notice]);

  useEffect(() => {
    let disposed = false;
    const remove: UnlistenFn[] = [];
    let calendarTimer: number | undefined;
    const scheduleRefresh = () => {
      window.clearTimeout(calendarTimer);
      calendarTimer = window.setTimeout(refresh, 120);
    };
    const subscribe = async <T,>(event: string, callback: (payload: T) => void) => {
      const unlisten = await listen<T>(event, ({ payload }) => {
        if (!disposed) callback(payload);
      }, { target: 'rail' });
      if (disposed) unlisten();
      else remove.push(unlisten);
    };

    const start = async () => {
      let receivedState = false;
      await Promise.all([
        subscribe<RailState>('rail:state', (next) => {
          receivedState = true;
          setState(next);
          setPanelState(next.panelState);
          if (!next.expanded || next.dragging) {
            toggleSettings(false);
            closeQuickFocus();
          }
          if (next.dragging) setTab('Shelf');
        }),
        subscribe<PanelState>('panel-state-change', setPanelState),
        subscribe<null>('rail:dismiss-popover', () => { toggleSettings(false); closeQuickFocus(); }),
        subscribe<ShelfItem[]>('shelf:ingested', (saved) => {
          setTab('Shelf');
          setItems((current) => mergeShelf(current, saved));
          for (const item of saved) {
            if (item.path && !item.isDir && item.path.toLowerCase().endsWith('.md')) {
              void obsidian.resolvePath(item.path).then((resolved) => {
                if (resolved) attachObsidianNote(resolved);
              }, () => {});
            }
          }
        }),
        subscribe<ObsidianSettings>('obsidian:changed', (next) => {
          setObsidianSettings(next);
          if (!next.vaultPath.trim()) setObsidianNotes([]);
        }),
        subscribe<string>('shelf:error', report),
        subscribe<string>('rail:notice', report),
        subscribe<null>('calendar:changed', scheduleRefresh),
        subscribe<null>('web:resume', () => setResumeWeb((value) => value + 1)),
        subscribe<FocusState>('focus:state', acceptFocus),
        subscribe<null>('focus:task-completed', refresh),
        subscribe<null>('focus:quick-start', () => openQuickFocus('keyboard')),
      ]);
      if (disposed) return;
      const restored = legacyFocus();
      void (restored ? focusTimer.act(restored) : focusTimer.state()).then((snapshot) => {
        if (disposed) return;
        if (snapshot) acceptFocus(snapshot);
        localStorage.removeItem('rail-focus');
      }, (error: unknown) => { if (!disposed) report(error); });
      const [initialState, saved, obsSettings] = await Promise.all([
        rail.state(), shelf.list(), obsidian.settings(),
      ]);
      if (disposed) return;
      setObsidianSettings(obsSettings);
      if (!receivedState) {
        setState(initialState);
        setPanelState(initialState.panelState);
        if (initialState.dragging) setTab('Shelf');
      }
      setItems((current) => mergeShelf(current, saved));
    };
    void start()
      .catch((error: unknown) => { if (!disposed) report(error); })
      .finally(() => { if (!disposed) setLoading(false); });

    return () => {
      disposed = true;
      window.clearTimeout(calendarTimer);
      for (const unlisten of remove) unlisten();
    };
  }, [acceptFocus, closeQuickFocus, openQuickFocus, report, refresh, toggleSettings]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      const editor = textEditor(document.activeElement);
      if (quickFocus) {
        editor?.blur();
        closeQuickFocus();
        return;
      }
      if (editor && interactions.current.has('text')) {
        editor.blur();
        return;
      }
      void rail.collapse().catch(report);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [closeQuickFocus, quickFocus, report]);

  const remindersAvailable = Boolean(appleSettings?.remindersEnabled && apple.remindersAuthorized);
  const eventsAvailable = Boolean(appleSettings?.calendarEnabled && apple.calendarAuthorized);
  const visibleEvents = apple.events.filter((event) => eventsAvailable && !appleSettings?.hiddenCalendars.includes(event.calendarId));
  const syncedEvents = new Set(apple.events.map(({ id }) => id));
  const blocks: TimelineBlock[] = [
    ...queue.blocks.filter((block) => !block.eventId || !eventsAvailable || !syncedEvents.has(block.eventId)).map((block) => ({
      id: `local:${block.id}`, title: block.title, startMinute: block.startMinute, endMinute: block.endMinute,
      taskId: block.taskId ?? undefined, duration: block.endMinute - block.startMinute,
    })),
    ...visibleEvents.filter((event) => !event.allDay).map((event) => ({
      id: `apple:${event.id}:${event.start}`, calendar: true, title: event.title,
      startMinute: minuteOf(event.start, day), endMinute: Math.max(minuteOf(event.start, day) + 1, minuteOf(event.end, day)),
      duration: Math.ceil((event.end - event.start) / 60_000),
      taskId: queue.blocks.find((block) => block.eventId === event.id)?.taskId ?? undefined,
    })).filter((block) => block.startMinute < 1440 && block.endMinute > 0),
  ];

  const linkedReminderIds = new Set(queue.tasks.flatMap((t) => (t.reminderId ? [t.reminderId] : [])));
  const todayContext: TodayContextSnapshot = {
    tasks: [
      ...queue.tasks.filter((t) => !t.done).map((t) => ({
        id: `task:${t.id}`,
        title: t.title,
        durationMins: t.duration,
        status: 'todo',
        source: t.reminderId ? 'reminder' : 'today',
      })),
      ...(remindersAvailable ? apple.reminders : [])
        .filter((r) => !linkedReminderIds.has(r.id))
        .map((r) => ({
          id: `rem:${r.id}`,
          title: r.title,
          durationMins: 30,
          status: 'todo',
          source: 'apple_reminder',
        })),
    ],
    schedule: [...blocks]
      .sort((a, b) => a.startMinute - b.startMinute)
      .map((b) => ({
        start: formatMinuteHhmm(b.startMinute),
        end: formatMinuteHhmm(b.endMinute),
        title: b.title ?? 'Focus',
      })),
  };

  const obsidianVaultName = obsidianVaultPath
    ? obsidianVaultPath.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || obsidianVaultPath
    : undefined;
  const integrationsStatus: IntegrationsStatus | undefined = obsidianSettings && appleSettings ? {
    obsidianLinked: Boolean(obsidianVaultPath),
    ...(obsidianVaultPath ? {
      obsidianVaultName,
      obsidianDailyNotePattern: obsidianSettings.dailyNotePattern || '{{YYYY-MM-DD}}.md',
      obsidianMemoryNotePath: obsidianSettings.memoryNotePath || 'Janus/Memory.md',
    } : {}),
    calendarSyncEnabled: eventsAvailable,
    remindersSyncEnabled: remindersAvailable,
  } : undefined;

  const addTask = async (text: string, duration: number) => {
    await today.add(text, duration, day);
    refresh();
  };

  const addBlock = (task: TaskTarget, startMinute: number) => {
    const endMinute = Math.min(1440, startMinute + task.duration);
    void today.schedule({ day, title: task.title, startMinute, endMinute, taskId: task.taskId,
      start: atMinute(day, startMinute), end: atMinute(day, endMinute),
    }).then(() => {
      setSchedule(undefined);
      refresh();
    }, report);
  };

  const startFocus = (target: TaskTarget) => {
    const minutes = Math.min(720, Math.max(1, Math.round(target.duration || 25)));
    void applyFocus({ type: 'start', title: target.title, taskId: target.taskId, minutes })
      .then(closeQuickFocus, report);
  };
  const startBlockFocus = (block: TimelineBlock) => startFocus({
    title: block.title ?? 'Focus', taskId: block.taskId,
    duration: queue.tasks.find(({ id }) => id === block.taskId)?.duration ?? (block.duration || 25),
  });
  const convertThought = async (note: FocusNote, destination: 'task' | 'shelf' | 'dismiss') => {
    try {
      if (destination === 'task') {
        await today.add(note.text, 25, currentDay);
        refresh();
      } else if (destination === 'shelf') {
        await shelf.saveText(note.text);
      }
      await applyFocus({ type: 'dismissNote', id: note.id });
    } catch (error) { report(error); }
  };

  const showEvent = (event: CalendarEvent) => {
    const period = event.allDay ? 'All day' : new Date(event.start).toLocaleTimeString([], { hour:'2-digit', minute:'2-digit' })
      + '–' + new Date(event.end).toLocaleTimeString([], { hour:'2-digit', minute:'2-digit' });
    setEventDetail({ title:event.title, detail:[period, event.calendarName, event.status === 2 ? 'Tentative' : event.status === 3 ? 'Canceled' : '', event.location, event.url].filter(Boolean).join(' · ') });
  };

  const showBlock = (id: string) => {
    const event = visibleEvents.find((item) => `apple:${item.id}:${item.start}` === id);
    if (event) { showEvent(event); return; }
    const block = queue.blocks.find((item) => `local:${item.id}` === id);
    if (block) setEventDetail({ title:block.title, detail:`${new Date(atMinute(day, block.startMinute)).toLocaleTimeString([], { hour:'2-digit', minute:'2-digit' })}` });
  };

  const chooseTab = (view: View) => {
    if (view !== 'Today') closeQuickFocus();
    setTab(view);
    setEventDetail(undefined);
    setSchedule(undefined);
  };
  const chooseDay = (date: string) => {
    setPickedDay(date === currentDay ? undefined : date);
    setPickedMonth(undefined);
    chooseTab('Today');
  };
  const showMonth = () => {
    if (!openMonth) setPickedMonth(undefined);
    setOpenMonth(!openMonth);
  };
  const monthView = (full: boolean) => <MonthGrid full={full} month={month} day={day} today={currentDay}
    data={monthly?.month === month ? monthly.data : undefined} settings={appleSettings} navigate={setPickedMonth}
    select={(date) => { setOpenMonth(false); chooseDay(date); }} openFull={() => chooseTab('Cal')} />;

  return (
    <>
    <main className="rail-shell" aria-label="Janus" ref={shell} tabIndex={-1}
      inert={!presented} aria-hidden={!presented} data-open={presented}
      data-closing={closeId != null} data-reduce-motion={reduceMotion} data-layout={tabs[tab]}>
      <EdgeTimeline expanded={expanded} presented={presented} day={day} currentDay={currentDay}
        pointerHovered={state?.timelineHovered ?? false} onTaskDragChange={taskDrag}
        focusTimer={timer} quickOpen={Boolean(quickFocus)} onQuickStart={() => quickFocus ? closeQuickFocus() : openQuickFocus('pointer')}
        onFocusAction={focusAction} onBlockFocus={startBlockFocus}
        blocks={blocks} onBlockSelect={showBlock} onSchedule={addBlock} />
      <div className="rail-body">
        <header className="rail-header">
          <nav className="rail-tabs" aria-label="Rail views">
            {(Object.keys(tabs) as View[]).map((item) => <button type="button" key={item} aria-pressed={tab === item}
              onClick={() => { if (item === 'Cal') setPickedMonth(undefined); chooseTab(item); }}>{item}</button>)}
          </nav>
          <div className="rail-tools">
            <button className="icon-button" type="button" disabled={!state}
              aria-label="Keep rail open" aria-pressed={state?.pinned ?? false}
              title={state?.pinned ? 'Unpin rail' : 'Keep rail open'}
              onClick={() => {
                if (state) void rail.pin(!state.pinned).catch(report);
              }}>
              <Icon name="pin" />
            </button>
            <SettingsPopover
              open={settingsOpen}
              setOpen={toggleSettings}
              ready={Boolean(state)}
              theme={theme}
              delay={state?.hoverDelayMs ?? 120}
              openMode={state?.openMode ?? 'pull_tab'}
              onTheme={setTheme}
              onDelay={(delay) => { void rail.setHoverDelay(delay).catch(report); }}
              onOpenMode={(mode) => { void rail.setOpenMode(mode).catch(report); }}
              focusSound={focus?.sound ?? false} setFocusSound={(enabled) => focusAction({ type: 'setSound', enabled })}
              onQuit={() => { void rail.quit().catch(report); }}
              calendars={apple.calendars} report={report}
            />
          </div>
        </header>
        {tab === 'Today' && <DateHeader day={day} today={currentDay} open={openMonth} select={chooseDay} toggle={showMonth} />}
        {tab === 'Today' && openMonth && monthView(false)}
        {tab === 'Today' && quickFocus && <QuickFocus keyboard={quickFocus === 'keyboard'} enabled={!timer}
          start={(minutes) => startFocus({ title: 'Focus', duration: minutes })} close={closeQuickFocus} />}
        {tab === 'Today' && timer?.kind === 'work' && <InterruptionParking key={timer.id}
          park={(text) => applyFocus({ type: 'park', id: timer.id, text })} report={report} />}
        {tab === 'Today' && focus?.breakOffer != null && <div className="focus-row" role="status">
          <span><time className="mono">00:00</time> · Focus complete</span>
          <button type="button" className="quiet-button" onClick={() => {
            if (focus.breakOffer != null) void applyFocus({ type: 'startBreak', id: focus.breakOffer }).then(closeQuickFocus, report);
          }}>5m Break</button>
          <button type="button" className="quiet-button" onClick={() => {
            if (focus.breakOffer != null) focusAction({ type: 'skipBreak', id: focus.breakOffer });
          }}>Skip</button>
        </div>}
        {tab === 'Today' && timer?.kind !== 'work' && <ParkedThoughts notes={focus?.notes ?? []} convert={convertThought} />}
        {eventDetail && <section className="event-detail" aria-label="Time block details">
          <div><strong>{eventDetail.title}</strong><p>{eventDetail.detail}</p></div>
          <button type="button" className="icon-button" aria-label="Close details" onClick={() => setEventDetail(undefined)}><Icon name="close" /></button>
        </section>}
        {tab === 'Today' && schedule && <form className="schedule-form" onSubmit={(event) => {
          event.preventDefault();
          const [hours, minutes] = scheduleTime.split(':').map(Number);
          if (Number.isFinite(hours + minutes)) addBlock(schedule, hours * 60 + minutes);
        }}>
          <label>Start <input type="time" className="mono" value={scheduleTime} required onChange={(event) => setScheduleTime(event.target.value)} /></label>
          <button type="submit">Schedule</button>
          <button type="button" className="icon-button" aria-label="Cancel scheduling" onClick={() => setSchedule(undefined)}><Icon name="close" /></button>
        </form>}
        {tab === 'Today' ? <TodayTab
          tasks={queue.tasks}
          reminders={remindersAvailable ? apple.reminders : []}
          events={visibleEvents} add={addTask}
          complete={(id, done) => { void today.complete(id, done).then(refresh, report); }}
          completeReminder={(id) => { void calendar.complete(id).then(async () => {
            const task = queue.tasks.find((item) => item.reminderId === id);
            if (task) await today.complete(task.id, true);
            refresh();
          }).catch(report); }}
          startFocus={timer ? undefined : startFocus}
          showEvent={showEvent} scheduleTask={setSchedule} report={report}
        /> : tab === 'Shelf' ? <ShelfTab
          items={items}
          loading={loading}
          dragging={state?.dragging ?? false}
          vaultPath={obsidianVaultPath || undefined}
          onCopy={(item) => { void shelf.copy(item.id).then(() => setNotice('Copied to clipboard'), report); }}
          onReveal={(item) => { void shelf.reveal(item.id).catch(report); }}
          onPaste={() => { void shelf.paste().catch(report); }}
          onAttach={attachImage}
          onAttachNote={attachShelfMarkdown}
          onAttachMedia={attachImage}
          report={report}
          notify={setNotice}
          onRemove={(item) => {
            void shelf.remove(item.id).then(() => {
              setItems((current) => current.filter(({ id }) => id !== item.id));
            }, report);
          }}
        /> : tab === 'Cal' ? monthView(true) : tab === 'Music'
          ? <MusicTab active={presented} holdForConsent={holdForMusicConsent} /> : null}
        <WebDrawer active={tab === 'Web'} available={presented && nativeLayout === 'web' && !settingsOpen && !state?.dragging}
          focusId={timer?.kind === 'work' ? timer.id : undefined} resume={resumeWeb} close={() => chooseTab('Today')} report={report} />
        <div className="rail-ai" hidden={tab === 'Web' || tab === 'Music'}>
          <AiComposer
            images={attachments}
            notes={obsidianNotes}
            vaultConfigured={Boolean(obsidianVaultPath)}
            localModelState={state?.localModelState ?? 'unloaded'}
            todayContext={todayContext}
            integrationsStatus={integrationsStatus}
            onRefreshToday={refresh}
            discard={(id) => setAttachments((items) => items.filter((item) => item.id !== id))}
            attachNote={attachObsidianNote}
            discardNote={(relPath) => setObsidianNotes((items) => items.filter((item) => item.relPath !== relPath))}
            addToToday={(text) => addTask(text, 30)}
            notify={setNotice}
            report={report}
          />
        </div>
        <div className="rail-status" role="status">{notice}</div>
      </div>
    </main>
    <PullTab
      visible={panelState === 'pull_tab' && !expanded}
      reduceMotion={reduceMotion}
      focusRunning={Boolean(timer && timer.endsAt !== null)}
      onExpand={() => { void rail.expand().catch(report); }}
    />
    </>
  );
}
