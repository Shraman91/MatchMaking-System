import os

import firebase_admin
from firebase_admin import credentials, db


_app = None


def get_firebase_app() -> firebase_admin.App:
    global _app
    if _app is None:
        key_path = os.environ["FIREBASE_KEY_PATH"]
        _app = firebase_admin.initialize_app(
            credentials.Certificate(os.path.abspath(key_path)),
            {"databaseURL": os.environ["FIREBASE_DB_URL"], "httpTimeout": 5},
        )
    return _app


def relay_match(match: dict) -> None:
    match_id = match["id"]
    updates = {f"matches/{match_id}": match}
    for key in ("team1", "team2"):
        for player in match[key]["players"]:
            updates[f"player_matches/{player['id']}"] = match_id
    db.reference("/", app=get_firebase_app()).update(updates)
