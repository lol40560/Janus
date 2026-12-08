interface PullTabProps {
  visible: boolean;
  reduceMotion: boolean;
  focusRunning: boolean;
  onExpand: () => void;
}

export function PullTab({ visible, reduceMotion, focusRunning, onExpand }: PullTabProps) {
  return (
    <button
      type="button"
      className="pull-tab"
      aria-label="Open Janus"
      title="Open Janus"
      tabIndex={visible ? 0 : -1}
      aria-hidden={!visible || undefined}
      data-visible={visible}
      data-reduce-motion={reduceMotion}
      onClick={onExpand}
    >
      {focusRunning && <span className="pull-tab-dot" aria-hidden="true" />}
      <svg
        aria-hidden="true"
        width="12"
        height="12"
        viewBox="0 0 12 12"
        fill="none"
        stroke="currentColor"
        strokeWidth="1"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <path d="M7.5 2.5 4 6l3.5 3.5" />
      </svg>
    </button>
  );
}
