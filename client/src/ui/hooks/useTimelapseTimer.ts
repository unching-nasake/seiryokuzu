import { useEffect, useRef } from 'preact/hooks';
import { getTimelapseIntervalMs } from '../../shared/timelapse';

export function useTimelapseTimer(
  playing: boolean,
  speed: number,
  frames: readonly { id: number }[],
  index: number,
  loaded: { key: string; startedAt: number } | null,
  setPlaying: (playing: boolean) => void,
  setIndex: (index: number) => void,
  playbackGenRef?: { current: number }
) {
  const resumedAt = useRef(0);
  const latestRef = useRef({
    playing,
    index,
    frameId: frames[index]?.id ?? null,
  });
  latestRef.current = {
    playing,
    index,
    frameId: frames[index]?.id ?? null,
  };

  useEffect(() => {
    if (playing) resumedAt.current = performance.now();
  }, [playing]);

  useEffect(() => {
    const currentFrameId = frames[index]?.id ?? null;
    if (!playing || !loaded || loaded.key !== `${currentFrameId ?? 'none'}:${index}`) return;
    if (index + 1 >= frames.length) {
      setPlaying(false);
      return;
    }
    let cancelled = false;
    const scheduledGen = playbackGenRef?.current ?? 0;
    const scheduledIndex = index;
    // 読込時間は再生間隔に含め、一時停止中の時間は含めない。
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = () => {
      clearTimeout(timer);
      if (cancelled || document.hidden) return;
      const elapsed = performance.now() - Math.max(loaded.startedAt, resumedAt.current);
      const delay = Math.max(0, getTimelapseIntervalMs(speed) - elapsed);
      timer = setTimeout(advance, delay);
    };
    const advance = () => {
      if (cancelled || document.hidden) return;
      if (playbackGenRef && playbackGenRef.current !== scheduledGen) return;
      const latest = latestRef.current;
      if (!latest.playing || latest.index !== scheduledIndex || latest.frameId !== currentFrameId) {
        return;
      }
      setIndex(scheduledIndex + 1);
    };
    const visibility = () => {
      if (!document.hidden) resumedAt.current = performance.now();
      schedule();
    };
    document.addEventListener?.('visibilitychange', visibility);
    schedule();
    return () => {
      document.removeEventListener?.('visibilitychange', visibility);
      cancelled = true;
      clearTimeout(timer);
    };
  }, [playing, speed, frames, index, loaded, setPlaying, setIndex, playbackGenRef]);
}
