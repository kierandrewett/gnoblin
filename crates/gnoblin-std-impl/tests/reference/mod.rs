//! The committed reference of the parity tests: what the former TypeScript std did in their scenarios, recorded before it was removed.
#![allow(dead_code)]

use gnoblin_testkit::oracle::Fixtures;

/// The recorded reference. The test of a scenario compares the native std's run with the file.
pub fn fixtures() -> Fixtures {
    Fixtures::new("crates/gnoblin-std-impl/tests/fixtures/reference")
}
