import { invoke } from '@tauri-apps/api/core';

export type OpenMode = 'pull_tab' | 'instant_hover';
export type PanelState = 'collapsed' | 'pull_tab' | 'expanded' | 'pinned';
export type LocalModelState = 'unloaded' | 'loading' | 'loaded';

export interface RailState {
  expanded: boolean;
  pinned: boolean;
  dragging: boolean;
  hoverDelayMs: number;
  openMode: OpenMode;
  panelState: PanelState;
  closeId: number | null;
  reduceMotion: boolean;
  timelineHovered: boolean;
  localModelState: LocalModelState;
}

export type ShelfKind = 'text' | 'image' | 'file' | 'directory' | 'code';

export interface ShelfItem {
  id: number;
  kind: ShelfKind;
  name: string;
  path: string | null;
  text: string | null;
  width: number | null;
  height: number | null;
  isDir: boolean;
  sizeBytes: number | null;
  badge: string | null;
}

export const rail = {
  state: () => invoke<RailState>('rail_state'),
  layout: (layout: 'day' | 'shelf' | 'web' | 'month' | 'music') => invoke<void>('rail_layout', { layout }),
  pin: (pinned: boolean) => invoke<void>('set_pin', { pinned }),
  setHoverDelay: (milliseconds: number) =>
    invoke<void>('set_hover_delay', { milliseconds }),
  setOpenMode: (mode: OpenMode) => invoke<void>('set_open_mode', { mode }),
  expand: () => invoke<void>('expand_panel'),
  interaction: (locked: boolean, editingText: boolean) =>
    invoke<void>('set_interaction_lock', { locked, editingText }),
  finishClose: (id: number) => invoke<void>('finish_panel_close', { id }),
  collapse: () => invoke<void>('collapse'),
  quit: () => invoke<void>('quit'),
};

export const shelf = {
  active: (active: boolean) => invoke<void>('shelf_active', { active }),
  paste: () => invoke<void>('shelf_paste'),
  saveText: (text: string) => invoke<void>('shelf_save_text', { text }),
  copyText: (text: string) => invoke<void>('clipboard_text', { text }),
  list: () => invoke<ShelfItem[]>('shelf_list'),
  preview: (id: number) => invoke<string>('shelf_preview', { id }),
  copy: (id: number) => invoke<void>('shelf_copy', { id }),
  reveal: (id: number) => invoke<void>('shelf_reveal', { id }),
  remove: (id: number) => invoke<void>('shelf_remove', { id }),
};

export interface MediaRef { id: string; version: string }
export interface RecentMedia extends MediaRef {
  name: string;
  kind: 'image' | 'video';
  timestamp: number;
}
export interface RecentMediaList { items: RecentMedia[]; unavailableFolders: string[] }
export interface MediaThumbnail { src: string; width: number; height: number; durationMs: number }
export type ImageAttachment = Pick<ShelfItem, 'id' | 'name'> | Pick<RecentMedia, 'id' | 'name' | 'version'>;

export const media = {
  folders: () => invoke<string[]>('media_folders'),
  choose: () => invoke<string[]>('media_choose_folders'),
  removeFolder: (path: string) => invoke<string[]>('media_remove_folder', { path }),
  list: () => invoke<RecentMediaList>('media_list'),
  thumbnail: (item: MediaRef) => invoke<MediaThumbnail>('media_thumbnail', { item }),
  copy: (item: MediaRef) => invoke<void>('media_copy', { item }),
  reveal: (item: MediaRef) => invoke<void>('media_reveal', { item }),
  trash: (item: MediaRef) => invoke<void>('media_trash', { item }),
  armDrag: (item: MediaRef, x: number, y: number) => invoke<void>('media_arm_drag', { item, x, y }),
};

export interface CalendarSettings {
  calendarEnabled: boolean;
  remindersEnabled: boolean;
  hiddenCalendars: string[];
  targetCalendar: string | null;
  writeEvents: boolean;
  writeReminders: boolean;
}

export interface CalendarEvent {
  id: string;
  title: string;
  start: number;
  end: number;
  allDay: boolean;
  calendarId: string;
  calendarName: string;
  color: string;
  status: number;
  location: string | null;
  url: string | null;
}

