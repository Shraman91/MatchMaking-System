use engine::engine_loop::Engine;
use std::env;

#[tokio::main]
async fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let regions = env::var("REGIONS").unwrap_or_else(|_| "na-east,eu-west".to_string());
    let role_queue = env::var("ROLE_QUEUE").unwrap_or_else(|_| "false".to_string());
    let role_queue = role_queue
        .parse::<bool>()
        .expect("ROLE_QUEUE must be true or false");
    Engine {
        redis_url: env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".to_string()),
        regions: regions
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        role_queue,
    }
    .run()
    .await;
}
