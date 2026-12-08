import { useCallback, useEffect, useRef, useState, type CSSProperties } from 'react';
import { platformName } from '../platform';
import { music, type MusicAction, type MusicDestination, type MusicState, type SpotifyPlayback } from '../rail';
import { Icon } from './Icon';

function musicTime(seconds: number) {
  const whole = Math.max(0, Math.floor(seconds));
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, '0')}`;
}

interface RangeProps {
  label: string;
  kind: 'seek' | 'volume';
  value: number;
  max: number;
  commit: (value: number) => Promise<void>;
}

function MusicRange({ label, kind, value, max, commit }: RangeProps) {
  const [draft, setDraft] = useState<number>();
  const timer = useRef<number | undefined>(undefined);
  const revision = useRef(0);
  useEffect(() => () => {
    revision.current++;
    window.clearTimeout(timer.current);
  }, []);

  const shown = Math.min(max, draft ?? value);
  const style = { '--music-fill': `${max > 0 ? shown / max * 100 : 0}%` } as CSSProperties;
  return <div className="music-range" data-kind={kind}>
    <div className="music-slider" style={style}>
      <span aria-hidden="true" className="music-slider-line" />
      <input type="range" min={0} max={max} step={1} value={shown} disabled={max <= 0}
        aria-label={label} aria-valuetext={kind === 'seek' ? musicTime(shown) : `${shown}%`}
        onChange={(event) => {
          const next = event.currentTarget.valueAsNumber;
          const request = ++revision.current;
          setDraft(next);
          window.clearTimeout(timer.current);
          timer.current = window.setTimeout(() => {
            void commit(next).finally(() => { if (revision.current === request) setDraft(undefined); });
          }, 170);
        }} />
    </div>
    {kind === 'seek' && <div className="music-time mono" aria-hidden="true">
      <span>{musicTime(shown)}</span><span>{musicTime(max)}</span>
    </div>}
  </div>;
}

function Cover({ url }: { url?: string | null }) {
  const [failed, setFailed] = useState(false);
  return <div className="music-cover">
    {url && !failed
      ? <img src={url} alt="" referrerPolicy="no-referrer" onError={() => setFailed(true)} />
      : <div className="music-cover-empty" aria-hidden="true"><Icon name="music" /></div>}
  </div>;
}

function Player({ playback, sampledAt, active, control, busy }: {
  playback: SpotifyPlayback;
  sampledAt: number;
  active: boolean;
  control: (action: MusicAction) => Promise<void>;
  busy: boolean;
}) {
  const { track, playing, volume } = playback;
  const [now, setNow] = useState(() => performance.now());
  useEffect(() => {
    if (!active || !playing) return;
    const timer = window.setInterval(() => setNow(performance.now()), 250);
    return () => window.clearInterval(timer);
  }, [active, playing]);

  const duration = Math.floor(track?.duration ?? 0);
  const elapsed = playing ? Math.max(0, now - sampledAt) / 1000 : 0;
  const position = Math.min(duration, Math.floor(playback.position + elapsed));
  return <>
    <Cover key={track?.artwork ?? track?.id} url={track?.artwork} />
    <div className="music-track">
      <h1 title={track?.title}>{track?.title || 'No track selected'}</h1>
      <p title={track?.artist}>{track?.artist || 'Choose something to play in Spotify.'}</p>
      {track?.album && track.album !== track.title && <p className="music-album" title={track.album}>{track.album}</p>}
    </div>
    <MusicRange key={track?.id || track?.title} kind="seek" label="Track position" max={duration} value={position}
      commit={(seconds) => control({ type: 'seek', seconds })} />
    <div className="music-transport" role="group" aria-label="Playback controls">
      <button className="icon-button" type="button" aria-label="Previous track" title="Previous track"
        disabled={busy || !track} onClick={() => void control({ type: 'previous' })}><Icon name="previous" /></button>
      <button className="music-play" type="button" aria-label={playing ? 'Pause' : 'Play'} title={playing ? 'Pause' : 'Play'}
        disabled={busy} onClick={() => void control({ type: 'playPause' })}><Icon name={playing ? 'pause' : 'play'} /></button>
      <button className="icon-button" type="button" aria-label="Next track" title="Next track"
        disabled={busy || !track} onClick={() => void control({ type: 'next' })}><Icon name="next" /></button>
    </div>
    <div className="music-volume">
      <Icon name="volume" />
      <MusicRange kind="volume" label="Spotify volume" value={volume} max={100}
        commit={(percent) => control({ type: 'volume', percent })} />
    </div>
  </>;
}

const setup = {
  missing: [`Get Spotify for ${platformName}`, 'Install Spotify to control playback from this tab.', 'Download Spotify', 'download'],
  closed: ['Spotify is closed', 'Open the desktop app to start listening.', 'Open Spotify', 'app'],
  permissionRequired: ['Spotify access', 'Allow Janus to read the current track and control playback.', 'Connect Spotify', 'connect'],
  permissionDenied: ['Allow Spotify control', 'In System Settings → Privacy & Security → Automation, allow Janus to control Spotify.', 'Open Automation Settings', 'automation'],
} as const;

export function MusicTab({ active, holdForConsent }: { active: boolean; holdForConsent: (active: boolean) => void }) {
  const [snapshot, setSnapshot] = useState<{ state: MusicState; sampledAt: number }>();
  const [message, setMessage] = useState('');
  const [busy, setBusy] = useState(false);
  const sequence = useRef(0);
  const writes = useRef(0);

  const control = useCallback(async (action: MusicAction) => {
    const change = action.type !== 'read';
    if (!change && writes.current > 0) return;
    if (change) {
      writes.current++;
      setBusy(true);
    }
    if (action.type === 'connect') holdForConsent(true);
    const version = ++sequence.current;
    try {
      const next = await music.control(action);
      if (version === sequence.current) {
        setSnapshot({ state: next, sampledAt: performance.now() });
        setMessage('');
      }
    } catch (error) {
      if (version === sequence.current) setMessage(String(error));
    } finally {
      if (action.type === 'connect') holdForConsent(false);
      if (change && --writes.current === 0) setBusy(false);
    }
  }, [holdForConsent]);

  useEffect(() => {
    if (!active) return;
    let current = true;
    let timer: number;
    const poll = async () => {
      await control({ type: 'read' });
      if (current) timer = window.setTimeout(poll, 2_000);
    };
    void poll();
    return () => {
      current = false;
      sequence.current++;
      window.clearTimeout(timer);
    };
  }, [active, control]);

  const open = (destination: MusicDestination) => {
    void music.open(destination).catch((error: unknown) => setMessage(String(error)));
  };
  const state = snapshot?.state;
  const prompt = state && state.status !== 'ready' ? setup[state.status] : undefined;
  return <section className="music-tab" aria-label="Spotify player">
    <div className="music-source">
      <span>Spotify</span>
      <button className="icon-button" type="button" aria-label="Open Spotify" title="Open Spotify"
        disabled={state?.status === 'missing'} onClick={() => open('app')}><Icon name="reveal" /></button>
    </div>
    {state?.status === 'ready' && snapshot
      ? <Player playback={state.playback} sampledAt={snapshot.sampledAt} active={active} control={control} busy={busy} />
      : <div className="music-setup">
        <Cover />
        {prompt ? <>
          <h1>{prompt[0]}</h1>
          <p>{prompt[1]}</p>
          <button className="music-setup-action" type="button" disabled={busy} onClick={() => {
            if (prompt[3] === 'connect') void control({ type: 'connect' });
            else open(prompt[3]);
          }}>{busy ? 'Waiting for permission…' : prompt[2]}</button>
        </> : <p role="status">{message ? 'Spotify unavailable' : 'Checking Spotify…'}</p>}
      </div>}
    {message && <div className="music-notice" role="status">{message}</div>}
  </section>;
}
