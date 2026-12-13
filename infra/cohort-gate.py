"""Validate protected production evidence before opening the existing print fence."""
import json
import os
import sys
from datetime import datetime, timezone
from decimal import Decimal
from urllib.parse import urlsplit


def require(ok):
    if not ok:
        raise ValueError()


def distinct(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs))
    return result


def record(name):
    return json.loads(os.environ[name], object_pairs_hook=distinct, parse_float=Decimal)


def text(value):
    require(isinstance(value, str) and value.strip())


def evidence(item):
    raw = item["evidence"]
    text(raw)
    require(raw.isprintable() and not any(c.isspace() for c in raw))
    url = urlsplit(raw)
    require(url.scheme == "https" and url.hostname and url.username is None)
    # Accessing port also rejects nonnumeric and out-of-range values.
    require(not url.netloc.endswith(":") and url.port != 0)


def measured(targets, sample):
    # All thresholds come from the protected stage record, never from observations.
    require({"rpoSeconds", "rtoSeconds", "load", "retentionDays", "budget",
             "service", "support"} <= targets.keys())
    require(targets.keys() == sample.keys())
    for key, limit in targets.items():
        value = sample[key]
        text(limit["unit"])
        require(value["unit"] == limit["unit"])
        bound, actual = limit["target"], value["observed"]
        require(all(type(n) in (int, Decimal) and n >= 0 for n in (bound, actual)))
        direction = {"rpoSeconds": "max", "rtoSeconds": "max", "load": "min",
                     "retentionDays": "min", "budget": "max"}.get(key, limit["direction"])
        require(direction == limit["direction"] and direction in ("min", "max"))
        require(actual >= bound if direction == "min" else actual <= bound)


def main():
    stage, release = record("STAGE_APPROVAL"), record("PRINT_APPROVAL")
    scope = {key: os.environ[var] for key, var in (
        ("instance", "INSTANCE"), ("region", "REGION"), ("image", "IMAGE_DIGEST"),
        ("operations", "FENCE_IMAGE_DIGEST"), ("source", "SOURCE_COMMIT"))}
    require(stage["qualifiedIn"] == "staging" and stage["canaryObserved"] is True)
    require(datetime.strptime(stage["expiresOn"], "%Y-%m-%dT%H:%M:%SZ")
            .replace(tzinfo=timezone.utc) > datetime.now(timezone.utc))
    require(all(stage["checks"][key] is True for key in (
        "identityTls", "backup", "rollback", "workerDrain", "agentCompatibility",
        "restore", "telemetry", "budget")))
    evidence(stage)
    evidence(release)
    pilot = stage["pilot"]
    require(type(pilot["cohortCount"]) is int and pilot["cohortCount"] == 1)
    require(pilot["approved"] is True)
    evidence(pilot)
    cohorts = stage["cohorts"]
    require(isinstance(cohorts, list) and cohorts)
    require(cohorts[0]["sites"] == [pilot["site"]])
    require(release["cohort"] == cohorts[-1]["id"] and release["sites"] == cohorts[-1]["sites"])
    require(stage["epoch"] == os.environ["CLAIM_EPOCH"])
    seen, sites = set(), set()
    for item in [stage, pilot, *cohorts]:
        require(all(item[key] == expected for key, expected in scope.items()))
    for index, cohort in enumerate(cohorts):
        text(cohort["id"])
        text(cohort["supportOwner"])
        require(cohort["id"] not in seen and cohort["approved"] is True)
        seen.add(cohort["id"])
        require(isinstance(cohort["sites"], list) and cohort["sites"])
        for site in cohort["sites"]:
            text(site["id"])
            text(site["hardware"])
            text(site["printerGroup"])
            require(site["id"] not in sites)
            sites.add(site["id"])
        proof = cohort["acceptance"]
        evidence(proof)
        require(proof["rollback"] is True and proof["accepted"] is True)
        require(all(proof[key] == expected for key, expected in scope.items()))
        # First site uses staging measurements. Each expansion needs its predecessor's.
        previous = cohorts[index - 1] if index else cohort
        require(proof["measuredIn"] == ("production" if index else "staging"))
        require(proof["cohort"] == previous["id"] and proof["sites"] == previous["sites"])
        measured(stage["targets"], proof["measurements"])


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, TypeError, AttributeError, IndexError):
        sys.exit("Invalid protected cohort record; keep printing fenced.")
