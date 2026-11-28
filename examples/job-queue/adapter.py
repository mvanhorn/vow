"""Line-oriented SQLite adapter. One transaction per request, one response after commit."""
import os
from pathlib import Path
import sqlite3
import subprocess
import sys


def handle(db, decision, request):
    fields = request.split("\t")
    row = None
    if len(fields) == 2 and fields[0] == "get":
        row = db.execute("SELECT id, payload FROM jobs WHERE id = ?", (fields[1],)).fetchone()
    snapshot = "missing" if row is None else f"job\t{row[0]}\t{row[1]}"
    output = subprocess.run(
        [decision], input=f"{request}\n{snapshot}\n", text=True, encoding="utf-8",
        check=True, capture_output=True, timeout=10,
    ).stdout
    if not output.endswith("\n") or "\n" in output[:-1]:
        raise ValueError("invalid response from decision program")
    op, sep, value = output[:-1].partition("\t")
    if not sep:
        raise ValueError("incomplete decision")
    if op == "reply":
        return value
    if op == "insert":
        job = db.execute("INSERT INTO jobs(payload) VALUES (?)", (value,))
        return f"ok\t{job.lastrowid}"
    raise ValueError(f"unknown decision {op!r}")


def serve(database):
    decision = os.environ.get("QUEUE_DECISION", Path(__file__).with_name("decision"))
    with sqlite3.connect(database, timeout=20) as db:
        db.execute("CREATE TABLE IF NOT EXISTS jobs(id INTEGER PRIMARY KEY, payload TEXT NOT NULL)")
        for raw in sys.stdin:
            with db:
                db.execute("BEGIN IMMEDIATE")
                reply = handle(db, decision, raw.removesuffix("\n"))
            print(reply, flush=True)


if __name__ == "__main__":
    serve(sys.argv[1])
