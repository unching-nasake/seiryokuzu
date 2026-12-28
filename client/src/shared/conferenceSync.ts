import type { UserProfile } from './protocol';

type Viewer = Pick<UserProfile, 'id' | 'logout_id' | 'faction_id' | 'season_id' | 'map_generation'>;
type Listener = (viewer: Viewer, war?: number) => void;
const listeners = new Set<Listener>();

export function conferenceChanged(user?: Viewer | null, war?: number) {
  if (user) for (const listener of listeners) listener(user, war);
}

export function watchConference(viewer: Viewer, war: number, refresh: () => void) {
  const listener: Listener = (user, id) => {
    if ((id == null || id === war) && user.id === viewer.id && user.logout_id === viewer.logout_id &&
        user.faction_id === viewer.faction_id && user.season_id === viewer.season_id &&
        user.map_generation === viewer.map_generation) refresh();
  };
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

// 取得中の変更は1回の再取得にまとめ、変更前の応答は表示しない。
export function conferenceReader<T>(fetch: () => Promise<T>, apply: (data:T) => void, fail:(error:unknown)=>void) {
  let pending = false, disposed = false;
  let running: Promise<void> | undefined;
  async function drain() {
    try {
      while (pending && !disposed) {
        pending = false;
        try {
          const data = await fetch();
          if (!pending && !disposed) apply(data);
        } catch (error) {
          if (!pending && !disposed) fail(error);
        }
      }
    } finally { running = undefined; }
  }
  return {
    refresh() {
      pending = true;
      return running ??= drain();
    },
    dispose() { disposed = true; },
  };
}
