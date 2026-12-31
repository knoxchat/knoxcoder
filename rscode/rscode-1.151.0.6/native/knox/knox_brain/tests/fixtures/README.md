# Fixtures

The TypeScript of KnoxCoder 2.x wrote everything here (`extensions/knox/src/core/context/memory`). The Rust tests compare with it, so do not write these files with Rust.

- `math/`, `text/`, `config-defaults.json`, `encrypted-export.json`: the results of the functions with the same names, over a list of inputs that is in the file. The password of the export is in `export_crypto.rs`.
- `db/<date>.sqlite`: a brain that the code of that day made, with a few rows in every table it had. The days are those on which the schema changed.
- `db/<date>.migrated.json`: the same brain after the TypeScript of 2026-12-29 opened it: `sqlite_master`, and the rows of every table. Of a full-text index it has the words.
- `db/replay.ops.json`: calls of the store. `replay.json` has what each returned and the tables after them, `replay.sqlite` the database, `replay.export.json` its export and `replay.snapshot.json.gz` a checkpoint of it.
- `db/project-memory.sqlite`: the database of project memory from before the brain.

Times of the run are written as `now` and random ids as `uuid`.
