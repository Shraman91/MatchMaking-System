use engine::models::{Match, Player, Role};
use redis::AsyncCommands;
use std::{
    collections::HashSet,
    env,
    error::Error,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

fn percentile(samples: &[u128], percent: usize) -> u128 {
    let rank = (samples.len() * percent).div_ceil(100);
    samples[rank - 1]
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let region = args.next().unwrap_or_else(|| "benchmark".to_string());
    let count: usize = args.next().as_deref().unwrap_or("1000").parse()?;
    let timeout_secs: u64 = args.next().as_deref().unwrap_or("60").parse()?;
    if count == 0 || count % 10 != 0 || timeout_secs == 0 || args.next().is_some() {
        return Err("Usage: load_test [region] [positive multiple of 10] [timeout seconds]".into());
    }
    let redis_url = env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".to_string());
    let mut connection = redis::Client::open(redis_url)?
        .get_connection_manager()
        .await?;
    let queue = format!("queue:{region}");
    let queued_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let run_id = Uuid::new_v4();
    let ids: Vec<_> = (0..count).map(|i| format!("{run_id}-{i:06}")).collect();
    let start = Instant::now();
    for (batch, ids) in ids.chunks(500).enumerate() {
        let mut pipeline = redis::pipe();
        for (offset, id) in ids.iter().enumerate() {
            let i = batch * 500 + offset;
            let player = Player {
                id: id.clone(),
                mmr: 1000 + (i / 10 % 5) as i32 * 250 + (i % 10) as i32 * 5,
                region: region.clone(),
                latency: 25 + (i % 65) as u32,
                role: Some(Role::Flex),
                assigned_role: None,
                party_id: None,
                behavior_score: 10_000,
                queued_at,
            };
            pipeline
                .hset(&queue, id, serde_json::to_string(&player)?)
                .ignore();
        }
        pipeline.query_async::<()>(&mut connection).await?;
    }
    println!(
        "Enqueued {count} players in {} ms in {region}",
        start.elapsed().as_millis()
    );

    let mut pending: Vec<_> = ids.iter().map(|id| format!("player_match:{id}")).collect();
    let mut waits = Vec::with_capacity(count);
    let mut matches = HashSet::new();
    let timeout = Duration::from_secs(timeout_secs);
    while !pending.is_empty() && start.elapsed() < timeout {
        let mut unmatched = Vec::new();
        for batch in pending.chunks(500) {
            let assignments: Vec<Option<String>> = connection.mget(batch).await?;
            let observed = start.elapsed().as_millis();
            for (key, assignment) in batch.iter().zip(assignments) {
                match assignment {
                    Some(match_id) => {
                        waits.push(observed);
                        matches.insert(match_id);
                    }
                    None => unmatched.push(key.clone()),
                }
            }
        }
        pending = unmatched;
        if !pending.is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let mut quality = 0.0;
    for match_id in &matches {
        let payload: String = connection.get(format!("match:{match_id}")).await?;
        quality += serde_json::from_str::<Match>(&payload)?.quality_score;
    }
    println!(
        "Assigned {}/{} players across {} matches",
        waits.len(),
        count,
        matches.len()
    );
    if !waits.is_empty() {
        waits.sort_unstable();
        println!(
            "Observed assignment latency p50={} ms, p95={} ms, mean match quality={:.2}%",
            percentile(&waits, 50),
            percentile(&waits, 95),
            quality / matches.len() as f64
        );
    }
    if !pending.is_empty() {
        for batch in ids.chunks(500) {
            let _: usize = connection.hdel(&queue, batch).await?;
        }
        return Err(format!("{} players exceeded the benchmark timeout", pending.len()).into());
    }
    Ok(())
}
