import { expect, it } from 'vitest';
import { advance, initialPlayback } from './playback';

it('一時停止中は進まず、再開後は終端で停止する', () => {
  const play = advance(initialPlayback, 'toggle', 2);
  const middle = advance(play, 'tick', 2);
  const pause = advance(middle, 'toggle', 2);
  expect(advance(pause, 'tick', 2)).toEqual({ step: 1, playing: false });
  const end = advance(advance(pause, 'toggle', 2), 'tick', 2);
  expect(end).toEqual({ step: 2, playing: false });
  expect(advance(end, 'toggle', 2)).toEqual(play);
  expect(advance(play, 'next', 2)).toEqual(pause);
  expect(advance(middle, 'prev', 2)).toEqual(initialPlayback);
  expect(advance(end, 'reset', 2)).toEqual(initialPlayback);
});
