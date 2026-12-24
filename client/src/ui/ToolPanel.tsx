import { AllianceSupportCheckbox, type AllianceSupportProps } from './AllianceSupportCheckbox';
import { useState } from 'preact/hooks';
import {
  ActionMode,
  HoverInfo,
  PALETTE_HEX,
  SeasonPhase,
  UserProfile,
} from '../shared/protocol';
import { PaintActionButton } from './HudSubcomponents';
import { IconDevelop, IconAuto, IconHelp, IconPalette, IconPipette, IconSelectBox } from './Icons';
import { useCompactViewport } from './useCompactViewport';
import { ColorPaletteGrid } from './ColorPaletteGrid';

export interface ToolPanelProps {
  supportOption?: AllianceSupportProps;
  actionMode: ActionMode;
  availableAp: number;
  phase: SeasonPhase;
  user: UserProfile | null;
  canRecolor: boolean;
  effectivePaintColorId: number | null;
  myFactionColorId: number | null;
  paintPaletteOpen: boolean;
  eyedropperActive: boolean;
  selectedColorId: number;
  recentColors: readonly number[];
  isAutoPaintRunning: boolean;
  hasAutoPaintDraft: boolean;
  autoPaintButtonTitle: string;
  confirmTapMode: boolean;
  subscribeInspect: (cb: () => void) => () => void;
  getActiveInfo: () => HoverInfo | null;
  onSelectPaintMode: () => void;
  onSelectRecolorMode: () => void;
  onSelectDevelopMode?: () => void;
  onOpenAutoPaintModal: () => void;
  onResetPaintColorToFaction: () => void;
  onTogglePaintPalette: () => void;
  onToggleEyedropper: () => void;
  onSelectPaintColor: (colorId: number) => void;
  onSelectRecolorColor: (colorId: number) => void;
  onOpenAuthModal: () => void;
  onOpenHelpModal: () => void;
  onZoomIn: () => void;
  onZoomOut: () => void;
  onToggleConfirmTapMode: (checked: boolean) => void;
  onEnterMultiSelect: () => void;
}

/** 塗抹・色変更・自動塗り・256色パレット・ズーム/操作設定を提供するツールパネル */
export function ToolPanel(props: ToolPanelProps) {
  const { isMobile, isTouchUi } = useCompactViewport();
  const [collapsed, setCollapsed] = useState(false);
  if (!props.user) {
    return (
      <aside class="tool-panel viewer-bar" aria-label="盤面の閲覧">
        <ZoomButtons {...props} isTouchUi={isTouchUi} />
        <button
          type="button"
          class="btn btn-sm btn-with-icon"
          title="遊び方・操作方法・ルールのマニュアルを開く (?)"
          aria-label="遊び方：ゲームルールを開く"
          onClick={props.onOpenHelpModal}
        >
          <IconHelp class="ui-icon-sm" />
          <span>遊び方</span>
        </button>
        <button type="button" class="btn btn-primary btn-sm" onClick={props.onOpenAuthModal}>
          ログイン / 登録
        </button>
      </aside>
    );
  }
  const folded = isMobile && collapsed;

  return (
    <aside class={folded ? 'tool-panel collapsed' : 'tool-panel'}>
      {isMobile && (
        <button
          type="button"
          class="mode-btn tool-panel-toggle"
          aria-expanded={!folded}
          aria-label={folded ? '操作パネルを展開' : '操作パネルを折りたたむ'}
          onClick={() => setCollapsed((prev) => !prev)}
        >
          {folded ? '▲ 操作' : <span aria-hidden="true">×</span>}
        </button>
      )}
      {!folded && <ToolPanelContents {...props} isTouchUi={isTouchUi} />}
    </aside>
  );
}

