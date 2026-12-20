import { options, render } from 'preact';
import { expect, it, vi } from 'vitest';
import { createTimelapseControls } from '../../shared/timelapse';
import { useTimelapseTimer } from './useTimelapseTimer';

it('一時停止中は進まず、再開後は現在のフレームを1間隔表示する', () => {
  vi.useFakeTimers();
  const doc = Object.assign(new EventTarget(), { hidden: false });
  vi.stubGlobal('document', doc);
  const raf = options.requestAnimationFrame;
  options.requestAnimationFrame = (cb) => cb();
  const host = { nodeType: 1, childNodes: [], firstChild: null } as unknown as Element;
  const frames = [{ id: 10 }, { id: 11 }];
  const loaded = { key: '10:0', startedAt: performance.now() };
  const setIndex = vi.fn();
  const setPlaying = vi.fn();
  function Player({ playing }: { playing: boolean }) {
    useTimelapseTimer(playing, 1, frames, 0, loaded, setPlaying, setIndex);
    return null;
  }
  try {
    render(<Player playing />, host);
    vi.advanceTimersByTime(200);
    render(<Player playing={false} />, host);
    vi.advanceTimersByTime(5000);
    render(<Player playing />, host);
    doc.hidden = true;
    doc.dispatchEvent(new Event('visibilitychange'));
    vi.advanceTimersByTime(5000);
    expect(setIndex).not.toHaveBeenCalled();
    doc.hidden = false;
    doc.dispatchEvent(new Event('visibilitychange'));
    vi.advanceTimersByTime(899);
    expect(setIndex).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(setIndex).toHaveBeenCalledExactlyOnceWith(1);
  } finally {
    render(null, host);
    options.requestAnimationFrame = raf;
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

it('8倍速の期限直前に等速へ変更すると、描画後の処理を待たずに古いタイマーが失効する', () => {
  vi.useFakeTimers();
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }));
  const raf = options.requestAnimationFrame;
  const host = { nodeType: 1, childNodes: [], firstChild: null } as unknown as Element;
  const frames = [{ id: 10 }, { id: 11 }];
  const loaded = { key: '10:0', startedAt: performance.now() };
  const setIndex = vi.fn();
  const setPlaying = vi.fn();
  function Player({ speed }: { speed: number }) {
    useTimelapseTimer(true, speed, frames, 0, loaded, setPlaying, setIndex);
    return null;
  }
  try {
    options.requestAnimationFrame = (cb) => cb();
    render(<Player speed={8} />, host);
    vi.advanceTimersByTime(100);
    options.requestAnimationFrame = () => {};
    render(<Player speed={1} />, host);
    vi.advanceTimersByTime(799);
    expect(setIndex).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(setIndex).toHaveBeenCalledExactlyOnceWith(1);
    render(null, host);
    expect(vi.getTimerCount()).toBe(0);
  } finally {
    render(null, host);
    options.requestAnimationFrame = raf;
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

it('停止やシークの直後にクリーンアップより先に古いタイマーが発火しても上書きされない', () => {
  vi.useFakeTimers();
  const doc = Object.assign(new EventTarget(), { hidden: false });
  vi.stubGlobal('document', doc);
  const raf = options.requestAnimationFrame;
  options.requestAnimationFrame = (cb) => cb();
  const host = { nodeType: 1, childNodes: [], firstChild: null } as unknown as Element;
  const frames = [{ id: 10 }, { id: 11 }, { id: 12 }, { id: 13 }];
  const loaded = { key: '10:0', startedAt: performance.now() };
  const setIndex = vi.fn();
  const setPlaying = vi.fn();
  const playbackGenRef = { current: 0 };

  function Player({ playing, index }: { playing: boolean; index: number }) {
    useTimelapseTimer(playing, 1, frames, index, loaded, setPlaying, setIndex, playbackGenRef);
    return null;
  }

  try {
    render(<Player playing index={0} />, host);

    // クリーンアップ（再レンダー）より前にシーク操作で世代を失効させ、古いタイマーが発火する順序を再現
    const controls = createTimelapseControls(
      frames.length,
      0,
      true,
      false,
      setIndex,
      setPlaying,
      () => {},
      () => {
        playbackGenRef.current += 1;
      }
    );
    controls.bar.onSeekIndex(3);
    expect(setPlaying).toHaveBeenLastCalledWith(false);
    expect(setIndex).toHaveBeenLastCalledWith(3);
    setIndex.mockClear();

    // 再レンダー（useEffect クリーンアップ）より先に古いタイマーが発火しても、世代不一致で無視される
    vi.advanceTimersByTime(1000);
    expect(setIndex).not.toHaveBeenCalled();
  } finally {
    render(null, host);
    options.requestAnimationFrame = raf;
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});

it('WebGL 喪失・復元失敗中は再生位置が進まず、復旧・再描画確認後に再開する', () => {
  vi.useFakeTimers();
  const doc = Object.assign(new EventTarget(), { hidden: false });
  vi.stubGlobal('document', doc);
  const raf = options.requestAnimationFrame;
  options.requestAnimationFrame = (cb) => cb();
  const host = { nodeType: 1, childNodes: [], firstChild: null } as unknown as Element;
  const frames = [{ id: 10 }, { id: 11 }, { id: 12 }];
  const loaded = { key: '10:0', startedAt: performance.now() };
  const setIndex = vi.fn();
  const setPlaying = vi.fn();
  const playbackGenRef = { current: 0 };

  function Player({ playing, glReady }: { playing: boolean; glReady: boolean }) {
    useTimelapseTimer(playing && glReady, 1, frames, 0, loaded, setPlaying, setIndex, playbackGenRef);
    return null;
  }

  try {
    render(<Player playing glReady={true} />, host);
    vi.advanceTimersByTime(300);
    // WebGL 喪失（glReady=false + 世代失効）
    playbackGenRef.current += 1;
    render(<Player playing glReady={false} />, host);
    vi.advanceTimersByTime(10_000);
    expect(setIndex).not.toHaveBeenCalled();

    // 復旧・再描画完了 (glReady=true) 後に1フレーム間隔を経て再開する
    render(<Player playing glReady={true} />, host);
    doc.hidden = true;
    doc.dispatchEvent(new Event('visibilitychange'));
    vi.advanceTimersByTime(5000);
    expect(setIndex).not.toHaveBeenCalled();
    doc.hidden = false;
    doc.dispatchEvent(new Event('visibilitychange'));
    vi.advanceTimersByTime(899);
    expect(setIndex).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(setIndex).toHaveBeenCalledExactlyOnceWith(1);
  } finally {
    render(null, host);
    options.requestAnimationFrame = raf;
    vi.useRealTimers();
    vi.unstubAllGlobals();
  }
});
