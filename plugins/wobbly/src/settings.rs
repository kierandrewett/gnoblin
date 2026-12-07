//! The plugin's block of `config.kdl`: how the windows wobble. A key the block leaves out keeps its default, and so does a
//! key with a mistake, which is reported with its place.

use gnoblin::config::{Block, Node, Problem};

use crate::jelly::Feel;

/// Every key of the block.
const KEYS: &[&str] = &["friction", "spring"];

/// The range each key takes.
const FRICTION: (f64, f64) = (0.1, 10.0);
const SPRING: (f64, f64) = (0.5, 20.0);

/// What `block` says, and a problem for each mistake in it.
pub(crate) fn read(block: &Block) -> (Feel, Vec<Problem>) {
    let mut problems = block.unknown(KEYS);
    let mut feel = Feel::default();
    for (name, range, slot) in [
        ("friction", FRICTION, &mut feel.friction),
        ("spring", SPRING, &mut feel.spring),
    ] {
        match block
            .get(name)
            .and_then(|found| found.map(|node| within(node, range)).transpose())
        {
            Ok(Some(value)) => *slot = value,
            Ok(None) => {}
            Err(problem) => problems.push(problem),
        }
    }
    (feel, problems)
}

/// The number `node` holds, from `min` to `max`.
fn within(node: &Node, (min, max): (f64, f64)) -> Result<f64, Problem> {
    let value = node.float()?;
    if (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(node.problem(format!(
            "`{}` takes a number from {min} to {max}, got {value}",
            node.name()
        )))
    }
}
