import { FactionSummary, PALETTE_HEX } from '../../shared/protocol';

export interface FactionRenameDraft {
  value: string;
  expectedName: string;
  entityGeneration: string;
  seasonId: number | null;
}

export interface AdminFactionsTabProps {
  factions: FactionSummary[];
  factionNameMaxLen: number;
  renameInputs: Record<number, FactionRenameDraft>;
  busy: boolean;
  onChangeRenameInput: (factionId: number, value: string, currentName: string) => void;
  onConfirmRenameBase: (factionId: number, currentName: string) => void;
  onRenameFaction: (factionId: number, expectedName: string) => void | Promise<void>;
  onDeleteFaction: (factionId: number, name: string) => void | Promise<void>;
}

export function AdminFactionsTab({
  factions,
  factionNameMaxLen,
  renameInputs,
  busy,
  onChangeRenameInput,
  onConfirmRenameBase,
  onRenameFaction,
  onDeleteFaction,
}: AdminFactionsTabProps) {
  return (
    <section class="admin-card">
      <h2 style={{ marginBottom: '12px' }}>勢力管理</h2>

      <div>
        <div class="section-title">勢力一覧（名前変更・強制解散）</div>
        <div class="admin-account-preview">
          {factions.length === 0 ? (
            <div class="field-hint">勢力がありません。</div>
          ) : (
            factions.map((f) => {
              const draft = renameInputs[f.id];
              const hasBaseConflict = draft !== undefined && draft.expectedName !== f.name;
              const expectedName = draft ? draft.expectedName : f.name;
              return (
                <div key={f.id} class="admin-account-row" style={{ gap: '6px', flexWrap: 'wrap' }}>
                  <span style={{ display: 'flex', alignItems: 'center', gap: '4px', minWidth: 0 }}>
                    <span class="color-dot" style={{ background: PALETTE_HEX[f.color_id] }} />
                    <strong>{f.name}</strong>
                    <span style={{ color: 'var(--text-muted)', fontSize: '11px' }}>
                      ({f.territory_count}マス)
                    </span>
                  </span>
                  <span style={{ display: 'flex', alignItems: 'center', gap: '4px' }}>
                    <input
                      class="input"
                      style={{ width: '110px', padding: '3px 6px', fontSize: '11px' }}
                      title={`最大${factionNameMaxLen}文字`}
                      placeholder="新しい名前"
                      value={draft?.value ?? ''}
                      onInput={(e) =>
                        onChangeRenameInput(f.id, (e.target as HTMLInputElement).value, f.name)
                      }
                    />
                    <button
                      type="button"
                      class="btn btn-sm"
                      disabled={busy || hasBaseConflict}
                      onClick={() => void onRenameFaction(f.id, expectedName)}
                    >
                      変更
                    </button>
                    <button
                      type="button"
                      class="btn btn-danger btn-sm"
                      disabled={busy}
                      onClick={() => void onDeleteFaction(f.id, f.name)}
                    >
                      解散
                    </button>
                  </span>
                  {hasBaseConflict && (
                    <div
                      class="field-hint"
                      role="status"
                      style={{ width: '100%', display: 'flex', alignItems: 'center', gap: '8px', marginTop: '2px' }}
                    >
                      <span>
                        編集開始時は「{draft.expectedName}」でした（現在は「{f.name}」）。
                      </span>
                      <button
                        type="button"
                        class="btn btn-sm"
                        disabled={busy}
                        onClick={() => onConfirmRenameBase(f.id, f.name)}
                      >
                        現在の名前で再確認
                      </button>
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
      </div>
    </section>
  );
}
