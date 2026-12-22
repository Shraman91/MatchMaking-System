import json
import os
import time
from concurrent.futures import ThreadPoolExecutor
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen
from uuid import uuid4

import pytest


BASE = os.getenv("MATCHMAKING_TEST_URL", "").rstrip("/")
pytestmark = pytest.mark.skipif(not BASE, reason="Set MATCHMAKING_TEST_URL to run against the live stack")


def request(path, body=None, expected=200, method=None):
    req = Request(
        BASE + path,
        data=json.dumps(body).encode() if body is not None else None,
        headers={"Content-Type": "application/json"},
        method=method,
    )
    try:
        with urlopen(req, timeout=5) as response:
            assert response.status == expected
            return json.load(response)
    except HTTPError as error:
        with error:
            assert error.code == expected
            return json.load(error)


def player(region):
    return {
        "id": str(uuid4()),
        "mmr": 1500,
        "region": region,
        "latency": 50,
        "role": "Flex",
        "behavior_score": 10_000,
        "queued_at": 1,
    }


def status(player_id):
    return request(f"/queue/status/{player_id}")


def leave(player_id, region):
    query = urlencode({"player_id": player_id, "region": region})
    return request(f"/queue/leave?{query}", method="POST")


def wait_for_match(player_id):
    for _ in range(80):
        state = status(player_id)
        if state["status"] == "matched":
            return state["match_id"]
        time.sleep(0.125)
    pytest.fail(f"Rust engine did not assign {player_id}")


def test_party_and_queue_lifecycle_with_real_engine():
    region = "na-east"
    roster = [player(region) for _ in range(10)]
    party = roster[:2]
    party_id = request("/queue/party", {"players": party})["party_id"]
    assert request("/queue/party", {"players": party[::-1]})["party_id"] == party_id
    state = status(party[0]["id"])
    assert state["party_id"] == party_id
    assert abs(state["queued_at"] - time.time()) < 10

    assert leave(party[1]["id"], region)["removed"] == 2
    assert all(status(member["id"])["status"] == "idle" for member in party)

    party_id = request("/queue/party", {"players": party})["party_id"]
    for member in roster[2:]:
        request("/queue/join", member)
    match_id = wait_for_match(roster[0]["id"])
    assert all(status(member["id"])["match_id"] == match_id for member in roster)
    game = request(f"/match/{match_id}")
    teams = [game[key]["players"] for key in ("team1", "team2")]
    assert sorted(p["id"] for team in teams for p in team) == sorted(p["id"] for p in roster)
    assert [len(team) for team in teams] == [5, 5]
    party_ids = {member["id"] for member in party}
    assert any({p["id"] for p in team if p["party_id"] == party_id} == party_ids for team in teams)
    if os.getenv("ROLE_QUEUE") == "true":
        for team in teams:
            assert sorted(p["assigned_role"] for p in team) == ["Dps", "Dps", "Support", "Support", "Tank"]
    assert game["quality_details"]["team_mmr_gap"] == 0
    assert game["quality_details"]["maximum_latency_ms"] == 50
    with urlopen(f"{BASE}/queue/events/{roster[0]['id']}", timeout=5) as source:
        assert source.readline().strip() == b"event: queue-state"
        assert json.loads(source.readline().decode().removeprefix("data: "))["match_id"] == match_id
    stats = request("/queue/regions")["regions"]
    assert next(row for row in stats if row["region"] == region)["matches_formed"] >= 1
    request("/queue/join", roster[0], expected=409)
    request(f"/queue/join?previous_match_id={match_id}", roster[0])
    assert status(roster[0]["id"])["status"] == "queued"
    assert leave(roster[0]["id"], region)["removed"] == 1


def test_concurrent_region_join_creates_one_ticket():
    solo = player("na-east")

    def join(region):
        req = Request(
            BASE + "/queue/join",
            data=json.dumps(solo | {"region": region}).encode(),
            headers={"Content-Type": "application/json"},
        )
        try:
            with urlopen(req, timeout=5) as response:
                return response.status
        except HTTPError as error:
            with error:
                return error.code

    with ThreadPoolExecutor(max_workers=2) as pool:
        assert sorted(pool.map(join, ["na-east", "eu-west"])) == [200, 409]
    state = status(solo["id"])
    assert state["status"] == "queued"
    assert leave(solo["id"], state["region"])["removed"] == 1
