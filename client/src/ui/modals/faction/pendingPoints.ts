type Pending = { scopeKey: string; opId: string };
type Kind = 'send' | 'ap' | 'request';
const prefix = (kind: Kind, scope: string) => `points:v1:${kind}:${scope}:`;

export class PendingStorageError extends Error {}

// 操作ごとに別キーを使い、遅れた照会の完了で次の操作を削除しない。
function read<T extends Pending>(kind: Kind, scope: string): T[] {
  if (!scope) return [];
  const key = prefix(kind, scope);
  // 旧 s…-b…-m…-e… の e は DB から復元する永続世代。本人・勢力・シーズンも必ず照合する。
  const board = /^(\d+):(\d+):(\d+):board:(\d+)$/.exec(scope);
  const legacyPrefix = board ? prefix(kind, board.slice(1, 4).join(':')) : null;
  const result: T[] = [];
  for (let i = 0; i < localStorage.length; i++) {
    const name = localStorage.key(i);
    if (!name) continue;
    let matched = scope;
    if (!name.startsWith(key)) {
      if (!board || !legacyPrefix || !name.startsWith(legacyPrefix)) continue;
      const old = /^(\d+):s(\d+)-b[0-9a-f]{16}-m(\d+)-e(\d+):/.exec(name.slice(legacyPrefix.length));
      if (!old || old[1] !== old[3] || old[2] !== board[3] || old[4] !== board[4]) continue;
      matched = board.slice(1, 4).join(':') + ':' + old[0].slice(0, -1);
    }
    const raw = localStorage.getItem(name);
    if (raw === null) continue;
    const op = JSON.parse(raw) as T;
    if (op.scopeKey !== matched || !op.opId || prefix(kind, matched) + op.opId !== name) throw new Error();
    result.push(op);
  }
  return result;
}

export function pendingOperations<T extends Pending>(kind: Kind, scope: string): T[] {
  try { return read<T>(kind, scope); }
  catch { return []; } // 登録時には再読込を必須にし、失敗時は送信しない。
}

export async function reserveOperation<T extends Pending>(
  kind: Kind, op: T, allowed: (pending: T[]) => boolean
) {
  if (!op.scopeKey) throw new PendingStorageError('盤面を確認中です');
  const key = prefix(kind, op.scopeKey);
  try {
    await navigator.locks.request(key, () => {
      if (!allowed(read<T>(kind, op.scopeKey))) {
        throw new PendingStorageError('未確定の操作があります。先に結果を照会してください');
      }
      const raw = JSON.stringify(op);
      localStorage.setItem(key + op.opId, raw);
      if (localStorage.getItem(key + op.opId) !== raw) throw new Error();
    });
  } catch (err) {
    if (err instanceof PendingStorageError) throw err;
    throw new PendingStorageError('操作IDを保存できないため送信を中止しました。ブラウザーの保存設定をご確認ください');
  }
}

export function forgetOperation(kind: Kind, scope: string, id: string) {
  try { localStorage.removeItem(prefix(kind, scope) + id); }
  catch { /* 保存が復旧したら同一IDで再照会できる */ }
}
