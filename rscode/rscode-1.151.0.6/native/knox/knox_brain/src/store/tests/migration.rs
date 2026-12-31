// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Databases of every released schema open and become what the TypeScript made of them.

use crate::testing::{TestBrain, assert_same, dump, fixture};
use serde_json::Value;

#[test]
fn every_older_database_migrates_like_2x() {
    for date in ["2026-09-27", "2026-10-02", "2026-10-13", "2026-10-28", "2026-10-31", "2026-11-08", "2026-12-29"] {
        let test = TestBrain::of_fixture(&format!("db/{date}.sqlite"));
        let expected: Value = fixture(&format!("db/{date}.migrated.json"));
        assert_same(&dump(&test.db()), &expected, date);
        // Opening it once more changes nothing.
        test.brain.close();
        assert_same(&dump(&test.db()), &expected, date);
    }
}
