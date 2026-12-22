use super::*;
use std::collections::{HashSet, VecDeque};

mod actions_and_cores;
mod cell_and_config;
mod overseas_cession_and_encirclement;

fn flat_land_board(size: usize) -> Board {
    Board::from_terrain(size, size, &vec![1u8; size * size])
}

fn is_8_connected(coords: &[(u16, u16)]) -> bool {
    if coords.len() <= 1 {
        return true;
    }
    let set: HashSet<(u16, u16)> = coords.iter().copied().collect();
    let mut seen: HashSet<(u16, u16)> = HashSet::new();
    let mut q: VecDeque<(u16, u16)> = VecDeque::new();
    let start = coords[0];
    seen.insert(start);
    q.push_back(start);
    while let Some((cx, cy)) = q.pop_front() {
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let nx = cx as i32 + dx;
                let ny = cy as i32 + dy;
                if nx >= 0 && ny >= 0 {
                    let key = (nx as u16, ny as u16);
                    if set.contains(&key) && seen.insert(key) {
                        q.push_back(key);
                    }
                }
            }
        }
    }
    seen.len() == set.len()
}