function ToolPanelContents(props: ToolPanelProps & { isTouchUi: boolean }) {
  const {
    isTouchUi,
    actionMode,
    availableAp,
    phase,
    user,
    canRecolor,
    effectivePaintColorId,
    myFactionColorId,
    paintPaletteOpen,
    eyedropperActive,
    selectedColorId,
    recentColors,
    isAutoPaintRunning,
    hasAutoPaintDraft,
    autoPaintButtonTitle,
    confirmTapMode,
    subscribeInspect,
    getActiveInfo,
    onSelectPaintMode,
    onSelectRecolorMode,
    onSelectDevelopMode,
    onOpenAutoPaintModal,
    onResetPaintColorToFaction,
    onTogglePaintPalette,
    onToggleEyedropper,
    onSelectPaintColor,
    onSelectRecolorColor,
    onToggleConfirmTapMode,
    onEnterMultiSelect,
  } = props;

  return (
    <>
      <div class="mode-switch">
        <PaintActionButton
          subscribeInspect={subscribeInspect}
          getActiveInfo={getActiveInfo}
          actionMode={actionMode}
          availableAp={availableAp}
          phase={phase}
          user={user}
          onSelectPaintMode={onSelectPaintMode}
        />
        <button
          class={`mode-btn ${actionMode === 1 ? 'active' : ''}`}
          title={
            isTouchUi
              ? '自勢力のマスの表示色を256色から自由に変更します'
              : '自勢力のマスの表示色を256色から自由に変更します (M)'
          }
          onClick={onSelectRecolorMode}
        >
          <IconPalette class="ui-icon-sm" />
          <span>マス色変更</span>
        </button>
        {onSelectDevelopMode && (
          <button
            class={`mode-btn ${actionMode === 2 ? 'active' : ''}`}
            title="APを消費して自勢力マスの開発度を上げ、毎Tickの勢力ポイント産出を増やします"
            onClick={onSelectDevelopMode}
          >
            <IconDevelop class="ui-icon-sm" />
            <span>開発</span>
          </button>
        )}
      </div>

      {actionMode === 2 ? (
        <div class="paint-color-perm-note">
          自勢力マスを選択して AP のみで開発度を +1 上げます。開発度が高いほど 1 マスのポイント産出量が増え、段階的に必要 AP も増えます。
        </div>
      ) : actionMode === 0 ? (
        <>
          {props.supportOption && <AllianceSupportCheckbox {...props.supportOption} />}
          <div class="paint-color-bar">
            <span class="paint-color-bar-label">塗る色:</span>
            <button
              type="button"
              class={`btn btn-sm ${paintPaletteOpen ? 'btn-primary' : ''}`}
              disabled={!canRecolor}
              aria-expanded={canRecolor ? paintPaletteOpen : undefined}
              title={
                canRecolor
                  ? isTouchUi
                    ? 'パレットを開閉し、塗る色・勢力色・スポイトを選択できます'
                    : 'パレットを開閉し、塗る色・勢力色・スポイトを選択できます (P)'
                  : '所属勢力でマス色変更権限がありません'
              }
              onClick={onTogglePaintPalette}
            >
              <span
                class="color-dot"
                style={{
                  background:
                    effectivePaintColorId !== null
                      ? PALETTE_HEX[effectivePaintColorId & 0xff]
                      : myFactionColorId !== null
                        ? PALETTE_HEX[myFactionColorId & 0xff]
                        : '#94a3b8',
                }}
              />
              {effectivePaintColorId !== null
                ? `色 #${effectivePaintColorId} ${paintPaletteOpen ? '▴' : '▾'}`
                : canRecolor
                  ? `勢力色 ${paintPaletteOpen ? '▴' : '▾'}`
                  : '勢力色'}
            </button>
            {canRecolor &&
              recentColors.map((cid) => (
                <button
                  key={cid}
                  type="button"
                  class={`recent-swatch ${effectivePaintColorId === cid ? 'selected' : ''}`}
                  style={{ background: PALETTE_HEX[cid] }}
                  title={`最近使った色 #${cid}`}
                  aria-label={`塗る色 #${cid}`}
                  onClick={() => onSelectPaintColor(cid)}
                />
              ))}
          </div>
          {user && user.faction_id > 0 && !canRecolor && (
            <div class="paint-color-perm-note">
              ※所属勢力でマス色変更権限がないため勢力色のみ使用できます
            </div>
          )}
          {paintPaletteOpen && canRecolor && (
            <div class="paint-palette-box">
              <div class="palette-tools-row">
                <button
                  type="button"
                  class={`btn btn-sm ${effectivePaintColorId === null ? 'btn-primary' : ''}`}
                  title="勢力代表色で塗ります（重ね塗り時は既存マスの色を維持）"
                  onClick={onResetPaintColorToFaction}
                >
                  {myFactionColorId !== null && (
                    <span
                      class="color-dot"
                      style={{ background: PALETTE_HEX[myFactionColorId & 0xff] }}
                    />
                  )}
                  勢力色
                </button>
                <button
                  type="button"
                  class={`btn btn-sm btn-with-icon ${eyedropperActive ? 'btn-primary' : ''}`}
                  title={
                    isTouchUi
                      ? 'マップ上のマスをタップして塗る色を拾います'
                      : 'マップ上のマスをクリック（または右クリック）して塗る色を拾います (I)'
                  }
                  onClick={onToggleEyedropper}
                >
                  <IconPipette class="ui-icon-sm" />
                  <span>
                    スポイト{!isTouchUi && <span class="desktop-only-inline"> (I)</span>}
                  </span>
                </button>
              </div>
              <ColorPaletteGrid
                selectedColorId={effectivePaintColorId}
                ariaLabelPrefix="塗るカラー"
                onSelect={onSelectPaintColor}
              />
            </div>
          )}
        </>
      ) : (
        <>
          <div class="palette-tools-row">
            <button
              type="button"
              class={`btn btn-sm btn-with-icon ${eyedropperActive ? 'btn-primary' : ''}`}
              title={
                isTouchUi
                  ? 'マップ上のマスをタップして色を拾います'
                  : 'マップ上のマスをクリック（または右クリック）して色を拾います (I)'
              }
              onClick={onToggleEyedropper}
            >
              <IconPipette class="ui-icon-sm" />
              <span>
                スポイト{!isTouchUi && <span class="desktop-only-inline"> (I)</span>}
              </span>
            </button>
            <span style={{ fontSize: '11px', color: 'var(--text-muted)' }}>
              選択中:{' '}
              <span
                class="color-dot"
                style={{ background: PALETTE_HEX[selectedColorId] }}
              />
              #{selectedColorId}
            </span>
          </div>
          {recentColors.length > 0 && (
            <div class="recent-colors-row" title="最近使った色">
              {recentColors.map((cid) => (
                <button
                  key={cid}
                  type="button"
                  class={`recent-swatch ${selectedColorId === cid ? 'selected' : ''}`}
                  style={{ background: PALETTE_HEX[cid] }}
                  title={`最近使った色 #${cid}`}
                  aria-label={`最近使ったカラー #${cid}`}
                  onClick={() => onSelectRecolorColor(cid)}
                />
              ))}
            </div>
          )}
          <ColorPaletteGrid
            selectedColorId={selectedColorId}
            onSelect={onSelectRecolorColor}
          />
        </>
      )}

      <div class="tool-footer">
        <div class="tool-footer-controls">
          <ZoomButtons {...props} isTouchUi={isTouchUi} />
          {!isTouchUi && (
            <>
              <span class="tool-footer-sep" aria-hidden="true" />
              <label
                class="confirm-tap-toggle"
                title="ONにするとPCでも1クリック目で選択・2クリック目または実行ボタン・Enterキーで確定になります（誤クリック防止） (C)"
              >
                <input
                  type="checkbox"
                  checked={confirmTapMode}
                  onChange={(e) => onToggleConfirmTapMode((e.target as HTMLInputElement).checked)}
                />
                <span>確認操作</span>
              </label>
            </>
          )}
        </div>
        <div class="tool-footer-actions">
          <button
            type="button"
            class="btn btn-sm btn-with-icon"
            title={
              isTouchUi
                ? '複数選択画面に切り替えて、一括で塗り・色変更を実行します'
                : '複数選択画面に切り替えて、一括で塗り・色変更を実行します (B)'
            }
            onClick={onEnterMultiSelect}
          >
            <IconSelectBox class="ui-icon-sm" />
            <span>複数選択</span>
          </button>
          <button
            type="button"
            class={`btn btn-sm btn-with-icon ${
              hasAutoPaintDraft
                ? 'mode-btn-autopaint-draft'
                : isAutoPaintRunning
                  ? 'mode-btn-autopaint-on'
                  : ''
            }`}
            title={isTouchUi ? autoPaintButtonTitle : `${autoPaintButtonTitle} (A)`}
            aria-label={`自動塗り設定を開く、${isAutoPaintRunning ? '稼働中' : '停止中'}${hasAutoPaintDraft ? '、未保存の下書きあり' : ''}`}
            onClick={onOpenAutoPaintModal}
          >
            {!isAutoPaintRunning && !hasAutoPaintDraft && <IconAuto class="ui-icon-sm" />}
            <span class="autopaint-status">
              自動 {isAutoPaintRunning ? 'ON' : 'OFF'}
              {hasAutoPaintDraft && <small>下書きあり</small>}
            </span>
          </button>
        </div>
      </div>
    </>
  );
}

function ZoomButtons({
  onZoomIn, onZoomOut, isTouchUi,
}: Pick<ToolPanelProps, 'onZoomIn' | 'onZoomOut'> & { isTouchUi: boolean }) {
  return (
    <>
      <button
        type="button"
        class="btn btn-sm"
        title={isTouchUi ? 'マップを拡大' : 'マップを拡大 (+)'}
        aria-label="マップを拡大"
        onClick={onZoomIn}
      >
        ＋
      </button>
      <button
        type="button"
        class="btn btn-sm"
        title={isTouchUi ? 'マップを縮小' : 'マップを縮小 (-)'}
        aria-label="マップを縮小"
        onClick={onZoomOut}
      >
        －
      </button>
    </>
  );
}