export interface CalendarList { id: string; name: string; writable: boolean }
export interface Reminder { id: string; title: string; list: string; due: number | null }
export interface CalendarSnapshot {
  calendars: CalendarList[];
  events: CalendarEvent[];
  reminders: Reminder[];
  calendarAuthorized: boolean;
  remindersAuthorized: boolean;
}

export interface Task { id: number; title: string; duration: number; done: boolean; reminderId: string | null; focusCount: number }
export interface TimeBlock { id: number; title: string; startMinute: number; endMinute: number; eventId: string | null; taskId: number | null }
export interface Day { tasks: Task[]; blocks: TimeBlock[] }
export interface CalendarMonth {
  events: CalendarEvent[];
  blocks: Array<TimeBlock & { day: string }>;
  calendarAuthorized: boolean;
}
export interface ScheduleRequest { day: string; title: string; startMinute: number; endMinute: number; start: number; end: number; taskId?: number }

export interface TaskTarget { title: string; duration: number; taskId?: number }
export interface FocusTimer {
  id: number;
  kind: 'work' | 'break';
  title: string;
  taskId: number | null;
  totalMs: number;
  remainingMs: number;
  endsAt: number | null;
}
export interface FocusNote { id: number; text: string }
export interface FocusState {
  revision: number;
  timer: FocusTimer | null;
  breakOffer: number | null;
  notes: FocusNote[];
  sound: boolean;
}
export type FocusAction =
  | { type: 'start'; title?: string; minutes: number; taskId?: number }
  | { type: 'restoreLegacy'; title: string; ends: number }
  | { type: 'pause' | 'resume' | 'extend' | 'end' | 'startBreak' | 'skipBreak' | 'dismissNote'; id: number }
  | { type: 'park'; id: number; text: string }
  | { type: 'setSound'; enabled: boolean };
export const focusTimer = {
  state: () => invoke<FocusState>('focus_state'),
  act: (action: FocusAction) => invoke<FocusState>('focus_act', { action }),
};

export const calendar = {
  settings: () => invoke<CalendarSettings>('calendar_settings'),
  save: (settings: CalendarSettings) => invoke<void>('calendar_save', { settings }),
  snapshot: (day: string) => invoke<CalendarSnapshot>('calendar_snapshot', { day }),
  month: (startDay: string, endDay: string) => invoke<CalendarMonth>('calendar_month', { startDay, endDay }),
  complete: (id: string) => invoke<void>('reminder_complete', { id }),
};

export const today = {
  list: (day: string) => invoke<Day>('today_list', { day }),
  add: (text: string, duration: number, day: string) => invoke<Task>('today_add', { text, duration, day }),
  complete: (id: number, done: boolean) => invoke<void>('today_complete', { id, done }),
  schedule: (request: ScheduleRequest) => invoke<TimeBlock>('today_schedule', { request }),
};

export interface WebApp {
  id: number; title: string; url: string; mobile: boolean; builtin: boolean;
  signIn: 'discord' | 'spotify' | null;
}
export type WebDraft = Pick<WebApp, 'title' | 'url' | 'mobile'> & { id?: number };
export type BrowserAction = 'back' | 'forward' | 'reload' | 'external' | 'signin';
export const web = {
  list: () => invoke<WebApp[]>('web_apps_list'),
  save: (draft: WebDraft) => invoke<WebApp>('web_app_save', { draft }),
  remove: (id: number) => invoke<void>('web_app_remove', { id }),
  present: (id: number, { x, y, width, height }: DOMRect) =>
    invoke<void>('web_present', { id, bounds: { x, y, width, height } }),
  hide: (id: number) => invoke<void>('web_hide', { id }),
  action: (id: number, action: BrowserAction) => invoke<void>('web_action', { id, action }),
};

export interface SpotifyTrack {
  id: string; title: string; artist: string; album: string; duration: number; artwork: string | null;
}
export interface SpotifyPlayback {
  playing: boolean; position: number; volume: number; track: SpotifyTrack | null;
}
export type MusicState = { status: 'ready'; playback: SpotifyPlayback }
  | { status: 'missing' | 'closed' | 'permissionRequired' | 'permissionDenied' };
