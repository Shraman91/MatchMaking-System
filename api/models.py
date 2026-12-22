from enum import Enum
from typing import Annotated

from pydantic import BaseModel, Field, StringConstraints, model_validator


PlayerId = Annotated[str, StringConstraints(pattern=r"^[a-zA-Z0-9_-]{1,128}$")]


class Role(str, Enum):
    Tank = "Tank"
    Dps = "Dps"
    Support = "Support"
    Flex = "Flex"


class Player(BaseModel):
    id: str
    mmr: int
    region: str
    latency: int
    role: Role | None = None
    party_id: str | None = None
    behavior_score: int
    queued_at: int | None = None
    assigned_role: Role | None = None


class QueuePlayer(Player):
    id: PlayerId
    mmr: int = Field(ge=0, le=2_147_483_647, strict=True)
    latency: int = Field(ge=0, le=200, strict=True)
    behavior_score: int = Field(ge=0, le=10_000, strict=True)


class PartyJoin(BaseModel):
    players: list[QueuePlayer] = Field(min_length=2, max_length=5)
    previous_match_id: str | None = None

    @model_validator(mode="after")
    def validate_roster(self):
        if len({player.id for player in self.players}) != len(self.players):
            raise ValueError("Party member IDs must be unique")
        if len({player.region for player in self.players}) != 1:
            raise ValueError("Party members must queue in the same region")
        if any(player.party_id is not None for player in self.players):
            raise ValueError("The server assigns the party ID")
        ratings = [player.mmr for player in self.players]
        if max(ratings) - min(ratings) > 300:
            raise ValueError("Party skill spread cannot exceed 300 MMR")
        return self


class Team(BaseModel):
    players: list[Player]
    avg_mmr: int


class QualityDetails(BaseModel):
    team_mmr_gap: float
    lobby_mmr_spread: int
    average_latency_ms: float
    maximum_latency_ms: int
    role_mmr_gap: float
    party_size_imbalance: int
    average_behavior_score: float
    longest_wait_seconds: int


class Match(BaseModel):
    id: str
    region: str
    team1: Team
    team2: Team
    quality_score: float
    created_at: int
    quality_details: QualityDetails | None = None
