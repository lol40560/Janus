type IconName = 'pin' | 'settings' | 'file' | 'directory' | 'text' | 'code' | 'reveal' | 'trash' | 'capture' | 'ai' | 'send' | 'close'
  | 'back' | 'forward' | 'calendar' | 'plus' | 'reload' | 'lock' | 'video' | 'image' | 'play' | 'timer'
  | 'pause' | 'previous' | 'next' | 'volume' | 'music';

const drawings: Record<IconName, React.ReactNode> = {
  play: <path d="M6 3.75 11.8 8 6 12.25z" fill="currentColor" strokeWidth=".6" />,
  pause: <path d="M6 4v8m4-8v8" strokeWidth="1.8" />,
  previous: <><path d="M4 4v8" /><path d="M11 4.2 5.5 8l5.5 3.8z" fill="currentColor" strokeWidth=".6" /></>,
  next: <><path d="M12 4v8" /><path d="M5 4.2 10.5 8 5 11.8z" fill="currentColor" strokeWidth=".6" /></>,
  volume: <><path d="M2.75 6.4h2.1L8 4v8L4.85 9.6h-2.1z" /><path d="M10.2 6a2.9 2.9 0 0 1 0 4m1.7-5.4a4.7 4.7 0 0 1 0 6.8" /></>,
  music: <><path d="M6.5 11.3V4.8l6-1.6v6.4" /><ellipse cx="4.7" cy="11.6" rx="1.8" ry="1.35" /><ellipse cx="10.7" cy="9.9" rx="1.8" ry="1.35" /></>,
  timer: <><path d="M3 3.5h10M3 12.5h10M5.5 4v1.4L8 8l-2.5 2.6V12m5-8v1.4L8 8l2.5 2.6V12" /></>,
  back: <path d="m10 4-4 4 4 4" />,
  forward: <path d="m6 4 4 4-4 4" />,
  calendar: <><rect x="2.75" y="4" width="10.5" height="9" rx="1.3" /><path d="M5.5 2.5v3m5-3v3M3 7h10" /></>,
  plus: <path d="M8 3.5v9M3.5 8h9" />,
  reload: <path d="M12.8 7.5a4.8 4.8 0 1 0-1.4 4m1.5-8v4.1H8.8" />,
  lock: <><rect x="3.5" y="7" width="9" height="6.2" rx="1.1" /><path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2m-2.5 2.5v1.4" /></>,
  video: <><rect x="2.75" y="3.5" width="10.5" height="9" rx="1.2" /><path d="M7 6l3 2-3 2z" /></>,
  image: <><rect x="2.75" y="3.5" width="10.5" height="9" rx="1.2" /><circle cx="6" cy="6.75" r="1" /><path d="m4 11 2-2 2 1.5 2-2.5 2 3" /></>,
  capture: <><path d="M6 3H3v3m7-3h3v3m0 4v3h-3m-4 0H3v-3"/><circle cx="8" cy="8" r="1.6"/></>,
  ai: <path d="M8 2.5 9.45 6.55 13.5 8 9.45 9.45 8 13.5 6.55 9.45 2.5 8l4.05-1.45z"/>,
  send: <path d="M8 13V3M4.5 6.5 8 3l3.5 3.5"/>,
  close: <path d="m4 4 8 8m0-8-8 8"/>,
  pin: <><path d="m10.2 2.7 3.1 3.1-1.8.9-1.3 3.7-.8.8-4.6-4.6.8-.8L9.3 4.5z" /><path d="m7.1 8.9-4 4" /></>,
  settings: <><path d="M2.5 4.5h11m-11 3.5h11m-11 3.5h11" /><path d="M6 3v3m4 1.5v1m-4 1.5v3" /></>,
  file: <><path d="M4.3 2.3h4.9l2.5 2.6v8.8H4.3z" /><path d="M9 2.5v2.7h2.5" /></>,
  directory: <path d="M2.4 4.1h4.4l1.3 1.5h5.5v6.7H2.4z" />,
  text: <path d="M3.1 4.4h9.8m-9.8 3.6h9.8m-9.8 3.6h6.1" />,
  code: <path d="m5.5 5-3 3 3 3m5-6 3 3-3 3M9 4l-2 8" />,
  reveal: <><path d="M8.4 3h4.6v4.6M12.9 3.1 7 9" /><path d="M6.6 4.5H3.5v8h8V9.4" /></>,
  trash: <><path d="M3.4 4.6h9.2M5 4.6l.5 8h5l.5-8M6.3 4.4V3h3.4v1.4" /><path d="M7 7v3m2-3v3" /></>,
};

export function Icon({ name }: { name: IconName }) {
  return (
    <svg
      aria-hidden="true"
      width="16"
      height="16"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.15"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      {drawings[name]}
    </svg>
  );
}
