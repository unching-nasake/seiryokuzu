use super::*;

/// 自領から隣接する陸地への有向辺を数える。空き地か他勢力かは交戦状態に依存しない。
#[derive(Default, Debug, PartialEq)]
struct Edges {
    neutral: usize,
    foreign: usize,
}

#[derive(Default)]
pub(super) struct Borders {
    by_faction: HashMap<u16, Edges>,
    #[cfg(test)]
    visits: usize,
}

fn neighbors(board: &Board, x: usize, y: usize, mut visit: impl FnMut(u16)) {
    for ny in y.saturating_sub(1)..=(y + 1).min(board.height - 1) {
        for nx in x.saturating_sub(1)..=(x + 1).min(board.width - 1) {
            let cell = board.cells[board.idx(nx, ny)];
            if (nx, ny) != (x, y) && cell.is_land() {
                visit(cell.faction_id);
            }
        }
    }
}

impl Borders {
    pub(super) fn has_contact(&self, fid: u16) -> bool {
        self.by_faction.get(&fid).is_some_and(|edges| edges.foreign > 0)
    }

    pub(super) fn only_neutral(
        &mut self,
        board: &Board,
        fid: u16,
        owned: &[(usize, usize)],
        mut expired: impl FnMut() -> bool,
    ) -> Option<bool> {
        let edges = match self.by_faction.entry(fid) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let mut edges = Edges::default();
                // 同Tickの再取得で所有一覧に同じ座標が複数残る場合がある。
                let mut seen = HashSet::new();
                for (i, &(x, y)) in owned.iter().enumerate() {
                    if i % 64 == 0 && expired() {
                        return None;
                    }
                    #[cfg(test)]
                    {
                        self.visits += 1;
                    }
                    let idx = board.idx(x, y);
                    if board.cells[idx].faction_id != fid || !seen.insert(idx) {
                        continue;
                    }
                    neighbors(board, x, y, |other| {
                        if other == 0 {
                            edges.neutral += 1;
                        } else if other != fid {
                            edges.foreign += 1;
                        }
                    });
                }
                entry.insert(edges)
            }
        };
        Some(edges.neutral > 0 && edges.foreign == 0)
    }

    // 変更セルから出る辺と、隣接勢力から変更セルへ入る辺を同時に差し替える。
    pub(super) fn transfer(&mut self, board: &Board, x: usize, y: usize, old: u16, new: u16) {
        if self.by_faction.is_empty() || old == new {
            return;
        }
        neighbors(board, x, y, |other| {
            for (from, to, add) in [
                (old, other, false),
                (other, old, false),
                (new, other, true),
                (other, new, true),
            ] {
                if from == 0 || from == to {
                    continue;
                }
                if let Some(edges) = self.by_faction.get_mut(&from) {
                    let count = if to == 0 {
                        &mut edges.neutral
                    } else {
                        &mut edges.foreign
                    };
                    if add {
                        *count += 1;
                    } else {
                        *count -= 1;
                    }
                }
            }
        });
    }

    // 一括解放後は変更前の隣接関係を復元せず、影響を受ける勢力だけ再計算する。
    pub(super) fn invalidate_extinction(
        &mut self,
        board: &Board,
        lost: u16,
        captured: (usize, usize),
        cleared: &[(usize, usize)],
    ) {
        self.by_faction.remove(&lost);
        self.by_faction
            .remove(&board.cells[board.idx(captured.0, captured.1)].faction_id);
        for &(x, y) in std::iter::once(&captured).chain(cleared) {
            if self.by_faction.is_empty() {
                break;
            }
            neighbors(board, x, y, |fid| {
                self.by_faction.remove(&fid);
            });
        }
    }
}

#[test]
fn auto_paint_default_shared_borders() {
    let mut board = Board::from_terrain(550, 250, &vec![1; 550 * 250]);
    let mut owned = Vec::new();
    for y in 0..200 {
        for x in 0..500 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            owned.push((x, y));
        }
    }
    let mut cache = Borders::default();
    let mut separate_visits = 0;
    for _ in 0..8 {
        let mut separate = Borders::default();
        assert_eq!(
            separate.only_neutral(&board, 1, &owned, || false),
            Some(true)
        );
        separate_visits += separate.visits;
        assert_eq!(cache.only_neutral(&board, 1, &owned, || false), Some(true));
    }
    assert_eq!((separate_visits, cache.visits), (800_000, 100_000));
    let corner = board.idx(500, 200);
    for (old, new) in [(0, 2), (2, 3), (3, 0)] {
        board.cells[corner].faction_id = new;
        cache.transfer(&board, 500, 200, old, new);
        assert_eq!(
            cache.only_neutral(&board, 1, &owned, || false),
            Some(new == 0)
        );
    }
    assert_eq!(cache.visits, 100_000);
}

#[test]
fn auto_paint_default_last_neutral_and_extinction() {
    let mut terrain = vec![0; 50 * 50];
    terrain[..3].fill(1);
    let mut board = Board::from_terrain(50, 50, &terrain);
    board.cells[0].faction_id = 1;
    board.cells[2].faction_id = 2;
    let mut cache = Borders::default();
    let owned = [(0, 0), (1, 0), (0, 0)];
    assert_eq!(cache.only_neutral(&board, 1, &owned, || true), None);
    assert_eq!(cache.only_neutral(&board, 1, &owned, || false), Some(true));
    board.cells[1].faction_id = 1;
    cache.transfer(&board, 1, 0, 0, 1);
    assert_eq!(
        cache.by_faction[&1],
        Edges {
            neutral: 0,
            foreign: 1
        }
    );
    // 2が中央を奪取した後、3が右端の中核を奪って2が滅亡する。
    board.cells[1].faction_id = 2;
    cache.transfer(&board, 1, 0, 1, 2);
    assert_eq!(cache.only_neutral(&board, 1, &owned, || false), Some(false));
    board.cells[1].faction_id = 0;
    board.cells[2].faction_id = 3;
    cache.invalidate_extinction(&board, 2, (2, 0), &[(1, 0)]);
    assert_eq!(cache.only_neutral(&board, 1, &owned, || false), Some(true));
}
