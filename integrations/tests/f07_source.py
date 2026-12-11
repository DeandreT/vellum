"""Prepare F07 source inputs without allocating or predicting serial values."""

import argparse
import json
from pathlib import Path


def manifests(template, printer_ids, data):
    """Keep authoritative route/publication metadata from the supplied template."""
    for job_number in range(1, 21):
        batch_id = f"J{job_number:02d}"
        job = template["job"]
        yield {
            **template,
            "batch_id": batch_id,
            "job": {
                **job,
                "printer_id": printer_ids[(job_number - 1) // 10],
                "production": {
                    **job["production"],
                    "queue_sequence": (job_number - 1) % 10 + 1,
                    "copies_per_serial": 2,
                    "records": [
                        {
                            "record_id": f"{batch_id}-{row:04d}",
                            "serial_count": 1 if row <= 250 else 2,
                            "data": data,
                        }
                        for row in range(1, 501)
                    ],
                },
            },
        }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--template", type=Path, required=True)
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--printer", action="append", required=True, metavar="ID")
    parser.add_argument("output", type=Path)
    options = parser.parse_args()
    if len(options.printer) != 2 or options.printer[0] == options.printer[1]:
        parser.error("supply two distinct --printer IDs")
    template = json.loads(options.template.read_text(encoding="utf-8"))
    data = json.loads(options.data.read_text(encoding="utf-8"))
    options.output.mkdir()
    for manifest in manifests(template, options.printer, data):
        path = options.output / f"{manifest['batch_id']}.json"
        path.write_text(json.dumps(manifest, ensure_ascii=False) + "\n", encoding="utf-8")
