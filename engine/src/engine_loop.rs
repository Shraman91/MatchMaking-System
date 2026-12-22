use std::{
    collections::{BTreeSet, HashMap},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use log::{info, warn};

use crate::{
    bucket_expansion::{is_within_range, latency_limit},
    models::{Match, Role, Team},
    redis_client::{QueuedPlayer, RedisClient},
    scoring::QualityDetails,
    team_formation::{form_teams, MATCH_SIZE, TEAM_SIZE},
};

const CANDIDATE_LIMIT: usize = 14;
const ROSTER_LIMIT: usize = 24;
const MATCHES_PER_TICK: usize = 64;

pub struct Engine {
    pub redis_url: String,
    pub regions: Vec<String>,
    pub role_queue: bool,
}

impl Engine {
    pub async fn run(&self) {
        let shutdown = tokio::signal::ctrl_c();
        tokio::pin!(shutdown);
        let mut client = loop {
            tokio::select! {
                _ = &mut shutdown => return,
                result = RedisClient::new(&self.redis_url) => match result {
                    Ok(client) => break client,
                    Err(error) => warn!("Waiting for Redis: {error}"),
                },
            }
            tokio::select! {
                _ = &mut shutdown => return,
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        };
        info!(
            "Watching regions {:?}, role queue: {}",
            self.regions, self.role_queue
        );
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = &mut shutdown => return,
                _ = tick.tick() => {
                    for region in &self.regions {
                        if let Err(error) = self.process_region(&mut client, region).await {
                            warn!("Matchmaking failed in {region}: {error}");
                        }
                    }
                }
            }
        }
    }

    async fn process_region(
        &self,
        client: &mut RedisClient,
        region: &str,
    ) -> redis::RedisResult<()> {
        let queued = client.pull_candidates(region).await?;
        if queued.len() < MATCH_SIZE {
            return Ok(());
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let groups = ready_groups(&queued, now);
        let mut available: BTreeSet<_> = (0..groups.len()).collect();
        let mut commits = 0;
        for anchor in 0..groups.len() {
            if !available.contains(&anchor) {
                continue;
            }
            let mut fixed_solos = [0; 3];
            let options: Vec<_> = std::iter::once(anchor)
                .chain(available.iter().copied().filter(|&other| {
                    other != anchor && compatible(&groups[anchor], &groups[other], now)
                }))
                .filter(|&index| {
                    if !self.role_queue || groups[index].len() != 1 {
                        return true;
                    }
                    let (slot, limit) = match groups[index][0].player.role {
                        Some(Role::Tank) => (0, 3),
                        Some(Role::Dps) => (1, 5),
                        Some(Role::Support) => (2, 5),
                        _ => return true,
                    };
                    fixed_solos[slot] += 1;
                    fixed_solos[slot] <= limit
                })
                .take(CANDIDATE_LIMIT)
                .collect();
            if let Some(proposal) = best_roster(&groups, &options, now, self.role_queue) {
                let match_data = Match {
                    id: uuid::Uuid::new_v4().to_string(),
                    region: region.to_string(),
                    team1: proposal.team1,
                    team2: proposal.team2,
                    quality_score: proposal.details.percentage(),
                    created_at: now,
                    quality_details: Some(proposal.details),
                };
                let players: Vec<_> = proposal
                    .indices
                    .iter()
                    .flat_map(|&index| groups[index].iter().copied())
                    .collect();
                if !client.commit_match(&match_data, &players).await? {
                    // Another operation changed the snapshot. Reload it on the next tick.
                    break;
                }
                for index in proposal.indices {
                    available.remove(&index);
                }
                info!(
                    "Formed match {} in {} with quality {:.1}",
                    match_data.id, region, match_data.quality_score
                );
                commits += 1;
                if commits == MATCHES_PER_TICK || available.is_empty() {
                    break;
                }
            }
        }
        Ok(())
    }
}

fn compatible(left: &[&QueuedPlayer], right: &[&QueuedPlayer], now: u64) -> bool {
    left.iter().all(|l| {
        right.iter().all(|r| {
            let l = &l.player;
            let r = &r.player;
            let wait = now.saturating_sub(l.queued_at.max(r.queued_at));
            is_within_range(l.mmr, r.mmr, wait)
        })
    })
}

fn ready_groups(queued: &[QueuedPlayer], now: u64) -> Vec<Vec<&QueuedPlayer>> {
    let mut party_index = HashMap::<&str, usize>::new();
    let mut groups: Vec<Vec<&QueuedPlayer>> = Vec::new();
    for row in queued {
        let index = match row.player.party_id.as_deref() {
            Some(party) => *party_index.entry(party).or_insert(groups.len()),
            None => groups.len(),
        };
        if index == groups.len() {
            groups.push(Vec::new());
        }
        groups[index].push(row);
    }
    groups.retain(|group| {
        group.len() <= TEAM_SIZE
            && group.iter().all(|row| {
                row.player.latency <= latency_limit(now.saturating_sub(row.player.queued_at))
            })
            && compatible(group, group, now)
    });
    // A legacy party may have joined in separate requests. Use its youngest member's wait.
    groups.sort_by_key(|group| {
        let last = group.last().unwrap();
        (last.player.queued_at, last.player.id.as_str())
    });
    groups
}

struct Proposal {
    indices: Vec<usize>,
    team1: Team,
    team2: Team,
    details: QualityDetails,
}

fn best_roster(
    groups: &[Vec<&QueuedPlayer>],
    options: &[usize],
    now: u64,
    role_queue: bool,
) -> Option<Proposal> {
    let capacities = options
        .iter()
        .map(|&index| groups[index].len())
        .sum::<usize>();
    if capacities < MATCH_SIZE {
        return None;
    }

    // Build the compatibility graph once, then enumerate cliques of exactly ten players.
    let mut neighbors = vec![0usize; options.len()];
    for (i, &left) in options.iter().enumerate() {
        for (j, &right) in options.iter().enumerate().skip(i + 1) {
            if compatible(&groups[left], &groups[right], now) {
                neighbors[i] |= 1 << j;
            }
        }
    }
    let mut best: Option<Proposal> = None;
    let mut valid = 0;
    let mut stack = vec![(1usize, neighbors[0], groups[options[0]].len())];
    while let Some((chosen, mut remaining, count)) = stack.pop() {
        if count == MATCH_SIZE {
            let indices: Vec<_> = options
                .iter()
                .enumerate()
                .filter(|(i, _)| chosen & (1 << i) != 0)
                .map(|(_, &index)| index)
                .collect();
            let roster: Vec<Vec<_>> = indices
                .iter()
                .map(|&index| groups[index].iter().map(|row| &row.player).collect())
                .collect();
            if let Some((team1, team2, details)) = form_teams(&roster, role_queue, now) {
                valid += 1;
                if best
                    .as_ref()
                    .is_none_or(|current| details.cost() < current.details.cost())
                {
                    best = Some(Proposal {
                        indices,
                        team1,
                        team2,
                        details,
                    });
                }
                if valid == ROSTER_LIMIT {
                    break;
                }
            }
            continue;
        }
        let capacity: usize = options
            .iter()
            .enumerate()
            .filter(|(i, _)| remaining & (1 << i) != 0)
            .map(|(_, &index)| groups[index].len())
            .sum();
        if count + capacity < MATCH_SIZE {
            continue;
        }
        let next = remaining.trailing_zeros() as usize;
        remaining &= !(1 << next);
        stack.push((chosen, remaining, count));
        let next_count = count + groups[options[next]].len();
        if next_count <= MATCH_SIZE {
            stack.push((
                chosen | (1 << next),
                remaining & neighbors[next],
                next_count,
            ));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Player;

    fn player(id: usize, mmr: i32, role: Option<Role>, party: Option<&str>) -> QueuedPlayer {
        QueuedPlayer {
            player: Player {
                id: format!("{id:02}"),
                mmr,
                region: "na-east".to_string(),
                latency: 30,
                role,
                assigned_role: None,
                party_id: party.map(str::to_owned),
                behavior_score: 10_000,
                queued_at: 100,
            },
            raw: String::new(),
        }
    }

    #[test]
    fn rejects_opposite_skill_extremes_even_when_both_fit_the_anchor() {
        let mut rows = vec![player(0, 1000, None, None)];
        rows.extend((1..9).map(|id| player(id, 925, None, None)));
        rows.push(player(9, 1075, None, None));
        let groups = ready_groups(&rows, 100);
        assert!(best_roster(&groups, &(0..10).collect::<Vec<_>>(), 100, false).is_none());
        assert!(best_roster(&groups, &(0..10).collect::<Vec<_>>(), 105, false).is_some());
    }

    #[test]
    fn replaces_an_incompatible_role_and_keeps_party_together() {
        let roles = [
            Role::Tank,
            Role::Flex,
            Role::Tank,
            Role::Tank,
            Role::Dps,
            Role::Dps,
            Role::Dps,
            Role::Support,
            Role::Support,
            Role::Support,
            Role::Support,
        ];
        let rows: Vec<_> = roles
            .into_iter()
            .enumerate()
            .map(|(i, role)| player(i, 1000 + i as i32, Some(role), (i < 2).then_some("party")))
            .collect();
        let groups = ready_groups(&rows, 100);
        let proposal =
            best_roster(&groups, &(0..groups.len()).collect::<Vec<_>>(), 100, true).unwrap();
        assert_eq!(
            proposal
                .team1
                .players
                .iter()
                .filter(|p| p.party_id.is_some())
                .count(),
            2
        );
        for team in [proposal.team1, proposal.team2] {
            for (role, count) in [(Role::Tank, 1), (Role::Dps, 2), (Role::Support, 2)] {
                assert_eq!(
                    team.players
                        .iter()
                        .filter(|p| p.assigned_role == Some(role))
                        .count(),
                    count
                );
            }
        }
    }
}
