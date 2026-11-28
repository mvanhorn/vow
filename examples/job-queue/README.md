# Persistent job queue

The queue accepts one tab-separated UTF-8 request per line. A Python adapter owns SQLite transactions and launches a native Vow program for each decision. The checked modules separate the wire protocol, the pure queue decisions, and standard I/O. Each response is written after the transaction commits.

From the repository root, build the CLI and use the configured host linker and runtime to build the demo.

```sh
cargo build --locked -p vow_cli
VOW="$PWD/target/debug/vow"
"$VOW" build examples/job-queue -o examples/job-queue/decision
db=$(mktemp)
printf 'submit\tfirst\nenqueue\tk\tsecond\nenqueue\tk\tsecond\nenqueue\tk\tother\nget\t2\n' |
  python3 examples/job-queue/adapter.py "$db"
```

The replies are `ok 1`, `ok 2`, `ok 2`, `conflict`, and `job 2 second`, with tabs between fields. Independent adapter processes share one database. The v1 schema is a table named `jobs` with columns `id INTEGER PRIMARY KEY` and `payload TEXT NOT NULL`. V2 adds a `requests` table for key-to-job mappings.

## Review a compatibility change

Commit `2f30984` contains the v1 application and `0894013` adds the keyed enqueue operation. Use the current compiler to examine v1 and rename its internal function while keeping the public wire word `submit`.

```sh
work=$(mktemp -d)
mkdir "$work/v1"
git archive 2f30984:examples/job-queue | tar -xf - -C "$work/v1"
"$VOW" query change --symbol main::queue::submit "$work/v1"
python3 scripts/change_snapshot.py --vow "$VOW" plan "$work/v1" main::queue::submit enqueue > "$work/plan.json"
cat "$work/plan.json"
result=$(python3 scripts/change_snapshot.py --vow "$VOW" apply "$work/v1" "$work/plan.json")
"$VOW" build "$result" -o "$work/decision"
printf 'submit\tfirst\nget\t1\n' | QUEUE_DECISION="$work/decision" python3 "$work/v1/adapter.py" "$work/jobs.db"
```

The compiler collects declared effects and contract clauses while resolving direct call sites to the target and its transitive callers. The v1 slice includes `queue.submit`, `wire.decide`, and `main.main`. Only the first two files need a rename edit. Byte offsets refer to UTF-8 source. Symbol keys survive a body edit and change when the package, module or declaration is renamed.

The plan binds the compiler executable and all Vow source bytes with SHA-256. Apply recomputes it, writes into an independent temporary tree and checks the result using the compiler before reporting the tree path. Editing even a comment after planning invalidates the plan. The original files and SQLite adapter remain available to compare with the result.

## Combine independent proposals

Two agents can plan renames from the same source tree, including changes to the same file. Apply accepts both reviewed plans in one invocation. It rejects stale plans, overlapping edits, and proposals that share an old or new identifier. It resolves both resulting symbols before publishing the temporary source tree. The check is limited to the supported top-level function renames.

Run this example against the current v2 application with the same compiler and evaluation checkout:

```sh
python3 scripts/change_snapshot.py --vow "$VOW" plan examples/job-queue main::queue::submit submit_job > "$work/submit.json"
python3 scripts/change_snapshot.py --vow "$VOW" plan examples/job-queue main::queue::enqueue enqueue_job > "$work/enqueue.json"
result=$(python3 scripts/change_snapshot.py --vow "$VOW" apply examples/job-queue "$work/submit.json" "$work/enqueue.json")
"$VOW" build "$result" -o "$work/decision"
QUEUE_DECISION="$work/decision" python3 "$EVAL/experiments/accepted-changes/queue_accept.py" python3 examples/job-queue/adapter.py
```

## Evidence and limits

The context graph covers recorded, statically resolved calls in the loaded workspace. Indirect dispatch, external callers, runtime behavior and wire compatibility remain open obligations. Declared contract text is reported for inspection. The rename requires a fresh identifier, a top-level function and a declaration or directly resolved call for every occurrence of the old name in identifier tokens. This excludes callback references, ambiguous names and some valid refactorings. Snapshot generation currently supports standalone Vow source directories. SHA-256 here invalidates whole snapshots. It cannot establish semantic equivalence or preserve caches across unrelated edits.

The independent public acceptance runner in the evaluation repository checks the v2 executable through the adapter, including state from v1, restarts and competing requests. With that repository at `$EVAL`, run it against the built application.

```sh
python3 "$EVAL/experiments/accepted-changes/queue_accept.py" python3 examples/job-queue/adapter.py
```

SQLite serialization and process creation per request are part of this application's cost. The functional demonstration alone cannot establish a speedup, an agent cost advantage, or behavior at million-line scale.

For repeated declaration checks, start `vow query effects --snapshots --symbol main::queue::submit examples/job-queue`. Send one JSON object per line mapping every project-relative Vow source path to its complete text. Each reply covers exactly that in-memory revision. The process retains the compiler database and rechecks workspace errors before emitting facts. A broken revision returns null facts, and a later repair can recover in the same session. A changed file set requires starting a new process. This prototype supports standalone directories and reads the standard library from the compiler. It does not write snapshots to disk.
