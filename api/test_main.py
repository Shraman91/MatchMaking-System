import pytest
from pydantic import ValidationError

from models import Match, PartyJoin, QueuePlayer


def player(index=0, **changes):
    return {
        "id": f"player-{index}",
        "mmr": 1500,
        "region": "na-east",
        "latency": 50,
        "role": "Flex",
        "behavior_score": 10_000,
    } | changes


@pytest.mark.parametrize("changes", [
    {"mmr": 2**31},
    {"mmr": -1},
    {"latency": 201},
    {"behavior_score": 10_001},
    {"id": "invalid/id"},
])
def test_queue_rejects_invalid_player_input(changes):
    with pytest.raises(ValidationError):
        QueuePlayer.model_validate(player() | changes)


@pytest.mark.parametrize("second", [
    player(),
    player(1, region="eu-west"),
    player(1, party_id="client-supplied"),
    player(1, mmr=1801),
])
def test_party_validates_entire_roster(second):
    with pytest.raises(ValidationError):
        PartyJoin.model_validate({"players": [player(), second]})


def test_matches_without_new_fields_remain_readable():
    team = {"players": [player()], "avg_mmr": 1500}
    match = Match.model_validate({
        "id": "older-match",
        "region": "na-east",
        "team1": team,
        "team2": team,
        "quality_score": 95,
        "created_at": 1,
    })
    assert match.quality_details is None
    assert match.team1.players[0].assigned_role is None
