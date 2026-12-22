import asyncio
from contextlib import asynccontextmanager, suppress
from collections import Counter
import json
import os
import time

from fastapi import FastAPI, HTTPException, Request
from fastapi.middleware.cors import CORSMiddleware
from fastapi.responses import JSONResponse, StreamingResponse
from redis.exceptions import RedisError

from models import Match, PartyJoin, PlayerId, QueuePlayer, Role
from redis_client import configured_regions, get_redis_client


@asynccontextmanager
async def lifespan(app: FastAPI):
    task = None
    firebase_config = tuple(os.getenv(key) for key in ("FIREBASE_KEY_PATH", "FIREBASE_DB_URL"))
    if any(firebase_config):
        if not all(firebase_config):
            raise ValueError("Set both FIREBASE_KEY_PATH and FIREBASE_DB_URL to enable the relay")
        from firebase_client import get_firebase_app
        from match_listener import listen_for_matches

        get_firebase_app()
        task = asyncio.create_task(listen_for_matches())
    try:
        yield
    finally:
        if task:
            task.cancel()
            with suppress(asyncio.CancelledError):
                await task
        await get_redis_client().redis.aclose()


app = FastAPI(title="Matchmaking API", lifespan=lifespan)
app.add_middleware(
    CORSMiddleware,
    allow_origins=["*"],
    allow_methods=["*"],
    allow_headers=["*"],
)


@app.exception_handler(RedisError)
async def redis_unavailable(request: Request, exc: RedisError):
    return JSONResponse(status_code=503, content={"detail": "Matchmaking storage is unavailable"})


@app.get("/health")
async def health_check():
    if not await get_redis_client().redis.ping():
        raise HTTPException(status_code=503, detail="Matchmaking storage is unavailable")
    return {"status": "ok", "redis": "connected"}


def validate_region(region: str):
    if region not in configured_regions():
        raise HTTPException(status_code=422, detail="Unknown matchmaking region")


async def enqueue(players: list[QueuePlayer], previous_match_id: str | None):
    validate_region(players[0].region)
    now = int(time.time())
    players = [
        player.model_copy(update={"queued_at": now, "assigned_role": None}) for player in players
    ]
    outcome, detail = await get_redis_client().add_to_queue(players, previous_match_id)
    if outcome == "matched":
        raise HTTPException(
            status_code=409,
            detail={"message": "Player already has a match", "match_id": detail},
        )
    if outcome == "conflict":
        raise HTTPException(status_code=409, detail="Player already belongs to another queue ticket")
    return detail


@app.post("/queue/join")
async def join_queue(player: QueuePlayer, previous_match_id: str | None = None):
    if player.party_id is not None:
        raise HTTPException(status_code=422, detail="Submit all party members to /queue/party")
    await enqueue([player], previous_match_id)
    return {"status": "success", "message": f"Player {player.id} added to {player.region} queue"}


@app.post("/queue/party")
async def join_party(party: PartyJoin):
    if os.getenv("ROLE_QUEUE", "false") == "true":
        roles = Counter(player.role for player in party.players)
        if roles[Role.Tank] > 1 or roles[Role.Dps] > 2 or roles[Role.Support] > 2:
            raise HTTPException(status_code=422, detail="Party roles exceed the team role limits")
    party_id = await enqueue(party.players, party.previous_match_id)
    return {"status": "success", "party_id": party_id}


@app.post("/queue/leave")
async def leave_queue(player_id: PlayerId, region: str):
    validate_region(region)
    removed = await get_redis_client().remove_from_queue(player_id, region)
    return {"status": "success", "removed": removed}


@app.get("/queue/status/{player_id}")
async def get_queue_status(player_id: PlayerId):
    state = await get_redis_client().get_queue_status(player_id)
    if state["status"] == "queued" and state["queued_at"] is not None:
        state["wait_seconds"] = max(0, int(time.time()) - state["queued_at"])
    return state


@app.get("/match/status/{player_id}")
async def get_match_status(player_id: str):
    match_id = await get_redis_client().get_player_match_id(player_id)
    if match_id:
        return {"status": "matched", "match_id": match_id}
    return {"status": "pending"}


@app.get("/queue/events/{player_id}")
async def queue_events(player_id: PlayerId, request: Request):
    storage = get_redis_client()
    initial = await storage.get_queue_status(player_id)

    async def events():
        previous = None
        state = initial
        last_sent = time.monotonic()
        while not await request.is_disconnected():
            if state != previous:
                yield f"event: queue-state\ndata: {json.dumps(state)}\n\n"
                previous = state
                last_sent = time.monotonic()
            elif time.monotonic() - last_sent >= 15:
                yield ": heartbeat\n\n"
                last_sent = time.monotonic()
            await asyncio.sleep(1)
            try:
                state = await storage.get_queue_status(player_id)
            except RedisError:
                yield "event: storage-unavailable\ndata: {}\n\n"
                return

    return StreamingResponse(
        events(), media_type="text/event-stream",
        headers={"Cache-Control": "no-cache", "X-Accel-Buffering": "no"},
    )


@app.get("/queue/regions")
async def queue_regions():
    return {"regions": await get_redis_client().region_stats()}


@app.get("/match/{match_id}", response_model=Match)
async def get_match(match_id: str):
    match = await get_redis_client().get_match(match_id)
    if match is None:
        raise HTTPException(status_code=404, detail=f"Match {match_id} not found")
    return match
