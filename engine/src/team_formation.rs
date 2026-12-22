use crate::models::{Player, Role, Team};
use crate::scoring::{role_gap, QualityDetails};

pub const TEAM_SIZE: usize = 5;
pub const MATCH_SIZE: usize = 2 * TEAM_SIZE;
const ROLE_SLOTS: [(Role, usize); 3] = [(Role::Tank, 1), (Role::Dps, 2), (Role::Support, 2)];

fn team(players: impl Iterator<Item = Player>) -> Team {
    let players: Vec<_> = players.collect();
    let sum: i64 = players.iter().map(|p| i64::from(p.mmr)).sum();
    Team {
        avg_mmr: (sum / TEAM_SIZE as i64) as i32,
        players,
    }
}

fn role_assignments(mut team: Team, role_queue: bool) -> Vec<Team> {
    for player in &mut team.players {
        player.assigned_role = None;
    }
    if !role_queue {
        return vec![team];
    }

    let mut remaining = ROLE_SLOTS;
    for player in &mut team.players {
        if let Some(role) = player.role.filter(|role| *role != Role::Flex) {
            let (_, count) = remaining
                .iter_mut()
                .find(|(slot, _)| *slot == role)
                .unwrap();
            if *count == 0 {
                return Vec::new();
            }
            *count -= 1;
            player.assigned_role = Some(role);
        }
    }

    fn assign(team: &mut Team, index: usize, slots: &mut [(Role, usize)], output: &mut Vec<Team>) {
        let Some(next) =
            (index..team.players.len()).find(|&i| team.players[i].assigned_role.is_none())
        else {
            output.push(team.clone());
            return;
        };
        for slot in 0..slots.len() {
            if slots[slot].1 > 0 {
                slots[slot].1 -= 1;
                team.players[next].assigned_role = Some(slots[slot].0);
                assign(team, next + 1, slots, output);
                team.players[next].assigned_role = None;
                slots[slot].1 += 1;
            }
        }
    }

    let mut output = Vec::new();
    assign(&mut team, 0, &mut remaining, &mut output);
    output
}

pub fn form_teams(
    groups: &[Vec<&Player>],
    role_queue: bool,
    now: u64,
) -> Option<(Team, Team, QualityDetails)> {
    if groups.is_empty() || groups.iter().map(Vec::len).sum::<usize>() != MATCH_SIZE {
        return None;
    }
    let mut best = None;
    let mut best_cost = f64::INFINITY;
    // Keep the anchor on the first team to skip equivalent mirrored splits.
    for mask in (1..(1usize << groups.len())).step_by(2) {
        let first = |index| mask & (1usize << index) != 0;
        let count: usize = groups
            .iter()
            .enumerate()
            .filter(|(i, _)| first(*i))
            .map(|(_, group)| group.len())
            .sum();
        if count != TEAM_SIZE {
            continue;
        }
        let build = |side| {
            team(
                groups
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| first(*i) == side)
                    .flat_map(|(_, group)| group.iter().map(|player| (*player).clone())),
            )
        };
        let left = build(true);
        let right = build(false);
        let baseline = QualityDetails::from_teams(&left, &right, now);
        if baseline.team_mmr_gap > 100.0 || baseline.cost() >= best_cost {
            continue;
        }
        let right_assignments = role_assignments(right, role_queue);
        'assignments: for left in role_assignments(left, role_queue) {
            for right in &right_assignments {
                let mut details = baseline.clone();
                details.role_mmr_gap = role_gap(&left, right);
                let cost = details.cost();
                let perfect_split = details.team_mmr_gap == 0.0
                    && details.role_mmr_gap == 0.0
                    && details.party_size_imbalance == 0;
                if perfect_split {
                    return Some((left, right.clone(), details));
                }
                if cost < best_cost {
                    best_cost = cost;
                    best = Some((left.clone(), right.clone(), details));
                }
                if cost == baseline.cost() {
                    break 'assignments;
                }
            }
        }
    }
    best
}