export type MusicAction = { type: 'read' | 'connect' | 'playPause' | 'previous' | 'next' }
  | { type: 'seek'; seconds: number } | { type: 'volume'; percent: number };
export type MusicDestination = 'app' | 'download' | 'automation';
export const music = {
  control: (action: MusicAction) => invoke<MusicState>('spotify_music', { action }),
  open: (destination: MusicDestination) => invoke<void>('spotify_open', { destination }),
};

export type ProfileId = 'cloud' | 'colab' | 'local';
export type LocalBackend = 'ollama' | 'lmstudio';

export function isLocalhostUrl(url: string): boolean {
  const trimmed = url.trim();
  if (!trimmed) return true;
  try {
    const host = new URL(trimmed).hostname;
    return host === 'localhost' || host === '127.0.0.1';
  } catch {
    return false;
  }
}
export type ColabMode = 'managed' | 'tunnel';
export type ColabGpu = 'T4' | 'L4' | 'A100' | 'H100';
export interface ColabConfig {
  mode: ColabMode;
  gpu: ColabGpu;
  highMem: boolean;
  sessionName: string;
  stopOnQuit: boolean;
}
export type ColabPhase = 'stopped' | 'starting' | 'running' | 'stopping' | 'error';
export interface ColabRuntimeState {
  cliInstalled: boolean;
  cliPath: string | null;
  uvAvailable: boolean;
  phase: ColabPhase;
  stage: string;
  gpu: ColabGpu;
  detectedGpu: string | null;
  highMem: boolean;
  sessionName: string;
  localPort: number | null;
  activeModels: string[];
  startedAtMs: number | null;
  error: string | null;
}
export interface AiProfile { baseUrl: string; textModel: string; visionModel: string; hasKey: boolean }
export type AiSettings = Record<ProfileId, AiProfile> & {
  active: ProfileId;
  colabRuntime: ColabConfig;
  localBackend: LocalBackend;
  localModelAutoLifecycle: boolean;
  localModelIdleMinutes: number;
};
export const remoteAi = {
  settings: () => invoke<AiSettings>('ai_settings'),
  save: (
    id: ProfileId,
    profile: AiProfile,
    key?: string,
    colabRuntime?: ColabConfig,
    localBackend?: LocalBackend,
    localModelAutoLifecycle?: boolean,
    localModelIdleMinutes?: number,
  ) => invoke<AiSettings>('ai_save', {
    id, profile, key, colabRuntime, localBackend, localModelAutoLifecycle, localModelIdleMinutes,
  }),
  setActive: (id: ProfileId) => invoke<AiSettings>('ai_set_active', { id }),
  test: (id: ProfileId, profile: AiProfile, key?: string, colabRuntime?: ColabConfig, localBackend?: LocalBackend) =>
    invoke<number>('ai_test', { id, profile, key, colabRuntime, localBackend }),
  localModels: (baseUrl?: string, backend?: LocalBackend, key?: string) =>
    invoke<string[]>('ai_local_models', { baseUrl, backend, key }),
  preloadLocal: () => invoke<LocalModelState>('ai_preload_local'),
  unloadLocal: () => invoke<LocalModelState>('ai_unload_local'),
  colabStatus: () => invoke<ColabRuntimeState>('colab_status'),
  colabInstallCli: () => invoke<ColabRuntimeState>('colab_install_cli'),
  colabStart: (runtime?: ColabConfig, textModel?: string, visionModel?: string) =>
    invoke<ColabRuntimeState>('colab_start', { runtime, textModel, visionModel }),
  colabStop: () => invoke<ColabRuntimeState>('colab_stop'),
  capture: () => invoke<void>('capture_screen'),
  chat: (request: {
    prompt: string;
    requestId: string;
    useCapture: boolean;
    shelfIds: number[];
    mediaItems: MediaRef[];
    obsidianNotes?: string[];
    includeTodayContext?: boolean;
    todayContext?: TodayContextSnapshot;
    integrationsStatus?: IntegrationsStatus;
  }) => invoke<string>('ai_chat', { request }),
};

