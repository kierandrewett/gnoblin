//! The rules a workspace's options are held to, whichever adapter they came through: the std table (`workspace_new`,
//! `workspace_set_gaps`, `policy_workspaces`), the `workspace` and `workspaces` classes, and the library's own default and
//! per-output workspaces. Each adapter reads its values and hands them here; a refusal names the option that is wrong.

use crate::error::{Fail, Res};

/// The gaps of a workspace, `inner` between its windows and `outer` round them: each a finite number of at least zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Gaps {
    inner: f64,
    outer: f64,
}

impl Gaps {
    /// No gap on either side.
    pub(crate) const NONE: Gaps = Gaps { inner: 0.0, outer: 0.0 };

    /// The gaps `inner` and `outer`, each held to the gap rule. A refusal names the gap `{what}.inner` or `{what}.outer`, with the
    /// inner one checked first.
    pub(crate) fn new(inner: f64, outer: f64, what: &str) -> Res<Gaps> {
        Ok(Gaps {
            inner: check_gap(inner, what, "inner")?,
            outer: check_gap(outer, what, "outer")?,
        })
    }

    pub(crate) fn inner(self) -> f64 {
        self.inner
    }

    pub(crate) fn outer(self) -> f64 {
        self.outer
    }
}

/// The gap rule: a finite number of at least zero.
fn check_gap(value: f64, what: &str, side: &str) -> Res<f64> {
    if value.is_finite() && value >= 0.0 {
        Ok(value)
    } else {
        Err(Fail::type_error(format!(
            "{what}.{side} must be a finite number of at least 0, got {value}"
        )))
    }
}

/// What a workspace is made from: an id that is not empty, a name (the id when it is empty) and gaps held to the gap rule.
///
/// It is built in the order an adapter reads its options, so a refusal names the first option that is wrong: [`Spec::new`] checks
/// the id, [`Spec::named`] takes the name, and [`Spec::gapped`] checks the gaps.
#[derive(Debug)]
pub(crate) struct Spec {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) gaps: Gaps,
}

impl Spec {
    /// A workspace with the id `id`, no name of its own and no gaps.
    pub(crate) fn new(id: String) -> Res<Spec> {
        if id.is_empty() {
            return Err(Fail::type_error("Workspace options.id must be a non-empty string"));
        }
        Ok(Spec {
            id,
            name: String::new(),
            gaps: Gaps::NONE,
        })
    }

    /// The workspace's name; an empty one is its id.
    pub(crate) fn named(self, name: String) -> Spec {
        Spec { name, ..self }
    }

    /// The workspace's gaps, held to the gap rule as `Workspace options.gaps.inner` and `.outer`.
    pub(crate) fn gapped(self, inner: f64, outer: f64) -> Res<Spec> {
        let gaps = Gaps::new(inner, outer, "Workspace options.gaps")?;
        Ok(self.with_gaps(gaps))
    }

    /// The workspace's gaps, already held to the gap rule (the per-output policy's).
    pub(crate) fn with_gaps(self, gaps: Gaps) -> Spec {
        Spec { gaps, ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gap_is_a_finite_number_of_at_least_zero_and_a_refusal_names_the_side() {
        assert_eq!(
            Gaps::new(0.0, 12.5, "gaps").map(|g| (g.inner(), g.outer())).ok(),
            Some((0.0, 12.5))
        );
        let inner = Gaps::new(-1.0, f64::NAN, "gaps").err().map(|fail| fail.message);
        assert_eq!(
            inner.as_deref(),
            Some("gaps.inner must be a finite number of at least 0, got -1")
        );
        let outer = Gaps::new(1.0, f64::INFINITY, "gaps").err().map(|fail| fail.message);
        assert_eq!(
            outer.as_deref(),
            Some("gaps.outer must be a finite number of at least 0, got inf")
        );
    }

    #[test]
    fn a_spec_checks_its_id_before_its_gaps_and_names_the_option() {
        let empty = Spec::new(String::new()).err().map(|fail| fail.message);
        assert_eq!(
            empty.as_deref(),
            Some("Workspace options.id must be a non-empty string")
        );
        let gaps = Spec::new("w".to_owned())
            .and_then(|spec| spec.named(String::new()).gapped(1.0, -2.0))
            .err()
            .map(|fail| fail.message);
        assert_eq!(
            gaps.as_deref(),
            Some("Workspace options.gaps.outer must be a finite number of at least 0, got -2")
        );
    }
}
