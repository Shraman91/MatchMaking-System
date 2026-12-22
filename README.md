# Skill-Based Matchmaking System

A 5v5 matchmaking backend with a Rust search worker, a FastAPI gateway, and Redis for queue and match state. It supports solo tickets, parties, optional role-locked teams, and live queue state over Server-Sent Events.

## Run locally

Start Docker Desktop or Docker Engine and run the following command.

~~~sh
docker compose up --build -d --wait
~~~

Open [the interactive API docs](http://localhost:8000/docs). The default regions are `na-east` and `eu-west`. Set `REGIONS` in the shell environment or Compose's local `.env` to override them. Set `ROLE_QUEUE=true` to require one Tank, two DPS, and two Supports on each team. An unspecified role or `Flex` can fill an open slot. Give the API and all workers sharing the same Redis queues the same settings.

For local development, start Redis with `docker compose up -d --wait redis`, install `api/requirements.txt`, and run these commands in separate terminals from the repository root.

~~~sh
python -m uvicorn main:app --app-dir api
cargo run --manifest-path engine/Cargo.toml --bin engine
~~~

| Endpoint | Behavior |
| --- | --- |
| `POST /queue/join` | Enter a solo ticket. The server sets the enqueue timestamp and preserves it on retries. |
| `POST /queue/party` | Submit an entire party of two to five in one request with a `players` array. A retry with the same roster returns the same party ID. |
| `POST /queue/leave?player_id=…&region=…` | Cancel a solo ticket or the member's entire party ticket. |
| `GET /queue/status/{player_id}` | Return `idle`, `queued`, or `matched` and the relevant ticket or match details. |
| `GET /queue/events/{player_id}` | Stream the initial state and changes as `queue-state` events. The stream checks Redis every second and sends heartbeats during inactivity. |
| `GET /queue/regions` | Report queue depth, matches formed, and mean quality per region. |
| `GET /match/{match_id}` | Return both rosters, assigned roles in role mode, and match quality details. |
| `GET /match/status/{player_id}` | Existing polling endpoint for a pending or matched assignment. |

A solo ticket accepts this JSON body.

~~~json
{"id":"player-1","mmr":1500,"region":"na-east","latency":45,"role":"Flex","behavior_score":10000}
~~~

After matching, pass `previous_match_id` as a query parameter for a solo ticket or in the party request body to enter the queue again with the identified assignment. A different current match produces HTTP 409. Match details and reverse indexes expire after one hour. Use `GET /queue/status/{player_id}` or the event stream for the current state. The optional Firebase relay also accepts `FIREBASE_KEY_PATH` and `FIREBASE_DB_URL` when running the API directly. It uses Redis Pub/Sub, which delivers live events to connected listeners.

## Matchmaking design

```mermaid
flowchart LR
    Client -->|Join, cancel, status and events| API[FastAPI]
    API -->|Queue tickets and status| Redis[(Redis)]
    Redis -->|Regional queue snapshot| Worker[Rust worker]
    Worker -->|Commit match and assignments| Redis
```

1. **Preserve queue order.** Each region tries its oldest eligible tickets first. A party is one unit for both candidate selection and team assignment.
2. **Widen within explicit caps.** Each pair must fit the younger player's skill window, which starts at 75 MMR, expands by 15 per second, and caps at 300. Each player's ping budget starts at 100 ms and reaches 200 ms after 20 seconds. Teams can differ by at most 100 mean MMR.
3. **Search and score.** The worker considers up to 14 candidate tickets per anchor and scores up to 24 feasible rosters. For each roster it checks whole-party team splits and available role assignments. The score combines average team MMR gap, lobby MMR spread, mean and peak latency, role MMR gap, party-size imbalance, and behavior scores. The returned percentage is a heuristic quality score.
4. **Finalize atomically.** A single Redis script checks ticket versions and existing assignments, writes the match and reverse indexes, removes all selected queue rows, updates regional counters, and publishes the event. Competing workers can safely propose overlapping rosters.

| Reference | Adaptation in this project |
| --- | --- |
| [Overwatch matchmaking deep dive](https://overwatch.blizzard.com/en-us/news/23896785/) | Compare opposing players within the same role, alongside average team MMR. |
| [Apex Legends matchmaking update](https://www.ea.com/games/apex-legends/apex-legends/news/matchmaking-update-0924) | Place explicit bounds on lobby skill spread while balancing queue time. |
| [Amazon GameLift FlexMatch](https://docs.aws.amazon.com/gameliftservers/latest/flexmatchguide/match-intro.html) | Queue parties as units and relax skill and latency rules gradually. |
| [Open Match on GitHub](https://github.com/googleforgames/open-match) and its [Evaluator guide](https://open-match.dev/site/docs/guides/evaluator/) | Separate scoring potential matches from committing tickets and prevent overlapping assignments. |

The service expects a trusted game backend to provide player IDs, ratings, latency, and behavior scores. This local setup uses one Redis primary. Workers read regional queues as snapshots and search a bounded shortlist, so throughput and match quality depend on queue size and composition. The project forms rosters and retains their assignments for polling. Session allocation, acceptance, and backfill are separate lifecycle work.

## Project structure

| Path | Purpose |
| --- | --- |
| [`api/`](api/) | FastAPI queue and match endpoints, Redis client, and optional Firebase relay |
| [`engine/`](engine/) | Rust matchmaking worker, scoring and team formation, and the load-test binary |
| [`docker-compose.yml`](docker-compose.yml) | Local API, worker, and persistent Redis services |
| [`implementation_plan.md`](implementation_plan.md) | Original project plan |

## Tests and benchmark

Run the unit suites from the repository root.

~~~sh
cargo test --manifest-path engine/Cargo.toml --locked
python -m pip install -r api/requirements.txt
python -m pytest -q
~~~

Run the live tests on a dedicated local stack with two workers. The following PowerShell commands enable role checks for both Compose and pytest.

~~~powershell
$env:ROLE_QUEUE = 'true'
$env:MATCHMAKING_TEST_URL = 'http://127.0.0.1:8000'
docker compose up --build --scale engine=2 -d --wait
python -m pytest -q
~~~

For the load demo, include `benchmark` in `REGIONS`, restart the worker through Compose, and run the load-test binary.

~~~sh
cargo run --release --manifest-path engine/Cargo.toml --bin load_test -- benchmark 1000 60
~~~

The benchmark uses synthetic tickets in a dedicated region. It reports completed assignments, match count, p50 and p95 observed assignment latency, and mean match quality. It writes directly to Redis and includes queue insertion, worker processing, and polling in the observed latency.

One local run with two debug workers and Redis in Docker assigned all 1,000 players to 100 matches. Observed assignment latency was 1.91 s at p50 and 3.48 s at p95. Mean heuristic match quality was 91.51%.

## Roadmap

- Match acceptance and automatic requeue when a player declines or times out
- Skill anomaly detection and dedicated regional queue shards
- An analytics dashboard and a player-facing queue screen with a live timer