export interface TodayTaskContext {
  id: string;
  title: string;
  durationMins: number;
  status: string;
  source: string;
}
export interface TodayScheduleContext {
  start: string;
  end: string;
  title: string;
}
export interface TodayContextSnapshot {
  tasks: TodayTaskContext[];
  schedule: TodayScheduleContext[];
}

export interface IntegrationsStatus {
  obsidianLinked: boolean;
  obsidianVaultName?: string;
  obsidianDailyNotePattern?: string;
  obsidianMemoryNotePath?: string;
  calendarSyncEnabled: boolean;
  remindersSyncEnabled: boolean;
}

export interface ObsidianSettings {
  vaultPath: string;
  dailyNotePattern: string;
  autoCreateDaily: boolean;
  memoryNotePath: string;
  autoSaveMemory: boolean;
}
export interface ObsidianNoteMeta {
  relPath: string;
  title: string;
  updatedAt: number;
}
export type ObsidianEditOp =
  | { op: 'append_end'; content: string }
  | { op: 'append_under_heading'; heading: string; content: string }
  | { op: 'replace_exact'; search: string; replace: string };
export interface ObsidianEditPlan {
  target_path: string;
  summary: string;
  operations: ObsidianEditOp[];
}
export interface DiffLine {
  kind: 'context' | 'add' | 'remove';
  text: string;
}
export interface ObsidianEditPreview {
  targetPath: string;
  summary: string;
  operationLabels: string[];
  diff: DiffLine[];
  addedLines: number;
  removedLines: number;
}
export interface RailCalendarEventAction {
  title: string;
  date: string;
  start_time: string;
  duration_mins: number;
}
export interface RailReminderAction {
  title: string;
  duration_mins: number;
  due_date?: string | null;
}
export interface RailObsidianTaskAction {
  content: string;
  target: string;
}
export interface RailMemoryUpdateAction {
  heading: string;
  content: string;
}
export interface RailActionsPlan {
  calendar_events: RailCalendarEventAction[];
  reminders: RailReminderAction[];
  obsidian_tasks: RailObsidianTaskAction[];
  memory_updates: RailMemoryUpdateAction[];
}
export interface RailActionsResult {
  appliedCount: number;
  summaries: string[];
  touchedObsidian: boolean;
  touchedToday: boolean;
}
export interface ParsedObsidianResponse {
  cleanText: string;
  plan: ObsidianEditPlan | null;
  preview: ObsidianEditPreview | null;
  parseError: string | null;
  actions: RailActionsPlan | null;
  actionsError: string | null;
  autoSaveMemory: boolean;
}
export interface DailyAppendResult {
  relPath: string;
  created: boolean;
}

export const obsidian = {
  settings: () => invoke<ObsidianSettings>('obsidian_settings'),
  saveSettings: (settings: ObsidianSettings) => invoke<ObsidianSettings>('obsidian_save_settings', { settings }),
  chooseVault: () => invoke<ObsidianSettings>('obsidian_choose_vault'),
  listNotes: () => invoke<ObsidianNoteMeta[]>('obsidian_list_notes'),
  readNote: (relPath: string) => invoke<string>('read_obsidian_note', { relPath }),
  resolvePath: (path: string) => invoke<ObsidianNoteMeta | null>('obsidian_resolve_path', { path }),
  parseResponse: (response: string) => invoke<ParsedObsidianResponse>('obsidian_parse_response', { response }),
  previewEdit: (plan: ObsidianEditPlan) => invoke<ObsidianEditPreview>('preview_obsidian_edit', { plan }),
  applyEdit: (plan: ObsidianEditPlan) => invoke<ObsidianEditPreview>('apply_obsidian_edit', { plan }),
  undoEdit: () => invoke<string>('undo_obsidian_edit'),
  appendDailyNote: (content: string) => invoke<DailyAppendResult>('obsidian_append_daily_note', { content }),
  applyActions: (actions: RailActionsPlan) => invoke<RailActionsResult>('rail_apply_actions', { actions }),
};
