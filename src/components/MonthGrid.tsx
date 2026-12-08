import { civilDate, monthDays, moveDay, moveMonth } from '../dates';
import type { CalendarMonth, CalendarSettings } from '../rail';
import { Icon } from './Icon';

const dayLabel = new Intl.DateTimeFormat('en', { weekday: 'short', month: 'short', day: 'numeric' });
const monthLabel = new Intl.DateTimeFormat('en', { month: 'long', year: 'numeric' });
const weekdays = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];

export function DateHeader({ day, today, open, select, toggle }: {
  day: string; today: string; open: boolean; select: (day: string) => void; toggle: () => void;
}) {
  return <div className="date-toolbar">
    <button className="icon-button" aria-label="Previous day" onClick={() => select(moveDay(day, -1))}><Icon name="back" /></button>
    <button className="date-label" aria-expanded={open} onClick={toggle}>{dayLabel.format(civilDate(day))}</button>
    <button className="icon-button" aria-label="Next day" onClick={() => select(moveDay(day, 1))}><Icon name="forward" /></button>
    {day !== today && <button className="quiet-button date-reset" onClick={() => select(today)}>Today</button>}
    <button className="icon-button date-grid-toggle" aria-label="Month picker" aria-expanded={open} onClick={toggle}><Icon name="calendar" /></button>
  </div>;
}

interface MonthProps {
  month: string;
  day: string;
  today: string;
  full: boolean;
  data?: CalendarMonth;
  settings?: CalendarSettings;
  navigate: (month: string) => void;
  select: (day: string) => void;
  openFull: () => void;
}

export function MonthGrid({ month, day, today, full, data, settings, navigate, select, openFull }: MonthProps) {
  const { days } = monthDays(month);
  const canRead = Boolean(data?.calendarAuthorized && settings?.calendarEnabled);
  const events = (data?.events ?? [])
    .filter((event) => canRead && !settings?.hiddenCalendars.includes(event.calendarId))
    .sort((a, b) => Number(b.allDay) - Number(a.allDay) || a.start - b.start);
  const synced = new Set((data?.events ?? []).map(({ id }) => id));

  return <section className="month-view" data-full={full} aria-label="Month calendar">
    <div className="date-toolbar month-toolbar">
      <strong>{monthLabel.format(civilDate(month))}</strong>
      {full ? <button className="quiet-button" onClick={() => select(day)}>Day view</button>
        : <button className="quiet-button" onClick={openFull}>Full month</button>}
      <div className="month-navigation">
        <button className="icon-button" aria-label="Previous month" onClick={() => navigate(moveMonth(month, -1))}><Icon name="back" /></button>
        <button className="icon-button" aria-label="Next month" onClick={() => navigate(moveMonth(month, 1))}><Icon name="forward" /></button>
      </div>
    </div>
    <div className="month-grid">
      {weekdays.map((weekday) => <span className="month-weekday" key={weekday}>{weekday}</span>)}
      {days.map((date) => {
        const start = civilDate(date).getTime();
        const end = civilDate(moveDay(date, 1)).getTime();
        const entries = [
          ...events.filter((event) => event.start < end && Math.max(event.start + 1, event.end) > start)
            .map((event) => ({ key: `apple:${event.id}:${event.start}`, title: event.title })),
          ...(data?.blocks ?? []).filter((block) => block.day === date && (!canRead || !block.eventId || !synced.has(block.eventId)))
            .map((block) => ({ key: `local:${block.id}`, title: block.title })),
        ];
        return <button type="button" className="month-day" key={date} data-outside={date.slice(0, 7) !== month.slice(0, 7)}
          aria-pressed={date === day} aria-current={date === today ? 'date' : undefined}
          aria-label={`${dayLabel.format(civilDate(date))}, ${entries.length} scheduled`}
          title={entries.length ? entries.map(({ title }) => title).join('\n') : undefined}
          onClick={() => select(date)}>
          <span className="month-date">{Number(date.slice(-2))}</span>
          {full ? <span className="month-agenda">
            {entries.slice(0, 3).map((entry) => <span className="month-event" key={entry.key}>{entry.title}</span>)}
            {entries.length > 3 && <span className="month-more">+{entries.length - 3}</span>}
          </span> : <span className="month-density" aria-hidden="true">
            {entries.slice(0, 3).map((entry) => <i key={entry.key} />)}
          </span>}
        </button>;
      })}
    </div>
    {full && settings?.calendarEnabled && data?.calendarAuthorized === false &&
      <p className="shelf-empty">Allow Calendar access in macOS System Settings to see Apple events here.</p>}
  </section>;
}
