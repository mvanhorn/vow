"""Emit the shared input for the JSON parsing workload."""
import json
import sys

records = [
    {"id": i, "active": i % 3 != 0, "label": f"station {i % 17} 🛰",
     "readings": [i % 101 - 50, i % 11], "note": None}
    for i in range(256)
]
sys.stdout.buffer.write(json.dumps(records, ensure_ascii=True, separators=(",", ":")).encode("ascii") + b"\n")
