import { useMemo, useRef } from 'preact/hooks';
import { resolveStableTrucePartnerSet, warCount } from '../../shared/diplomacy';
import type { DiplomacyState, FactionSummary } from '../../shared/protocol';

interface UseAppDiplomacySetsParams {
  diplomacy: DiplomacyState;
  userFactionId: number | undefined;
  factions: FactionSummary[];
}

export function useAppDiplomacySets({
  diplomacy,
  userFactionId,
  factions,
}: UseAppDiplomacySetsParams) {
  const activeWarCount = useMemo(
    () => warCount(diplomacy.wars, diplomacy.campaigns),
    [diplomacy.wars, diplomacy.campaigns]
  );

  const myWarSet = useMemo(() => {
    const set = new Set<number>();
    const myFid = userFactionId ?? 0;
    if (myFid <= 0) return set;
    for (const w of diplomacy.wars) {
      if (w.faction_a === myFid) set.add(w.faction_b);
      if (w.faction_b === myFid) set.add(w.faction_a);
    }
    return set;
  }, [diplomacy.wars, userFactionId]);

  const myTruceSetRef = useRef<Set<number>>(new Set());
  const myTruceSet = useMemo(() => {
    const stable = resolveStableTrucePartnerSet(
      myTruceSetRef.current,
      diplomacy.truces,
      userFactionId ?? 0
    );
    myTruceSetRef.current = stable;
    return stable;
  }, [diplomacy.truces, userFactionId]);

  const factionMap = useMemo(() => new Map(factions.map((f) => [f.id, f])), [factions]);
  const factionMapRef = useRef(factionMap);
  factionMapRef.current = factionMap;

  return {
    activeWarCount,
    myWarSet,
    myTruceSet,
    factionMap,
    factionMapRef,
  };
}
