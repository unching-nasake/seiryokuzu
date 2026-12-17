import { FactionSummary, PALETTE_HEX } from '../../shared/protocol';

export interface AdminFactionsTabProps {
  factions: FactionSummary[];
  factionNameMaxLen: number;
  renameInputs: Record<number, string>;
  busy: boolean;
  onChangeRenameInput: (factionId: number, value: string) => void;
  onRenameFaction: (factionId: number, expectedName: string) => void | Promise<void>;
  onDeleteFaction: (factionId: number, name: string) => void | Promise<void>;
}

export function AdminFactionsTab({
  factions,
  factionNameMaxLen,
  renameInputs,
  busy,
  onChangeRenameInput,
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
            factions.map((f) => (
              <div key={f.id} class="admin-account-row" style={{ gap: '6px' }}>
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
                    maxLength={factionNameMaxLen}
                    placeholder="新しい名前"
                    value={renameInputs[f.id] ?? ''}
                    onInput={(e) =>
                      onChangeRenameInput(f.id, (e.target as HTMLInputElement).value)
                    }
                  />
                  <button
                    type="button"
                    class="btn btn-sm"
                    disabled={busy}
                    onClick={() => void onRenameFaction(f.id, f.name)}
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
              </div>
            ))
          )}
        </div>
      </div>
    </section>
  );
}
