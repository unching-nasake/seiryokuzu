CREATE VIEW war_roster AS SELECT p.*,m.alliance_id,f.id IS NOT NULL alive,
          CASE
            WHEN f.is_extinct=1 THEN NULL
            WHEN p.seat IS NULL THEN p.fid
            WHEN m.alliance_id IS NOT NULL THEN
              (SELECT faction_id FROM live_alliance_members WHERE alliance_id=m.alliance_id ORDER BY designated DESC,id LIMIT 1)
            WHEN p.protectorate_id IS NOT NULL AND EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.protectorate_id) THEN p.fid
            ELSE NULL
          END representative,
          (p.protectorate_id IS NOT NULL AND EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.protectorate_id)) protectorate_active,
          (p.defense_protectorate_id IS NULL
            OR EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.defense_protectorate_id AND pr.suzerain_faction_id=p.defense_suzerain_fid)
            OR EXISTS(SELECT 1 FROM diplomacy_wars dw WHERE dw.season_id=c.season_id AND dw.war_id=p.war_id
                      AND (dw.faction_a=p.defense_suzerain_fid OR dw.faction_b=p.defense_suzerain_fid))
            OR EXISTS(SELECT 1 FROM war_wait ww WHERE ww.war_id=p.war_id AND ww.defender=p.defense_suzerain_fid)
          ) defense_invite_active
          FROM war_members p JOIN campaigns c ON c.id=p.war_id
          LEFT JOIN alliance_members m ON p.seat=m.id
          LEFT JOIN factions f ON f.season_id=c.season_id AND f.id=p.fid
