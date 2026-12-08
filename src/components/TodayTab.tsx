import { useState, type FormEvent } from 'react';
import { isWindows } from '../platform';
import type { CalendarEvent, Reminder, Task, TaskTarget } from '../rail';
import { TASK_DRAG_TYPE } from './EdgeTimeline';
import { Icon } from './Icon';

interface Props {
  tasks: Task[];
  reminders: Reminder[];
  events: CalendarEvent[];
  add: (text: string, duration: number) => Promise<void>;
  complete: (id: number, done: boolean) => void;
  completeReminder: (id: string) => void;
  showEvent: (event: CalendarEvent) => void;
  scheduleTask: (task: TaskTarget) => void;
  startFocus?: (task: TaskTarget) => void;
  report: (error: unknown) => void;
}

const eventTime = new Intl.DateTimeFormat([], { hour: '2-digit', minute: '2-digit' });

export function TodayTab({ tasks, reminders, events, add, complete, completeReminder, showEvent, scheduleTask, startFocus, report }: Props) {
  const [text, setText] = useState('');
  const [duration, setDuration] = useState(30);
  const [busy, setBusy] = useState(false);
  const mirrored = new Map(tasks.flatMap((task) => task.reminderId ? [[task.reminderId, task]] : []));
  const listedReminders = new Set(reminders.map(({ id }) => id));

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!text.trim() || busy) return;
    setBusy(true);
    try {
      await add(text.trim(), duration);
      setText('');
    } catch (error) { report(error); }
    finally { setBusy(false); }
  };

  return (
    <section className="today">
      <form className="today-add" onSubmit={(event) => { void submit(event); }}>
        <input type="text" aria-label="Task title" placeholder="+ Add task" maxLength={500}
          value={text} onChange={(event) => setText(event.target.value)} />
        <select aria-label="Task duration" className="mono" value={duration} onChange={(event) => setDuration(Number(event.target.value))}>
          {[15, 30, 45, 60, 90, 120].map((minutes) => <option key={minutes} value={minutes}>{minutes}m</option>)}
        </select>
        <button type="submit" disabled={!text.trim() || busy}>Add</button>
      </form>
      <div className="today-content">
        {events.length > 0 && <div className="all-day">
          {[...events].sort((a, b) => Number(b.allDay) - Number(a.allDay) || a.start - b.start).map((event) =>
            <button type="button" key={`${event.id}:${event.start}`} onClick={() => showEvent(event)}>
            <span>{event.title}</span><span className="item-detail mono">{event.allDay ? 'All day' : eventTime.format(event.start)}</span>
          </button>)}
        </div>}
        <ul aria-label="Today's tasks">
          {[
            ...reminders.map((item) => {
              const linked = mirrored.get(item.id);
              return {
                key: `rem-${item.id}`, title: item.title, duration: linked?.duration ?? 30, done: false,
                taskId: linked?.id, focusCount: linked?.focusCount ?? 0,
                badge: 'REM', detail: item.list, toggle: () => completeReminder(item.id),
              };
            }),
            ...tasks.filter((item) => !item.reminderId || !listedReminders.has(item.reminderId)).map((item) => ({
              key: `task-${item.id}`, title: item.title, duration: item.duration, done: item.done,
              taskId: item.id, focusCount: item.focusCount,
              badge: `${item.duration}m`, detail: undefined, toggle: () => complete(item.id, !item.done),
            })),
          ].map((item) => (
            <li key={item.key} className="task-row" data-done={item.done}
              draggable={!item.done} onDragStart={(event) => {
                event.dataTransfer.effectAllowed = 'copy';
                event.dataTransfer.setData(TASK_DRAG_TYPE, JSON.stringify({ title: item.title, duration: item.duration, taskId: item.taskId }));
              }}>
              <input type="checkbox" checked={item.done} onChange={item.toggle} aria-label={`Complete ${item.title}`} />
              <span title={item.detail ?? item.title} className="item-name">{item.title}</span>
              <span className="task-metrics item-detail mono">
                {item.focusCount > 0 && <span title={`${item.focusCount} completed focus sessions`}
                  aria-label={`${item.focusCount} completed focus sessions`}>{item.focusCount}×</span>}
                {item.badge}
              </span>
              {(startFocus || !item.done) && <div className="task-actions">
                {startFocus && <button type="button" className="icon-button task-play" title="Start focus"
                  aria-label={`Start focus for ${item.title}`} onClick={() => startFocus({
                    title: item.title, duration: item.taskId === undefined ? 25 : item.duration, taskId: item.taskId,
                  })}><Icon name="play" /></button>}
                {!item.done && <button type="button" className="task-schedule" title="Use timeline to select a time"
                  onClick={() => scheduleTask(item)}>Schedule</button>}
              </div>}
            </li>
          ))}
        </ul>
        {!tasks.length && !reminders.length && (
          <p className="shelf-empty">
            {isWindows ? 'Add a task above to plan your day.' : 'Add a task or enable Apple Reminders in Settings.'}
          </p>
        )}
      </div>
    </section>
  );
}
