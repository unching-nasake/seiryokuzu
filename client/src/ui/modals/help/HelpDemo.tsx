import { createContext, type ComponentChildren } from 'preact';
import { useContext, useEffect, useId, useState } from 'preact/hooks';
import { advance, initialPlayback } from './playback';
import { HelpBoard } from './HelpBoard';

const Player = createContext<{ active: string; select: (id: string) => void }>({
  active: '', select: () => {},
});

export function DemoGroup({ children }: { children: ComponentChildren }) {
  const [active, select] = useState('');
  return <Player.Provider value={{ active, select }}>{children}</Player.Provider>;
}

export interface Frame {
  text: string;
  rows?: string[];
  pointer?: [number, number];
  chart?: ComponentChildren;
}

export function HelpDemo({ title, frames, touch }: { title: string; frames: Frame[]; touch?: boolean }) {
  const id = useId();
  const { active, select } = useContext(Player);
  const [state, set] = useState(initialPlayback);
  const last = frames.length - 1;
  const step = Math.min(last, state.step);
  const playing = active === id && state.playing;
  const frame = frames[step];
  useEffect(() => {
    if (!playing) return;
    const timer = window.setTimeout(() => set(old => advance(old, 'tick', last)), 5500 / last);
    return () => clearTimeout(timer);
  }, [playing, step, last]);

  return <section class="guide-demo" aria-label={title}>
    <h4>{title}</h4>
    {frame.rows && <HelpBoard rows={frame.rows} label={frame.text} pointer={frame.pointer} touch={touch} />}
    {frame.chart}
    <div class="guide-buttons">
      <button class="btn btn-primary btn-sm" onClick={() => {
        select(id);
        set(advance({ step, playing }, 'toggle', last));
      }}>{playing ? 'Ⅱ 一時停止' : '▶ 再生'}</button>
      <button class="btn btn-sm" onClick={() => set(initialPlayback)}>↺ 最初から</button>
      <button class="btn btn-sm" disabled={!step} onClick={() => set(advance(state, 'prev', last))}>前</button>
      <span>{step + 1} / {frames.length}</span>
      <button class="btn btn-sm" disabled={step === last} onClick={() => set(advance(state, 'next', last))}>次</button>
    </div>
    <ol>{frames.map(({ text }, i) => <li key={i} aria-current={i === step ? 'step' : undefined}>{text}</li>)}</ol>
  </section>;
}

export function PaintDemo({ touch }: { touch: boolean }) {
  return <HelpDemo title="最初の空き地を塗る（確認操作 ON）" touch={touch} frames={[
    { text: '「塗る」を選ぶ。● は自勢力の領土。', rows: ['.....','.A...','....~'] },
    { text: touch ? '隣の空き地をタップ。' : '隣の空き地をクリック。', rows: ['.....','.A...','....~'], pointer: [2,1] },
    { text: '選んだマスと消費APを確認して実行。', rows: ['.....','.AS..','....~'], pointer: [2,1] },
    { text: '領土が1マス広がる。', rows: ['.....','.AA..','....~'] },
  ]} />;
}
