"""Build an ordered F04 workflow from keys against a frozen SQLite snapshot."""

import argparse
from contextlib import closing
import json
from pathlib import Path
import sqlite3


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("database", type=Path)
    parser.add_argument("feed", choices=("erp-item", "mes-order"))
    parser.add_argument("keys", nargs="+")
    args = parser.parse_args()
    fixtures = Path(__file__).resolve().parents[1] / "fixtures"
    plan = json.loads((fixtures / f"{args.feed}.json").read_bytes())
    query = (fixtures / f"{args.feed}.sql").read_text(encoding="utf-8")
    route, = plan["routes"]
    column = route["mapping"]["item_key_column"]
    items = []
    with closing(sqlite3.connect(args.database.resolve().as_uri() + "?mode=ro", uri=True)) as db:
        db.row_factory = sqlite3.Row
        db.execute("BEGIN")
        for key in args.keys:
            row, = db.execute(query, {column: key})
            # Missing joins retain the requested ID but lack required mapped fields.
            record = {name: value for name, value in dict(row).items() if value is not None}
            items.append({"route": route["name"], "record": record})
    print(json.dumps({"routes": plan["routes"], "items": items}, allow_nan=False))


if __name__ == "__main__":
    main()
