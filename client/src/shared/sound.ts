import { BG_SOUND_DEDUP_KEY, claimBrowserNotifSlotAsync } from './notifications';

const SOUND_MUTED_KEY = 'seiryokuzu_sound_muted';
const SOUND_COOLDOWN_MS = 250;

let audioCtx: AudioContext | null = null;
let mutedCache: boolean | null = null;
let lastNoticeSoundAt = -Infinity;
let lastErrorSoundAt = -Infinity;
let lastEncirclementSoundAt = 0;
let lastCollapseSoundAt = 0;
const mutedListeners = new Set<(muted: boolean) => void>();

function nowMs(): number {
  return typeof performance !== 'undefined' ? performance.now() : Date.now();
}

function onMuteStorage(ev: StorageEvent): void {
  if (ev.key !== SOUND_MUTED_KEY && ev.key !== null) return;
  let next = ev.newValue === '1';
  try {
    if (ev.storageArea && ev.storageArea !== localStorage) return;
    // 通知が届くまでに自タブや別タブで再設定されている場合は最新値を優先する。
    next = localStorage.getItem(SOUND_MUTED_KEY) === '1';
  } catch {
    // 取得できない場合はイベントの値を使う。
  }
  if (mutedCache === next) return;
  mutedCache = next;
  for (const cb of mutedListeners) cb(next);
}

