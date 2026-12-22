"""Optional best-effort delivery of live Redis match events to Firebase."""

import asyncio
import json
import logging
import os

import redis.asyncio as redis

from firebase_client import relay_match

logger = logging.getLogger(__name__)


async def listen_for_matches() -> None:
    redis_url = os.getenv("REDIS_URL", "redis://localhost:6379")
    async with redis.from_url(redis_url, decode_responses=True, socket_connect_timeout=2) as client:
        while True:
            try:
                async with client.pubsub() as pubsub:
                    await pubsub.subscribe("matches")
                    async for message in pubsub.listen():
                        if message["type"] != "message":
                            continue
                        try:
                            await asyncio.to_thread(relay_match, json.loads(message["data"]))
                        except Exception:
                            logger.exception("Could not relay match event to Firebase")
            except redis.RedisError:
                logger.exception("Match relay disconnected from Redis")
                await asyncio.sleep(1)
