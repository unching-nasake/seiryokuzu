import { useRef } from 'preact/hooks';
import { useModalFocusTrap } from '../useModalFocusTrap';
import { getWarCaptureStats, resolveWarSides } from '../../shared/diplomacy';
import {
  DiplomacyState,
  FactionSummary,
} from '../../shared/protocol';
import { FactionLabel } from './FactionLabel';
import { Campaigns } from './Campaigns';
import { WarCaptureBar } from './WarCaptureBar';

export interface DiplomacyModalProps {
  factions: FactionSummary[];
  diplomacy: DiplomacyState;
  onClose: () => void;
}

/** 全勢力の交戦状況・停戦状況・設立後保護期間を一覧表示する世界情勢モーダル */
export function DiplomacyModal({
  factions,
  diplomacy,
  onClose,
}: DiplomacyModalProps) {
  const cardRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(cardRef);
  const fMap = new Map(factions.map((f) => [f.id, f]));

  const grouped = new Set(diplomacy.campaigns?.map(c => c.id));
  const single = diplomacy.wars.filter(w => !w.war_id || !grouped.has(w.war_id));
  const hasUnknownSideWar = diplomacy.wars.some((w) => !resolveWarSides(w).known);
  const allTruces = diplomacy.truces ?? [];
  const protectedFactions = factions.filter((f) => (f.protection_remaining_ticks ?? 0) > 0);

  return (
    <div class="modal-backdrop" onClick={onClose}>
      <div
        ref={cardRef}
        class="modal-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="diplomacy-modal-title"
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <div class="modal-header">
          <h2 id="diplomacy-modal-title">世界情勢</h2>
          <button class="btn btn-sm btn-exit" onClick={onClose}>
            閉じる
          </button>
        </div>

        <div class="section-title">全勢力の交戦状況</div>
        <Campaigns diplomacy={diplomacy} />
        {(single.length > 0 || !diplomacy.wars.length) && (
        <div class="table-scroll">
          <table class="list-table">
            <thead>
              <tr>
                <th class="war-col-attacker">侵略側</th>
                <th class="war-col-defender">防衛側</th>
                <th
                  class="war-cap-col"
                  title="侵略側が奪ったマス数 / 防衛側が奪ったマス数（不明時は左勢力 / 右勢力）"
                >
                  奪取数
                </th>
                <th>開戦時刻</th>
              </tr>
            </thead>
            <tbody>
              {single.map((w) => {
                const stats = getWarCaptureStats(w);
                return (
                  <tr key={`${w.faction_a}-${w.faction_b}`}>
                    {stats.known ? (
                      <>
                        <td><FactionLabel factionId={stats.attackerId} factionMap={fMap} /></td>
                        <td><FactionLabel factionId={stats.defenderId} factionMap={fMap} /></td>
                        <td class="war-cap-cell">
                          <WarCaptureBar
                            leftCount={stats.attackerCaptures}
                            rightCount={stats.defenderCaptures}
                            leftText={stats.attackerCaptures.toLocaleString()}
                            rightText={stats.defenderCaptures.toLocaleString()}
                            variant="world"
                            compact
                            title={`侵略側が奪った数: ${stats.attackerCaptures.toLocaleString()} マス / 防衛側が奪った数: ${stats.defenderCaptures.toLocaleString()} マス`}
                          />
                        </td>
                      </>
                    ) : (
                      <>
                        <td colSpan={2}>
                          <span class="war-unknown-pair">
                            <span class="mini-badge badge-war-unknown">侵略・防衛不明</span>
                            <span><FactionLabel factionId={stats.factionA} factionMap={fMap} /></span>
                            <span class="war-pair-sep" aria-hidden="true">⚔</span>
                            <span><FactionLabel factionId={stats.factionB} factionMap={fMap} /></span>
                          </span>
                        </td>
                        <td class="war-cap-cell">
                          <WarCaptureBar
                            leftCount={stats.factionACaptures}
                            rightCount={stats.factionBCaptures}
                            leftText={stats.factionACaptures.toLocaleString()}
                            rightText={stats.factionBCaptures.toLocaleString()}
                            variant="world-unknown"
                            compact
                            title={`左勢力が奪った数: ${stats.factionACaptures.toLocaleString()} マス / 右勢力が奪った数: ${stats.factionBCaptures.toLocaleString()} マス`}
                          />
                        </td>
                      </>
                    )}
                    <td style={{ color: 'var(--text-muted)' }}>
                      {new Date(w.started_at).toLocaleString('ja-JP')}
                    </td>
                  </tr>
                );
              })}
              {diplomacy.wars.length === 0 && (
                <tr>
                  <td colSpan={4} style={{ color: 'var(--text-muted)' }}>
                    現在、盤面全体で発生している戦争はありません。
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
        )}
        {hasUnknownSideWar && (
          <p class="war-unknown-footnote">
            ※ 開戦記録から侵略側・防衛側を判定できない戦争は「侵略・防衛不明」として表示しています。
          </p>
        )}

        <div class="section-title">全勢力の停戦状況</div>
        <div class="table-scroll">
          <table class="list-table">
            <thead>
              <tr>
                <th>勢力 A</th>
                <th>勢力 B</th>
                <th>残り停戦期間</th>
              </tr>
            </thead>
            <tbody>
              {allTruces.map((t) => (
                <tr key={`${t.faction_a}-${t.faction_b}`}>
                  <td><FactionLabel factionId={t.faction_a} factionMap={fMap} /></td>
                  <td><FactionLabel factionId={t.faction_b} factionMap={fMap} /></td>
                  <td style={{ color: '#6ee7b7', fontWeight: 600 }}>
                    残り {t.remaining_ticks} Tick
                  </td>
                </tr>
              ))}
              {allTruces.length === 0 && (
                <tr>
                  <td colSpan={3} style={{ color: 'var(--text-muted)' }}>
                    現在、停戦期間中の勢力はありません。
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>

        <div class="section-title">設立後保護期間中の勢力</div>
        <div class="table-scroll">
          <table class="list-table">
            <thead>
              <tr>
                <th>勢力</th>
                <th>残り保護期間</th>
              </tr>
            </thead>
            <tbody>
              {protectedFactions.map((f) => (
                <tr key={f.id}>
                  <td><FactionLabel factionId={f.id} factionMap={fMap} /></td>
                  <td style={{ color: '#7dd3fc', fontWeight: 600 }}>
                    残り {f.protection_remaining_ticks} Tick
                  </td>
                </tr>
              ))}
              {protectedFactions.length === 0 && (
                <tr>
                  <td colSpan={2} style={{ color: 'var(--text-muted)' }}>
                    現在、保護期間中の勢力はありません。
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
