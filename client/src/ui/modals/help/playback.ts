export interface Playback {
  step: number;
  playing: boolean;
}

export const initialPlayback = { step: 0, playing: false };

export function advance(state: Playback, action: 'toggle' | 'tick' | 'prev' | 'next' | 'reset', last: number): Playback {
  switch (action) {
    case 'toggle': return { step: state.step === last ? 0 : state.step, playing: !state.playing };
    case 'prev': return { step: Math.max(0, state.step - 1), playing: false };
    case 'next': return { step: Math.min(last, state.step + 1), playing: false };
    case 'tick': return state.playing
      ? { step: Math.min(last, state.step + 1), playing: state.step + 1 < last }
      : state;
    case 'reset': return initialPlayback;
  }
}
