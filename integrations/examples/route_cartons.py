#!/usr/bin/env python3
"""Build a workflow from joined carton records and two operator-owned mappings."""

import argparse
import json
from pathlib import Path
import sys


def unique_fields(pairs):
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ValueError("duplicate JSON field")
    return fields


def load(path):
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_fields)


def route(record):
    units = record.get("units") if isinstance(record, dict) else None
    if type(units) is not int or not 1 <= units <= 10:
        # An unconfigured route produces an ordered invalid_record, never a fallback job.
        return "invalid_units"
    return "single" if units == 1 else "multi"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("single_mapping", type=Path)
    parser.add_argument("multi_mapping", type=Path)
    parser.add_argument("cartons", type=Path)
    args = parser.parse_args()
    try:
        records = load(args.cartons)
        if not isinstance(records, list):
            raise ValueError("expected a JSON array of cartons")
        workflow = {
            "routes": [
                {"name": "single", "mapping": load(args.single_mapping)},
                {"name": "multi", "mapping": load(args.multi_mapping)},
            ],
            "items": [{"route": route(record), "record": record} for record in records],
        }
        print(json.dumps(workflow, allow_nan=False, separators=(",", ":")))
    except (OSError, ValueError) as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
