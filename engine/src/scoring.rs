use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::models::{Role, Team};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityDetails {
    pub team_mmr_gap: f64,
    pub lobby_mmr_spread: u32,
    pub average_latency_ms: f64,
    pub maximum_latency_ms: u32,
    pub role_mmr_gap: f64,
    pub party_size_imbalance: u32,
    pub average_behavior_score: f64,
    pub longest_wait_seconds: u64,
}

impl QualityDetails {
    pub fn from_teams(team1: &Team, team2: &Team, now: u64) -> Self {
        let players = || team1.players.iter().chain(&team2.players);
        let count = (team1.players.len() + team2.players.len()).max(1) as f64;
        let min_mmr = players().map(|p| p.mmr).min().unwrap_or(0);
        let max_mmr = players().map(|p| p.mmr).max().unwrap_or(0);
        let mean_mmr = |team: &Team| {
            team.players.iter().map(|p| f64::from(p.mmr)).sum::<f64>()
                / team.players.len().max(1) as f64
        };
        Self {
            team_mmr_gap: (mean_mmr(team1) - mean_mmr(team2)).abs(),
            lobby_mmr_spread: max_mmr.abs_diff(min_mmr),
            average_latency_ms: players().map(|p| f64::from(p.latency)).sum::<f64>() / count,
            maximum_latency_ms: players().map(|p| p.latency).max().unwrap_or(0),
            role_mmr_gap: role_gap(team1, team2),
            party_size_imbalance: party_imbalance(team1, team2),
            average_behavior_score: players()
                .map(|p| f64::from(p.behavior_score.min(10_000)))
                .sum::<f64>()
                / count,
            longest_wait_seconds: players()
                .map(|p| now.saturating_sub(p.queued_at))
                .max()
                .unwrap_or(0),
        }
    }

    pub fn cost(&self) -> f64 {
        self.team_mmr_gap
            + 0.25 * f64::from(self.lobby_mmr_spread)
            + 0.25 * (self.average_latency_ms + f64::from(self.maximum_latency_ms))
            + 0.5 * self.role_mmr_gap
            + 10.0 * f64::from(self.party_size_imbalance)
            + (10_000.0 - self.average_behavior_score) / 100.0
    }

    pub fn percentage(&self) -> f64 {
        (100.0 * (1.0 - self.cost() / 500.0)).clamp(0.0, 100.0)
    }
}

pub fn role_gap(team1: &Team, team2: &Team) -> f64 {
    let mut total = 0.0;
    for role in [Role::Tank, Role::Dps, Role::Support] {
        let ratings = |team: &Team| {
            let mut ratings: Vec<_> = team
                .players
                .iter()
                .filter(|p| p.assigned_role == Some(role))
                .map(|p| p.mmr)
                .collect();
            ratings.sort_unstable();
            ratings
        };
        total += ratings(team1)
            .into_iter()
            .zip(ratings(team2))
            .map(|(left, right)| f64::from(left.abs_diff(right)))
            .sum::<f64>();
    }
    total / team1.players.len().max(1) as f64
}

fn party_imbalance(team1: &Team, team2: &Team) -> u32 {
    let sizes = |team: &Team| {
        let mut parties = HashMap::new();
        for party in team.players.iter().filter_map(|p| p.party_id.as_deref()) {
            *parties.entry(party).or_insert(0usize) += 1;
        }
        let mut slots = [0u32; 6];
        for size in parties
            .into_values()
            .filter(|&size| (2..=5).contains(&size))
        {
            slots[size] += size as u32;
        }
        slots
    };
    sizes(team1)
        .into_iter()
        .zip(sizes(team2))
        .map(|(left, right)| left.abs_diff(right))
        .sum()
}
