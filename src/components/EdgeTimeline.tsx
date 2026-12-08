import { useCallback, useEffect, useLayoutEffect, useRef, useState, type DragEvent as ReactDragEvent, type KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { shortcuts } from '../platform';
import type { FocusAction, FocusTimer, TaskTarget } from '../rail';
import { Countdown } from './FocusTimer';
import { Icon } from './Icon';

const HOUR_HEIGHT = 72;
const SLOT_HEIGHT = HOUR_HEIGHT / 4;
const DAY_HEIGHT = HOUR_HEIGHT * 24;
const MANUAL_SCROLL_WINDOW = 120_000;
const DRAG_SCROLL_EDGE = 48;
export const TASK_DRAG_TYPE = 'application/x-edge-rail-task';

const slots = Array.from({ length: 96 }, (_, slot) => slot);
const format = (value: number) => String(value).padStart(2, '0');
const toY = (minute: number) => minute * HOUR_HEIGHT / 60;

export interface TimelineBlock {
  id: string;
  startMinute: number;
  endMinute: number;
  title?: string;
  calendar?: boolean;
  taskId?: number;
  duration?: number;
}

type ScaleProps = {
  now: number | null;
  blocks: readonly TimelineBlock[];
  idle?: boolean;
  scrollTop?: number;
  onBlockSelect?: (id: string) => void;
  onBlockFocus?: (block: TimelineBlock) => void;
  dropMinute?: number | null;
};

function TimelineScale({ now, blocks, idle = false, scrollTop = 0, onBlockSelect, onBlockFocus, dropMinute }: ScaleProps) {
  return (
    <div className="timeline-scale" aria-hidden={idle || undefined} style={{ height: DAY_HEIGHT, top: -scrollTop }}>
      {slots.map((slot) => {
        const hour = slot % 4 === 0;
        if (!hour && idle) return null;
        const kind = hour ? 'hour' : slot % 2 === 0 ? 'half' : 'quarter';
        return (
          <div
            className={`timeline-tick tick--${kind}`}
            data-past={now !== null && slot * 15 < now}
            key={slot}
            style={{ top: slot * SLOT_HEIGHT }}
          >
            {hour && !idle && <span>{format(slot / 4)}:00</span>}
          </div>
        );
      })}
      {blocks.map((block) => {
        const { id, startMinute, endMinute, title, calendar } = block;
        const style = { top: toY(startMinute), height: toY(endMinute - startMinute) };
        return idle ? <div key={id} className="timeline-block" style={style} /> : (
          <div key={id} className="timeline-block" style={style}
            data-calendar={calendar ?? false} data-past={now !== null && endMinute <= now}>
            <button type="button" className="timeline-block-main"
              aria-label={title} title={title} onClick={() => onBlockSelect?.(id)}><span>{title}</span></button>
            {onBlockFocus && <button type="button" className="timeline-block-play"
              aria-label={`Start focus for ${title ?? 'block'}`} title="Start focus"
              onClick={() => onBlockFocus(block)}><Icon name="play" /></button>}
          </div>
        );
      })}
      {dropMinute != null && <div className="timeline-drop" style={{ top: toY(dropMinute) }} />}
      {now !== null && <div className="now-line" style={{ top: toY(now) }} />}
    </div>
  );
}

interface TimelineProps {
  expanded: boolean;
  presented: boolean;
  day: string;
  currentDay: string;
  pointerHovered: boolean;
  focusTimer: FocusTimer | null;
  quickOpen: boolean;
  onQuickStart: () => void;
  onFocusAction: (action: FocusAction) => void;
  onBlockFocus: (block: TimelineBlock) => void;
  blocks?: readonly TimelineBlock[];
  onTaskDragChange: (active: boolean) => void;
  onBlockSelect: (id: string) => void;
  onSchedule: (task: TaskTarget, start: number) => void;
}

const emptyBlocks: readonly TimelineBlock[] = [];

function nowTarget(minute: number, viewportHeight: number) {
  const lastPosition = Math.max(0, DAY_HEIGHT - viewportHeight);
  return Math.max(0, Math.min(lastPosition, toY(minute) - viewportHeight * 0.3));
}

export function EdgeTimeline({ expanded, presented, day, currentDay, pointerHovered, focusTimer, quickOpen, onQuickStart,
  onFocusAction, onBlockFocus, blocks = emptyBlocks, onTaskDragChange, onBlockSelect, onSchedule }: TimelineProps) {
  const [now, setNow] = useState(() => new Date());
  const [viewport, setViewport] = useState({ top: 0, height: 0 });
  const [taskDragging, setTaskDragging] = useState(false);
  const [dropMinute, setDropMinute] = useState<number | null>(null);
  const [peekFor, setPeekFor] = useState<number>();
  const showTimer = Boolean(focusTimer && peekFor !== focusTimer.id && !taskDragging);
  useEffect(() => { if (quickOpen || !expanded) setPeekFor(undefined); }, [expanded, quickOpen]);
  const scroller = useRef<HTMLDivElement>(null);
  const lastManualScroll = useRef(-Infinity);
  const initialPosition = useRef(false);
  const currentMinute = now.getHours() * 60 + now.getMinutes() + now.getSeconds() / 60;
  const isToday = day === currentDay;
  const latestMinute = useRef(currentMinute);
  useLayoutEffect(() => { latestMinute.current = isToday ? currentMinute : 8 * 60; }, [currentMinute, isToday]);

  const trackViewport = useCallback(() => {
    const node = scroller.current;
    if (!node) return;
    const size = { top: Math.max(0, node.scrollTop), height: node.clientHeight };
    setViewport((previous) => previous.top === size.top && previous.height === size.height ? previous : size);
  }, []);

  const markManual = useCallback(() => {
    lastManualScroll.current = performance.now();
  }, []);

  useEffect(() => {
    const node = scroller.current;
    if (!node) return;
    const scroll = (event: WheelEvent) => {
      if (event.ctrlKey || !event.deltaY || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
      event.preventDefault();
      const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? SLOT_HEIGHT
        : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? node.clientHeight : 1;
      markManual();
      node.scrollTop += event.deltaY * unit;
    };
    // Apply deltas to the same scroll view while the timeline width is changing.
    node.addEventListener('wheel', scroll, { passive: false });
    return () => node.removeEventListener('wheel', scroll);
  }, [markManual]);

  useEffect(() => {
    const refresh = () => setNow(new Date());
    const timer = window.setInterval(refresh, 15_000);
    window.addEventListener('focus', refresh);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener('focus', refresh);
    };
  }, []);

  useLayoutEffect(() => {
    initialPosition.current = false;
    lastManualScroll.current = -Infinity;
  }, [day]);

  useLayoutEffect(() => {
    const node = scroller.current;
    if (!node) return;
    const position = (minute: number) => {
      if (node.clientHeight && performance.now() - lastManualScroll.current >= MANUAL_SCROLL_WINDOW) {
        node.scrollTop = nowTarget(minute, node.clientHeight);
        initialPosition.current = true;
      }
      trackViewport();
    };

    if (expanded && isToday) {
      const fresh = new Date();
      latestMinute.current = fresh.getHours() * 60 + fresh.getMinutes() + fresh.getSeconds() / 60;
      setNow(fresh);
    }
    if (!initialPosition.current || expanded) position(latestMinute.current);
    const observer = new ResizeObserver(() => {
      if (!initialPosition.current) position(latestMinute.current);
      else trackViewport();
    });
    observer.observe(node);
    return () => observer.disconnect();
  }, [day, expanded, isToday, trackViewport]);

  useEffect(() => {
    if (!expanded) return;
    let active = false;
    let velocity = 0;
    let frame: number | undefined;
    let lastFrame = 0;
    let position = 0;

    const activate = (value: boolean) => {
      if (active === value) return;
      active = value;
      setTaskDragging(value);
      onTaskDragChange(value);
      if (!value) setDropMinute(null);
    };
    const stopScroll = () => {
      if (frame !== undefined) cancelAnimationFrame(frame);
      velocity = 0;
      frame = undefined;
    };
    const scrollFrame = (time: number) => {
      const node = scroller.current;
      if (!node || !velocity) return stopScroll();
      position = Math.max(0, Math.min(node.scrollHeight - node.clientHeight,
        position + velocity * Math.min(time - lastFrame, 32) / 1000));
      lastFrame = time;
      if (node.scrollTop !== position) {
        node.scrollTop = position;
        markManual();
      }
      frame = requestAnimationFrame(scrollFrame);
    };
    const taskDrag = (event: DragEvent) => event.dataTransfer?.types.includes(TASK_DRAG_TYPE);
    const start = (event: DragEvent) => { if (taskDrag(event)) activate(true); };
    const hover = (event: DragEvent) => {
      if (!active && !taskDrag(event)) return;
      activate(true);
      const node = scroller.current;
      if (!node || !(event.target instanceof Node) || !node.contains(event.target)) {
        return stopScroll();
      }

      const bounds = node.getBoundingClientRect();
      const top = event.clientY - bounds.top;
      const bottom = bounds.bottom - event.clientY;
      const edgeSize = Math.min(DRAG_SCROLL_EDGE, bounds.height / 2);
      if (Math.min(top, bottom) >= edgeSize) return stopScroll();
      const strength = 1 - Math.max(0, Math.min(top, bottom)) / edgeSize;
      velocity = (top < bottom ? -1 : 1) * 480 * strength;
      if (frame === undefined) {
        lastFrame = performance.now();
        position = node.scrollTop;
        frame = requestAnimationFrame(scrollFrame);
      }
    };
    const leave = (event: DragEvent) => {
      if (event.relatedTarget === null) stopScroll();
    };
    const end = () => { stopScroll(); activate(false); };

    document.addEventListener('dragstart', start);
    document.addEventListener('dragover', hover);
    document.addEventListener('dragleave', leave);
    document.addEventListener('drop', end, true);
    document.addEventListener('dragend', end);
    return () => {
      document.removeEventListener('dragstart', start);
      document.removeEventListener('dragover', hover);
      document.removeEventListener('dragleave', leave);
      document.removeEventListener('drop', end, true);
      document.removeEventListener('dragend', end);
      end();
    };
  }, [expanded, markManual, onTaskDragChange]);

  const minuteFromPointer = (event: ReactDragEvent<HTMLDivElement>) => {
    const node = event.currentTarget;
    return Math.max(0, Math.min(1425, 15 * Math.floor(
      (node.scrollTop + event.clientY - node.getBoundingClientRect().top) / SLOT_HEIGHT,
    )));
  };

  const overTimeline = (event: ReactDragEvent<HTMLDivElement>) => {
    if (!event.dataTransfer.types.includes(TASK_DRAG_TYPE)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = 'copy';
    setDropMinute(minuteFromPointer(event));
  };

  const dropOnTimeline = (event: ReactDragEvent<HTMLDivElement>) => {
    const payload = event.dataTransfer.getData(TASK_DRAG_TYPE);
    if (!payload) return;
    event.preventDefault();
    let task: unknown;
    try { task = JSON.parse(payload); } catch { return; }
    if (!task || typeof task !== 'object' || !('title' in task) || !('duration' in task)
        || typeof task.title !== 'string' || typeof task.duration !== 'number'
        || !Number.isFinite(task.duration) || task.duration < 15) return;
    const taskId = 'taskId' in task && typeof task.taskId === 'number' && Number.isSafeInteger(task.taskId) ? task.taskId : undefined;
    onSchedule({ title: task.title, duration: task.duration, taskId }, minuteFromPointer(event));
    setDropMinute(null);
  };

  const keyboardScroll = (event: KeyboardEvent<HTMLDivElement>) => {
    const node = scroller.current;
    if (!node) return;
    const targets: Record<string, number> = {
      ArrowUp: node.scrollTop - SLOT_HEIGHT,
      ArrowDown: node.scrollTop + SLOT_HEIGHT,
      PageUp: node.scrollTop - node.clientHeight * 0.9,
      PageDown: node.scrollTop + node.clientHeight * 0.9,
      Home: 0,
      End: DAY_HEIGHT,
    };
    if (!Object.hasOwn(targets, event.key)) return;
    event.preventDefault();
    markManual();
    node.scrollTop = targets[event.key];
  };

  const ideal = nowTarget(currentMinute, viewport.height);
  const offset = viewport.top - ideal;
  const nowDirection = offset > SLOT_HEIGHT ? 'above' : offset < -SLOT_HEIGHT ? 'below' : null;
  const jumpToNow = () => {
    const node = scroller.current;
    if (!node) return;
    lastManualScroll.current = -Infinity;
    node.focus({ preventScroll: true });
    const reduceMotion = matchMedia('(prefers-reduced-motion: reduce)').matches;
    node.scrollTo({ top: nowTarget(latestMinute.current, node.clientHeight), behavior: reduceMotion ? 'instant' : 'smooth' });
  };

  return (
    <div className="timeline" data-wide={pointerHovered || taskDragging || (quickOpen && Boolean(focusTimer))} data-timer={showTimer}>
      <div className="timeline-toolbar">
        {focusTimer ? <button type="button" className="timeline-tool"
          title={showTimer ? 'Show schedule' : 'Show timer'} aria-label={showTimer ? 'Show schedule' : 'Show timer'}
          onClick={() => setPeekFor(showTimer ? focusTimer.id : undefined)}>
          <Icon name={showTimer ? 'calendar' : 'timer'} /><span>{showTimer ? 'Schedule' : 'Timer'}</span>
        </button> : <button type="button" className="timeline-tool" aria-label="Quick focus"
          aria-expanded={quickOpen} title={`Quick focus (${shortcuts.focus})`} onClick={onQuickStart}>
          <Icon name="play" /><span>Focus</span>
        </button>}
      </div>
      <div
        className="timeline-scroll"
        ref={scroller}
        role="region"
        aria-label={isToday ? `Timeline. Current time ${format(now.getHours())}:${format(now.getMinutes())}.` : `Timeline for ${day}`}
        tabIndex={0}
        inert={showTimer}
        aria-hidden={showTimer || undefined}
        onTouchMove={markManual}
        onScroll={trackViewport}
        onKeyDown={keyboardScroll}
        onDragOver={overTimeline}
        onDragLeave={(event) => {
          if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) {
            setDropMinute(null);
          }
        }}
        onDrop={dropOnTimeline}
      >
        <TimelineScale now={isToday ? currentMinute : null} blocks={blocks} onBlockSelect={onBlockSelect}
          onBlockFocus={focusTimer ? undefined : onBlockFocus} dropMinute={dropMinute} />
      </div>
      {showTimer && focusTimer && <Countdown key={focusTimer.id} timer={focusTimer} visible={presented} act={onFocusAction} />}
      {!showTimer && isToday && viewport.height > 0 && nowDirection && (
        <button className="timeline-now" data-direction={nowDirection} type="button"
          aria-label="Jump to current time" onClick={jumpToNow}>
          Now
        </button>
      )}
      {createPortal(
        <div className="edge-strip" data-expanded={presented} data-countdown={Boolean(focusTimer)} aria-hidden="true">
          {focusTimer ? <Countdown key={focusTimer.id} timer={focusTimer} visible={!presented} edge />
            : <TimelineScale now={currentMinute} blocks={isToday ? blocks : emptyBlocks} idle
              scrollTop={isToday ? viewport.top : nowTarget(currentMinute, viewport.height)} />}
        </div>,
        document.getElementById('root')!,
      )}
    </div>
  );
}
