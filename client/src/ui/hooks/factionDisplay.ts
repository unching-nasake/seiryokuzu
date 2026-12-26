import { api } from '../../shared/api';
import type { FactionDisplay } from '../../shared/protocol';

type DisplayList = Awaited<ReturnType<typeof api.listFactionDisplay>>;
export type DisplayChange = (update?: (rows: FactionDisplay[]) => FactionDisplay[]) => void;

/** 盤面と公開一覧の到着順を吸収する。詳細一覧が同じ盤面で確定した後は詳細を使う。 */
export function createFactionDisplaySync(publish: (rows: FactionDisplay[] | null) => void) {
  // undefined は盤面待ち、null は世代ヘッダーのない旧サーバー。
  let board: string | null | undefined;
  let pending: DisplayList | undefined;
  let current: FactionDisplay[] | null = null;
  let request: AbortController | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let attempt = 0;

  function cancel() {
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
      board = undefined;
      show([]);
      return;
    }
    if (next === board) return;
    const switched = board !== undefined;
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

  const change: DisplayChange = update => {
    const incomplete = request || pending || timer !== undefined;
    cancel();
    if (current && update) show(update(current));
    if (!update) {
      // イベント欠落後は同じ盤面でも取得済みの保留結果を使わない。
      timer = setTimeout(() => {
        timer = undefined;
        refresh();
      }, 100);
    } else if (incomplete) refresh();
  };

  return {
    refresh, acceptBoard, change, cancel,
    acceptDetails() {
      cancel();
      show(null);
    },
  };
}