/** AudioContext を遅延初期化する */
function getAudioContext(): AudioContext | null {
  if (typeof window === 'undefined') return null;
  const Ctor =
    window.AudioContext ||
    (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
  if (!Ctor) return null;
  if (audioCtx && audioCtx.state === 'closed') {
    audioCtx = null;
  }
  if (!audioCtx) {
    try {
      audioCtx = new Ctor();
    } catch {
      return null;
    }
  }
  return audioCtx;
}

function isResumableState(ctx: AudioContext): boolean {
  const state = ctx.state as AudioContextState | 'interrupted';
  return state === 'suspended' || state === 'interrupted';
}

/** サウンドのミュート状態を取得する */
export function isSoundMuted(): boolean {
  if (mutedCache !== null) return mutedCache;
  try {
    mutedCache = localStorage.getItem(SOUND_MUTED_KEY) === '1';
  } catch {
    mutedCache = false;
  }
  return mutedCache;
}

/** サウンドのミュート状態を設定し保存する */
export function setSoundMuted(muted: boolean): void {
  const changed = mutedCache !== muted;
  mutedCache = muted;
  try {
    if (muted) {
      localStorage.setItem(SOUND_MUTED_KEY, '1');
    } else {
      localStorage.removeItem(SOUND_MUTED_KEY);
    }
  } catch {
    // ストレージアクセス不可環境では無視
  }
  if (changed) {
    for (const cb of mutedListeners) {
      cb(muted);
    }
  }
}

/** 他タブを含むサウンドミュート状態の変化を購読する */
export function subscribeSoundMuted(cb: (muted: boolean) => void): () => void {
  if (!mutedListeners.size && typeof window !== 'undefined') {
    window.addEventListener('storage', onMuteStorage);
  }
  mutedListeners.add(cb);
  return () => {
    if (!mutedListeners.delete(cb) || mutedListeners.size) return;
    if (typeof window !== 'undefined') window.removeEventListener('storage', onMuteStorage);
    mutedCache = null;
  };
}

/** ゲーム画面を離れた後の再生を止め、次回は新しいコンテキストを使う。 */
export function releaseAudio(): void {
  const ctx = audioCtx;
  audioCtx = null;
  lastNoticeSoundAt = lastErrorSoundAt = -Infinity;
  if (ctx && ctx.state !== 'closed') void ctx.close().catch(() => {});
}

/** ユーザー操作イベント内で AudioContext を事前復帰させる */
export function unlockAudio(): void {
  if (isSoundMuted()) return;
  try {
    const ctx = getAudioContext();
    if (ctx && isResumableState(ctx)) {
      void ctx.resume().catch(() => {});
    }
  } catch {
    // 無視
  }
}

/** AudioContext が running になった後に実際のオシレータを発音する */
function scheduleToneOnRunningContext(
  ctx: AudioContext,
  freq: number,
  durationSec: number,
  type: OscillatorType,
  gainPeak: number,
  delaySec: number,
  endFreq?: number
): void {
  const start = ctx.currentTime + delaySec;
  const osc = ctx.createOscillator();
  const gain = ctx.createGain();
  osc.type = type;
  osc.frequency.setValueAtTime(freq, start);
  if (endFreq !== undefined) {
    osc.frequency.exponentialRampToValueAtTime(Math.max(20, endFreq), start + durationSec);
  }

  gain.gain.setValueAtTime(0.0001, start);
  gain.gain.linearRampToValueAtTime(gainPeak, start + 0.008);
  gain.gain.exponentialRampToValueAtTime(0.0001, start + durationSec);

  osc.connect(gain);
  gain.connect(ctx.destination);
  // 再生終了時にノードを確実に切断してリソースリークを防ぐ
  osc.onended = () => {
    try {
      osc.disconnect();
      gain.disconnect();
    } catch {
      // 既に切断済みの場合は無視
    }
  };
  osc.start(start);
  osc.stop(start + durationSec + 0.01);
}

/** 指定の周波数・波形で短いトーンを再生する */
function playTone(
  freq: number,
  durationSec: number,
  type: OscillatorType = 'sine',
  gainPeak = 0.08,
  delaySec = 0,
  endFreq?: number
): void {
  if (isSoundMuted()) return;

  try {
    const ctx = getAudioContext();
    if (!ctx) return;

    if (ctx.state === 'running') {
      scheduleToneOnRunningContext(ctx, freq, durationSec, type, gainPeak, delaySec, endFreq);
      return;
    }

    if (isResumableState(ctx)) {
      // 自動再生制限直後の初回クリックでも復帰できたら直ちに発音する（遅延しすぎた場合は破棄）
      const requestedAt = nowMs();
      void ctx
        .resume()
        .then(() => {
          if (ctx !== audioCtx || isSoundMuted()) return;
          if (ctx.state === 'running' && nowMs() - requestedAt <= 180) {
            scheduleToneOnRunningContext(ctx, freq, durationSec, type, gainPeak, delaySec, endFreq);
          }
        })
        .catch(() => {});
    }
  } catch {
    // 自動再生制限などで失敗した場合は無視
  }
}

/** セル選択時の軽いタップ音 */
export function playSelectSound(): void {
  playTone(540, 0.045, 'triangle', 0.05, 0, 680);
}

/** 領土塗り・強化成功時の軽快な2音 */
export function playPaintSound(): void {
  playTone(523.25, 0.06, 'sine', 0.07, 0); // C5
  playTone(783.99, 0.09, 'sine', 0.07, 0.045); // G5
}

/** 色変更成功時の柔らかな音 */
export function playRecolorSound(): void {
  playTone(659.25, 0.07, 'triangle', 0.06, 0, 880);
}

/** エラー・AP不足時の短い警告音 */
export function playErrorSound(): void {
  if (isSoundMuted()) return;
  const now = nowMs();
  if (now - lastErrorSoundAt < SOUND_COOLDOWN_MS) return;
  lastErrorSoundAt = now;
  playTone(220, 0.08, 'sawtooth', 0.045, 0, 170);
  playTone(170, 0.11, 'sawtooth', 0.04, 0.075, 130);
}

/** 宣戦布告や停戦成立などの通知音 */
export function playNoticeSound(): void {
  if (isSoundMuted()) return;
  const now = nowMs();
  if (now - lastNoticeSoundAt < SOUND_COOLDOWN_MS) return;
  lastNoticeSoundAt = now;
  playTone(440, 0.08, 'triangle', 0.06, 0);
  playTone(587.33, 0.12, 'triangle', 0.06, 0.07);
}

/** 包囲発生・進行時の引き締まる警戒音 */
export function playEncirclementSound(): void {
  if (isSoundMuted()) return;
  const now = nowMs();
  if (now - lastEncirclementSoundAt < SOUND_COOLDOWN_MS) return;
  lastEncirclementSoundAt = now;
  playTone(392.0, 0.085, 'triangle', 0.06, 0, 311.13); // G4 -> Eb4
  playTone(293.66, 0.13, 'sine', 0.065, 0.075, 220.0); // D4 -> A3
}

/** 包囲陥落時の制圧/陥落サウンド（被害側は重い降下警報、攻撃・観戦側は力強い制圧音） */
export function playEncirclementCollapseSound(isVictim = false): void {
  if (isSoundMuted()) return;
  const now = nowMs();
  if (now - lastCollapseSoundAt < SOUND_COOLDOWN_MS) return;
  lastCollapseSoundAt = now;
  if (isVictim) {
    playTone(293.66, 0.11, 'sawtooth', 0.055, 0, 220.0);
    playTone(220.0, 0.14, 'sawtooth', 0.055, 0.095, 146.83);
    playTone(130.81, 0.22, 'triangle', 0.07, 0.21, 98.0);
  } else {
    playTone(196.0, 0.1, 'triangle', 0.075, 0, 146.83); // 低音インパクト
    playTone(523.25, 0.11, 'triangle', 0.07, 0.05); // C5
    playTone(659.25, 0.12, 'sine', 0.07, 0.12); // E5
    playTone(783.99, 0.2, 'sine', 0.08, 0.19); // G5
  }
}

export interface SharedEffectSoundOptions {
  /** 再生資格（録画再生中でない・画面内・対象勢力など）。false の場合は発音権を奪わない。 */
  canPlay?: () => boolean;
}

/**
 * 複数タブ間で同じ利用者・盤面・イベントの効果音を1回だけ再生する。
 * ミュート・非表示・再生不可の窓はスロットを占有せず、再生可能な別窓へ発音権を譲る。
 */
export async function playSharedEffectSound(
  fingerprint: string,
  playFn: () => void,
  options?: SharedEffectSoundOptions
): Promise<boolean> {
  const eligible = () => {
    if (isSoundMuted()) return false;
    if (typeof document !== 'undefined' && document.hidden) return false;
    if (options?.canPlay && !options.canPlay()) return false;
    return true;
  };
  if (!eligible()) return false;
  const claimed = await claimBrowserNotifSlotAsync(fingerprint, {
    storageKey: BG_SOUND_DEDUP_KEY,
  });
  if (!claimed || !eligible()) return false;
  playFn();
  return true;
}

/** 演出スパン配列から窓間で一致する決定的な識別キーを作る */
export function buildSiegeSoundKey(
  items: ReadonlyArray<{ spans: ReadonlyArray<[number, number, number]>; kind?: string; ownerFactionId?: number; capturerFactionId?: number }>
): string {
  const parts: string[] = [];
  for (const item of items) {
    const first = item.spans[0];
    const spanTag = first ? `${first[0]}:${first[1]}:${first[2]}:${item.spans.length}` : '0';
    parts.push(`${item.kind ?? ''}:${item.ownerFactionId ?? 0}:${item.capturerFactionId ?? 0}:${spanTag}`);
  }
  parts.sort();
  return parts.join('|');
}
