use std::collections::HashMap;

use redis::{AsyncCommands, Client, RedisError, Script};

use crate::models::{Match, Player};

pub struct QueuedPlayer {
    pub player: Player,
    pub raw: String,
}

pub struct RedisClient {
    connection: redis::aio::ConnectionManager,
}

// Compare the entire queue snapshot for each selected ticket before writing any state.
const COMMIT_MATCH: &str = r"
local queue, match, locations = KEYS[1], KEYS[2], KEYS[3]
local region, match_id, payload, ttl = ARGV[1], ARGV[2], ARGV[3], ARGV[4]
local stats = KEYS[4]
local active = redis.call('TYPE', locations).ok
if active ~= 'none' and active ~= 'hash' then
    return redis.error_reply('Invalid player queue index')
end
if redis.call('EXISTS', match) == 1 then return 0 end
for i = 5, #KEYS do
    local offset = 6 + (i - 5) * 2
    local id = ARGV[offset]
    local location = redis.call('HGET', locations, id)
    if (location and location ~= region)
       or redis.call('HGET', queue, id) ~= ARGV[offset + 1]
       or redis.call('EXISTS', KEYS[i]) == 1 then
        return 0
    end
end
local stats_type = redis.call('TYPE', stats).ok
if stats_type ~= 'none' and stats_type ~= 'hash' then
    return redis.error_reply('Invalid matchmaking statistics')
end
local matches = tonumber(redis.call('HGET', stats, 'matches') or '0')
local quality = tonumber(redis.call('HGET', stats, 'quality_basis_points') or '0')
if not matches or not quality then
    return redis.error_reply('Invalid matchmaking counters')
end
redis.call('SET', match, payload, 'EX', ttl)
for i = 5, #KEYS do
    local id = ARGV[6 + (i - 5) * 2]
    redis.call('SET', KEYS[i], match_id, 'EX', ttl)
    redis.call('HDEL', queue, id)
    redis.call('HDEL', locations, id)
end
redis.call('HSET', stats, 'matches', matches + 1, 'quality_basis_points', quality + tonumber(ARGV[5]))
redis.call('PUBLISH', 'matches', payload)
return 1
";

impl RedisClient {
    pub async fn new(redis_url: &str) -> Result<Self, RedisError> {
        let config = redis::aio::ConnectionManagerConfig::new()
            .set_connection_timeout(Some(std::time::Duration::from_secs(2)))
            .set_response_timeout(Some(std::time::Duration::from_secs(2)));
        Ok(Self {
            connection: Client::open(redis_url)?
                .get_connection_manager_with_config(config)
                .await?,
        })
    }

    pub async fn pull_candidates(&mut self, region: &str) -> Result<Vec<QueuedPlayer>, RedisError> {
        let rows: HashMap<String, String> =
            self.connection.hgetall(format!("queue:{region}")).await?;
        let mut players: Vec<_> = rows
            .into_iter()
            .filter_map(|(id, raw)| {
                let player = serde_json::from_str::<Player>(&raw).ok()?;
                (player.id == id && player.region == region).then_some(QueuedPlayer { player, raw })
            })
            .collect();
        players.sort_unstable_by(|a, b| {
            (a.player.queued_at, &a.player.id).cmp(&(b.player.queued_at, &b.player.id))
        });
        Ok(players)
    }

    pub async fn commit_match(
        &mut self,
        game: &Match,
        players: &[&QueuedPlayer],
    ) -> Result<bool, RedisError> {
        let payload = serde_json::to_string(game)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let script = Script::new(COMMIT_MATCH);
        let mut invocation = script.prepare_invoke();
        invocation
            .key(format!("queue:{}", game.region))
            .key(format!("match:{}", game.id))
            .key("player_queue")
            .key(format!("match_stats:{}", game.region))
            .arg(&game.region)
            .arg(&game.id)
            .arg(payload)
            .arg(3600)
            .arg((game.quality_score * 100.0).round() as u32);
        for ticket in players {
            invocation
                .key(format!("player_match:{}", ticket.player.id))
                .arg(&ticket.player.id)
                .arg(&ticket.raw);
        }
        invocation.invoke_async(&mut self.connection).await
    }
}
