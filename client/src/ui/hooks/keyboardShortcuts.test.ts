import { describe, expect, it } from 'vitest';
import {
  LIVE_FAST_PAN_STEP_PX,
  LIVE_PAN_STEP_PX,
  LiveKeyContext,
  resolveLiveKeyAction,
} from './keyboardShortcuts';

const BASE_CTX: LiveKeyContext = {
  modal: null,
  hasConfirmDialog: false,
  isAutoPaintEdit: false,
  isCessionEdit: false,
  isCessionPreview: false,
  isMultiSelectActive: false,
  isMultiSelectRunning: false,
  isFactionSpawnPick: false,
  hasSelectedCell: false,
  confirmTapMode: true,
};

function key(
  k: string,
  mods: Partial<Pick<KeyboardEvent, 'shiftKey' | 'ctrlKey' | 'metaKey' | 'altKey' | 'repeat'>> = {}
) {
  return {
    key: k,
    shiftKey: false,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    repeat: false,
    ...mods,
  };
}

describe('resolveLiveKeyAction', () => {
  it('各モーダル起動ショートカットを解決する', () => {
    expect(resolveLiveKeyAction(key('e'), BASE_CTX)).toEqual({ type: 'toggleModal', modal: 'faction' });
    expect(resolveLiveKeyAction(key('d'), BASE_CTX)).toEqual({ type: 'toggleModal', modal: 'diplomacy' });
    expect(resolveLiveKeyAction(key('r'), BASE_CTX)).toEqual({ type: 'toggleModal', modal: 'ranking' });
    expect(resolveLiveKeyAction(key('l'), BASE_CTX)).toEqual({ type: 'toggleModal', modal: 'logs' });
    expect(resolveLiveKeyAction(key('N', { shiftKey: true }), BASE_CTX)).toEqual({
      type: 'toggleModal',
      modal: 'notifications',
    });
    expect(resolveLiveKeyAction(key('a'), BASE_CTX)).toEqual({ type: 'toggleModal', modal: 'autopaint' });
    expect(resolveLiveKeyAction(key('o'), BASE_CTX)).toEqual({ type: 'toggleModal', modal: 'online' });
    expect(resolveLiveKeyAction(key('?', { shiftKey: true }), BASE_CTX)).toEqual({
      type: 'toggleModal',
      modal: 'help',
    });
  });

  it('モーダル表示中は同じモーダルのキーのみトグル閉鎖として許可する', () => {
    const rankingOpen: LiveKeyContext = { ...BASE_CTX, modal: 'ranking' };
    expect(resolveLiveKeyAction(key('r'), rankingOpen)).toEqual({
      type: 'toggleModal',
      modal: 'ranking',
    });
    expect(resolveLiveKeyAction(key('l'), rankingOpen)).toBeNull();
    expect(resolveLiveKeyAction(key('n'), rankingOpen)).toBeNull();

    const helpOpen: LiveKeyContext = { ...BASE_CTX, modal: 'help' };
    expect(resolveLiveKeyAction(key('?', { shiftKey: true }), helpOpen)).toEqual({
      type: 'toggleModal',
      modal: 'help',
    });
  });

  it('1〜8 キーで指定順の表示モードへ切り替える', () => {
    expect(resolveLiveKeyAction(key('1'), BASE_CTX)).toEqual({ type: 'selectOverlayMode', mode: 0 });
    expect(resolveLiveKeyAction(key('2'), BASE_CTX)).toEqual({ type: 'selectOverlayMode', mode: 1 });
    expect(resolveLiveKeyAction(key('3'), BASE_CTX)).toEqual({ type: 'selectOverlayMode', mode: 2 });
    expect(resolveLiveKeyAction(key('4'), BASE_CTX)).toEqual({ type: 'selectOverlayMode', mode: 7 });
    expect(resolveLiveKeyAction(key('5'), BASE_CTX)).toEqual({ type: 'selectOverlayMode', mode: 3 });
    expect(resolveLiveKeyAction(key('6'), BASE_CTX)).toEqual({ type: 'selectOverlayMode', mode: 4 });
    expect(resolveLiveKeyAction(key('7'), BASE_CTX)).toEqual({ type: 'selectOverlayMode', mode: 6 });
    expect(resolveLiveKeyAction(key('8'), BASE_CTX)).toEqual({ type: 'selectOverlayMode', mode: 5 });
    expect(resolveLiveKeyAction(key('9'), BASE_CTX)).toBeNull();
  });

  it('マップ表示オプションと効果音のトグルショートカットを解決する', () => {
    expect(resolveLiveKeyAction(key('B', { shiftKey: true }), BASE_CTX)).toEqual({
      type: 'toggleMapOption',
      option: 'borders',
    });
    expect(resolveLiveKeyAction(key('n'), BASE_CTX)).toEqual({
      type: 'toggleMapOption',
      option: 'factionNames',
    });
    expect(resolveLiveKeyAction(key('g'), BASE_CTX)).toEqual({
      type: 'toggleMapOption',
      option: 'grid',
    });
    expect(resolveLiveKeyAction(key('k'), BASE_CTX)).toEqual({
      type: 'toggleMapOption',
      option: 'coreMarker',
    });
    expect(resolveLiveKeyAction(key('M', { shiftKey: true }), BASE_CTX)).toEqual({
      type: 'toggleMapOption',
      option: 'minimap',
    });
    expect(resolveLiveKeyAction(key('S', { shiftKey: true }), BASE_CTX)).toEqual({
      type: 'toggleMapOption',
      option: 'soundMuted',
    });
  });

  it('N/Shift+N や M/Shift+M や B/Shift+B が競合せず正しく分離される', () => {
    expect(resolveLiveKeyAction(key('b'), BASE_CTX)).toEqual({ type: 'toggleMultiSelect' });
    expect(resolveLiveKeyAction(key('B', { shiftKey: true }), BASE_CTX)).toEqual({
      type: 'toggleMapOption',
      option: 'borders',
    });
    expect(resolveLiveKeyAction(key('n'), BASE_CTX)).toEqual({
      type: 'toggleMapOption',
      option: 'factionNames',
    });
    expect(resolveLiveKeyAction(key('N', { shiftKey: true }), BASE_CTX)).toEqual({
      type: 'toggleModal',
      modal: 'notifications',
    });
    expect(resolveLiveKeyAction(key('m'), BASE_CTX)).toEqual({ type: 'toggleActionMode' });
    expect(resolveLiveKeyAction(key('M', { shiftKey: true }), BASE_CTX)).toEqual({
      type: 'toggleMapOption',
      option: 'minimap',
    });
  });

  it('タイムラプス切替・パレット開閉・全体表示エイリアス・高速パンを解決する', () => {
    expect(resolveLiveKeyAction(key('t'), BASE_CTX)).toEqual({ type: 'toggleTimelapse' });
    expect(resolveLiveKeyAction(key('p'), BASE_CTX)).toEqual({ type: 'togglePaintPalette' });
    expect(resolveLiveKeyAction(key('0'), BASE_CTX)).toEqual({ type: 'fitBoard' });
    expect(resolveLiveKeyAction(key('ArrowLeft'), BASE_CTX)).toEqual({
      type: 'pan',
      dx: LIVE_PAN_STEP_PX,
      dy: 0,
    });
    expect(resolveLiveKeyAction(key('ArrowLeft', { shiftKey: true }), BASE_CTX)).toEqual({
      type: 'pan',
      dx: LIVE_FAST_PAN_STEP_PX,
      dy: 0,
    });
  });

  it('確認操作ONかつ選択中マスがあるときのみ Enter で実行を返す', () => {
    expect(resolveLiveKeyAction(key('Enter'), BASE_CTX)).toBeNull();
    expect(
      resolveLiveKeyAction(key('Enter'), { ...BASE_CTX, hasSelectedCell: true, confirmTapMode: false })
    ).toBeNull();
    expect(
      resolveLiveKeyAction(key('Enter'), { ...BASE_CTX, hasSelectedCell: true, confirmTapMode: true })
    ).toEqual({ type: 'executeSelectedCell' });
  });

  it('編集中はモーダル起動をブロックし、割譲編集中は K を中核印トグルに奪わない', () => {
    const cessionCtx: LiveKeyContext = { ...BASE_CTX, isCessionEdit: true };
    expect(resolveLiveKeyAction(key('r'), cessionCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('e'), cessionCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('t'), cessionCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('k'), cessionCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('n'), cessionCtx)).toEqual({
      type: 'toggleMapOption',
      option: 'factionNames',
    });
  });

  it('確認ダイアログ表示中や Ctrl/Meta/Alt 修飾キー併用時は無視する', () => {
    expect(resolveLiveKeyAction(key('e'), { ...BASE_CTX, hasConfirmDialog: true })).toBeNull();
    expect(resolveLiveKeyAction(key('e', { ctrlKey: true }), BASE_CTX)).toBeNull();
    expect(resolveLiveKeyAction(key('n', { metaKey: true }), BASE_CTX)).toBeNull();
    expect(resolveLiveKeyAction(key('g', { altKey: true }), BASE_CTX)).toBeNull();
  });

  it('複数選択モード中のクリア・塗れないマス解除・一括実行・パレット開閉を解決する', () => {
    const msCtx: LiveKeyContext = { ...BASE_CTX, isMultiSelectActive: true };
    expect(resolveLiveKeyAction(key('k'), msCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('Delete'), msCtx)).toEqual({ type: 'clearMultiSelect' });
    expect(resolveLiveKeyAction(key('Backspace'), msCtx)).toEqual({ type: 'clearMultiSelect' });
    expect(resolveLiveKeyAction(key('x'), msCtx)).toEqual({ type: 'removeSkippedMultiSelect' });
    expect(resolveLiveKeyAction(key('Enter'), msCtx)).toEqual({ type: 'executeMultiSelect' });
    expect(resolveLiveKeyAction(key('p'), msCtx)).toEqual({ type: 'togglePaintPalette' });

    // Shift 併用時は誤発火しない
    expect(resolveLiveKeyAction(key('Delete', { shiftKey: true }), msCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('X', { shiftKey: true }), msCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('Enter', { shiftKey: true }), msCtx)).toBeNull();

    // 一括実行中はすべて無効
    const runningCtx: LiveKeyContext = {
      ...BASE_CTX,
      isMultiSelectActive: true,
      isMultiSelectRunning: true,
    };
    expect(resolveLiveKeyAction(key('Delete'), runningCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('x'), runningCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('Enter'), runningCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('p'), runningCtx)).toBeNull();
  });

  it('領土割譲編集中の Delete / Backspace で選択クリアを解決し、他モードでは誤発火しない', () => {
    const cessionCtx: LiveKeyContext = { ...BASE_CTX, isCessionEdit: true };
    expect(resolveLiveKeyAction(key('Delete'), cessionCtx)).toEqual({ type: 'clearCessionSelection' });
    expect(resolveLiveKeyAction(key('Backspace'), cessionCtx)).toEqual({ type: 'clearCessionSelection' });
    expect(resolveLiveKeyAction(key('x'), cessionCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('p'), cessionCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('Enter'), cessionCtx)).toBeNull();

    // 通常画面・自動塗り編集中では誤発火しない
    expect(resolveLiveKeyAction(key('Delete'), BASE_CTX)).toBeNull();
    expect(resolveLiveKeyAction(key('Backspace'), BASE_CTX)).toBeNull();
    expect(resolveLiveKeyAction(key('x'), BASE_CTX)).toBeNull();
    const apCtx: LiveKeyContext = { ...BASE_CTX, isAutoPaintEdit: true };
    expect(resolveLiveKeyAction(key('Delete'), apCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('p'), apCtx)).toBeNull();
  });

  it('Shift+B / B のキーリピートを無視し、複数選択中の Shift 先離しでも誤解除しない', () => {
    const msCtx: LiveKeyContext = { ...BASE_CTX, isMultiSelectActive: true };
    // Shift+B 初回押下 -> 反復 -> Shift解除後の B 反復 -> B解放 -> 新規の独立した B 押下
    expect(resolveLiveKeyAction(key('B', { shiftKey: true, repeat: false }), msCtx)).toEqual({
      type: 'toggleMapOption',
      option: 'borders',
    });
    expect(resolveLiveKeyAction(key('B', { shiftKey: true, repeat: true }), msCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('b', { shiftKey: false, repeat: true }), msCtx)).toBeNull();
    expect(resolveLiveKeyAction(key('b', { shiftKey: false, repeat: false }), msCtx)).toEqual({
      type: 'toggleMultiSelect',
    });
    expect(resolveLiveKeyAction(key('B', { shiftKey: true, repeat: true }), BASE_CTX)).toBeNull();
    expect(resolveLiveKeyAction(key('b', { shiftKey: false, repeat: true }), BASE_CTX)).toBeNull();
  });

  it('Enter のキーリピートでは一括実行・単発確定を無視し、カメラ操作の長押しは維持する', () => {
    const msCtx: LiveKeyContext = { ...BASE_CTX, isMultiSelectActive: true };
    expect(resolveLiveKeyAction(key('Enter', { repeat: false }), msCtx)).toEqual({
      type: 'executeMultiSelect',
    });
    expect(resolveLiveKeyAction(key('Enter', { repeat: true }), msCtx)).toBeNull();

    const confirmCtx: LiveKeyContext = {
      ...BASE_CTX,
      hasSelectedCell: true,
      confirmTapMode: true,
    };
    expect(resolveLiveKeyAction(key('Enter', { repeat: false }), confirmCtx)).toEqual({
      type: 'executeSelectedCell',
    });
    expect(resolveLiveKeyAction(key('Enter', { repeat: true }), confirmCtx)).toBeNull();

    // カメラ操作の長押しは維持される
    expect(resolveLiveKeyAction(key('ArrowRight', { repeat: true }), BASE_CTX)).toEqual({
      type: 'pan',
      dx: -LIVE_PAN_STEP_PX,
      dy: 0,
    });
    expect(resolveLiveKeyAction(key('+', { repeat: true }), BASE_CTX)).toEqual({
      type: 'zoom',
      factor: 1.25,
    });
    expect(resolveLiveKeyAction(key('-', { repeat: true }), BASE_CTX)).toEqual({
      type: 'zoom',
      factor: 1 / 1.25,
    });
  });
});
