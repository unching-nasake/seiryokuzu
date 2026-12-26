import { api } from '../../shared/api';
import type { FactionDisplay } from '../../shared/protocol';

type DisplayList = Awaited<ReturnType<typeof api.listFactionDisplay>>;
export type DisplayChange = (update?: (rows: FactionDisplay[]) => FactionDisplay[], refill?: boolean) => void;

/** 盤面と公開一覧の到着順を吸収する。詳細一覧が同じ盤面で確定した後は詳細を使う。 */
export function createFactionDisplaySync(publish: (rows: FactionDisplay[] | null) => void) {
  // undefined は盤面待ち、null は世代ヘッダーのない旧サーバー。
  let board: string | null | undefined;
  let pending: DisplayList | undefined;
  let current: FactionDisplay[] | null = null;
  let request: AbortController | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let attempt = 0;
  let eventVersion = 0;
  let gapRefresh = false;
  let confirmed = false;

  function cancel() {
    eventVersion++;
    gapRefresh = false;
    request?.abort();
    request = undefined;
    pending = undefined;
    clearTimeout(timer);
    timer = undefined;
    attempt = 0;
  }

  function show(rows: FactionDisplay[] | null) {
    current = rows;
    publish(rows);
  }

  function retry() {
    if (attempt >= 4 || timer !== undefined) return;
    timer = setTimeout(() => {
      timer = undefined;
      refresh();
    }, 250 * 2 ** attempt++);
  }

  function apply() {
    if (!pending || board === undefined) return;
    const result = pending;
    pending = undefined;
    if (board === null) return;
    if (result.generation !== board) {
      retry();
      return;
    }
    attempt = 0;
    confirmed = true;
    show(result.rows);
  }

  function refresh() {
    if (request || pending || timer !== undefined || board === null) return;
    request = new AbortController();
    const { signal } = request;
    void api.listFactionDisplay(signal).then(result => {
      if (signal.aborted) return;
      request = undefined;
      pending = result;
      apply();
    }, () => {
      if (signal.aborted) return;
      request = undefined;
      retry();
    });
  }

  function acceptBoard(next: string | null | undefined) {
    if (next === undefined) {
      cancel();
      confirmed = false;
      board = undefined;
      show([]);
      return;
    }
    if (next === board) return;
    const switched = board !== undefined;
    confirmed = false;
    board = next;
    if (next === null) {
      cancel();
      show(null);
    } else if (pending?.generation === next) {
      apply();
    } else {
      show([]);
      if (switched) {
        cancel();
        refresh();
      } else {
        apply();
      }
    }
  }

  const change: DisplayChange = (update, refill = false) => {
    const incomplete = request || pending || timer !== undefined;
    cancel();
    // 盤面待ちの通知には世代がないため、受理後に異なる盤面へ持ち越さない。
    if (board && current && update) show(update(current));
    if (!update || refill || incomplete) {
      confirmed = false;
      // 連続した建国・独立は最後の通知から一度だけ補完する。
      gapRefresh = !update;
      const version = eventVersion;
      timer = setTimeout(() => {
        if (version !== eventVersion) return;
        timer = undefined;
        refresh();
      }, 100);
    }
  };

  return {
    refresh, acceptBoard, change, cancel,
    ready(generation: string | null | undefined, rows: ReadonlyMap<number, FactionDisplay>) {
      return !!board && board === generation && confirmed && !!current && current.length === rows.size &&
        current.every(f => {
          const shown = rows.get(f.id);
          return shown?.name === f.name && shown.color_id === f.color_id;
        });
    },
    ensure() {
      if (!confirmed) refresh();
    },
    refreshForMetadata() {
      // 欠落通知による全体再同期は、同じ通知で予約した補完と重ねない。
      if (!gapRefresh) refresh();
      gapRefresh = false;
    },
    acceptDetails(rows: FactionDisplay[]) {
      cancel();
      confirmed = true;
      current = rows;
      publish(null);
    },
  };
}
