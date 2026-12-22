import json
import os
from uuid import uuid4

import redis.asyncio as redis

from models import Match, Player


# The regional hashes are retained so previously queued players remain readable.
JOIN = """
local queue, locations = KEYS[1], KEYS[2]
local region, previous, members = ARGV[1], ARGV[2], cjson.decode(ARGV[3])
local existing = 0
local existing_party = nil
for i, id in ipairs(members) do
    local location = redis.call('HGET', locations, id)
    if location and location ~= region then return {'conflict'} end
    for j = 3, #KEYS do
        if redis.call('HEXISTS', KEYS[j], id) == 1 then return {'conflict'} end
    end
    local match = redis.call('GET', 'player_match:' .. id)
    if match and match ~= previous then return {'matched', match} end
    local value = redis.call('HGET', queue, id)
    if value then
        existing = existing + 1
        local player = cjson.decode(value)
        local party = player.party_id
        if #members == 1 then
            if party and party ~= cjson.null then return {'conflict'} end
        else
            local saved = player.ticket_members
            if not saved or #saved ~= #members then return {'conflict'} end
            for k, member in ipairs(members) do
                if saved[k] ~= member then return {'conflict'} end
            end
            if existing_party and existing_party ~= party then return {'conflict'} end
            existing_party = party
        end
    end
end
if existing == #members then return {'existing', existing_party or ''} end
if existing ~= 0 then return {'conflict'} end
for i, id in ipairs(members) do
    redis.call('HSET', queue, id, ARGV[3 + i])
    redis.call('HSET', locations, id, region)
    redis.call('DEL', 'player_match:' .. id)
end
return {'created'}
"""

LEAVE = """
local queue, locations = KEYS[1], KEYS[2]
local id, region = ARGV[1], ARGV[2]
local value = redis.call('HGET', queue, id)
if not value then return 0 end
local player = cjson.decode(value)
local members = player.ticket_members or {id}
local party = player.party_id
if not player.ticket_members and party and party ~= cjson.null then
    -- Older rows stored party IDs without an explicit membership list.
    members = {}
    local rows = redis.call('HGETALL', queue)
    for i = 1, #rows, 2 do
        local ok, candidate = pcall(cjson.decode, rows[i + 1])
        if ok and type(candidate) == 'table' and candidate.party_id == party then
            table.insert(members, rows[i])
        end
    end
end
for _, member in ipairs(members) do
    redis.call('HDEL', queue, member)
    if redis.call('HGET', locations, member) == region then
        redis.call('HDEL', locations, member)
    end
end
return #members
"""

STATUS = """
local id = ARGV[1]
local match = redis.call('GET', KEYS[1])
if match then return {'matched', match} end
local location = redis.call('HGET', KEYS[2], id)
if location then
    local value = redis.call('HGET', 'queue:' .. location, id)
    if value then return {'queued', value} end
end
for i = 3, #KEYS do
    local value = redis.call('HGET', KEYS[i], id)
    if value then return {'queued', value} end
end
return {'idle'}
"""


def configured_regions() -> tuple[str, ...]:
    return tuple(dict.fromkeys(
        region.strip() for region in os.getenv("REGIONS", "na-east,eu-west").split(",")
        if region.strip()
    ))


class RedisClient:
    def __init__(self):
        redis_url = os.getenv("REDIS_URL", "redis://localhost:6379")
        self.redis = redis.from_url(
            redis_url, decode_responses=True, socket_connect_timeout=2, socket_timeout=3
        )
        self.join = self.redis.register_script(JOIN)
        self.leave = self.redis.register_script(LEAVE)
        self.status = self.redis.register_script(STATUS)

    async def add_to_queue(
        self, players: list[Player], previous_match_id: str | None = None
    ) -> tuple[str, str | None]:
        players = sorted(players, key=lambda player: player.id)
        ids = [player.id for player in players]
        region = players[0].region
        ticket_id = str(uuid4())
        party_id = ticket_id if len(players) > 1 else None
        payloads = [
            json.dumps(
                player.model_dump(mode="json")
                | {"party_id": party_id, "ticket_id": ticket_id, "ticket_members": ids}
            )
            for player in players
        ]
        status, *details = await self.join(
            keys=[f"queue:{region}", "player_queue"]
            + [f"queue:{other}" for other in configured_regions() if other != region],
            args=[region, previous_match_id or "", json.dumps(ids), *payloads],
        )
        if status == "created":
            return status, party_id
        return status, (details[0] or None) if details else None

    async def remove_from_queue(self, player_id: str, region: str) -> int:
        return await self.leave(keys=[f"queue:{region}", "player_queue"], args=[player_id, region])

    async def get_queue_status(self, player_id: str) -> dict:
        state, *details = await self.status(
            keys=[f"player_match:{player_id}", "player_queue"]
            + [f"queue:{region}" for region in configured_regions()],
            args=[player_id],
        )
        if state == "matched":
            return {"status": state, "match_id": details[0]}
        if state == "queued":
            player = Player.model_validate_json(details[0])
            return {
                "status": state, "region": player.region,
                "queued_at": player.queued_at, "party_id": player.party_id,
            }
        return {"status": state}

    async def get_match(self, match_id: str) -> Match | None:
        data = await self.redis.get(f"match:{match_id}")
        return Match.model_validate_json(data) if data else None

    async def get_player_match_id(self, player_id: str) -> str | None:
        return await self.redis.get(f"player_match:{player_id}")

    async def region_stats(self) -> list[dict]:
        regions = configured_regions()
        async with self.redis.pipeline(transaction=False) as pipe:
            for region in regions:
                pipe.hlen(f"queue:{region}")
                pipe.hgetall(f"match_stats:{region}")
            values = iter(await pipe.execute())
        result = []
        for region in regions:
            queued, stats = next(values), next(values)
            matches = int(stats.get("matches", 0))
            result.append({
                "region": region,
                "queued_players": queued,
                "matches_formed": matches,
                "average_quality_score": round(
                    int(stats.get("quality_basis_points", 0)) / (100 * matches), 2
                ) if matches else None,
            })
        return result


_redis_client = None


def get_redis_client() -> RedisClient:
    global _redis_client
    if _redis_client is None:
        _redis_client = RedisClient()
    return _redis_client
