//! The order in which a selection is evaluated. Writing the SQL is left to the caller.
//!
//! Filters between two hops describe the same entries and form a run. Runs are evaluated
//! from left to right, each on the entries that the hop before it reached.

use std::ops::Range;

use tuskdb_common::model::Name;
use tuskdb_common::query::{Field, Scalar, Step};
use uuid::Uuid;

use crate::traits::StoreError;

use super::Result;
use super::values::{Cites, Extracts, Hop, Property};

pub(super) enum Op {
    Follow(Hop),
    Test(Test),
    // Relation filters refer to names in the pinned snapshot, including aliases and redirects.
    Edge(Hop, Name),
    Cites(Cites),
    Extracts(Extracts),
}

/// A condition on the member's visible entry version.
pub(super) enum Test {
    Kind(String),
    Label(String),
    Property(Property),
}

/// The steps of a selection. Conditions that one row has to meet are one operation.
pub(super) struct Steps(Vec<Op>);

impl Steps {
    pub(super) fn compile(steps: &[Step<'_>]) -> Result<Self> {
        let mut ops = Vec::with_capacity(steps.len());
        for &step in steps {
            let op = match step {
                Step::Follow(field) => Op::Follow(Hop::new(field)?),
                Step::Filter(field, value) => filter(field, value)?,
            };
            add(&mut ops, op);
        }
        Ok(Self(ops))
    }

    pub(super) fn ops(&self) -> &[Op] {
        &self.0
    }

    /// The filters of each run. The operation at the end of a run is the hop that leaves it.
    pub(super) fn runs(&self) -> Vec<Range<usize>> {
        let hops = self.0.iter().enumerate();
        let hops = hops.filter(|(_, op)| matches!(op, Op::Follow(_)));
        let mut runs = Vec::new();
        let mut start = 0;
        for (hop, _) in hops {
            runs.push(start..hop);
            start = hop + 1;
        }
        runs.push(start..self.0.len());
        runs
    }

    /// The filter of a run that names its entries through an index. Readers narrow as they
    /// go, so the last one is the likely best.
    pub(super) fn seed(&self, run: &Range<usize>) -> Option<usize> {
        run.clone().rev().find(|&step| match &self.0[step] {
            Op::Edge(..) => true,
            Op::Cites(cites) => cites.source.is_some(),
            _ => false,
        })
    }
}

fn property(name: &str, value: Scalar<'_>) -> Property {
    let (scalar_type, value) = match value {
        Scalar::Boolean(b) => ("boolean", b.to_string()),
        Scalar::String(s) => ("string", s.to_owned()),
        // Negative zero is stored as zero.
        Scalar::Number(0.0) => ("number", "0".to_owned()),
        Scalar::Number(n) => ("number", n.to_string()),
    };
    Property {
        name: name.to_owned(),
        scalar_type,
        value,
    }
}

fn filter(field: Field<'_>, value: Scalar<'_>) -> Result<Op> {
    Ok(match (field, value) {
        (Field::Kind, Scalar::String(kind)) => Op::Test(Test::Kind(kind.to_owned())),
        (Field::System("access_label"), Scalar::String(label)) => {
            Op::Test(Test::Label(label.to_owned()))
        }
        (Field::System("citation_state"), Scalar::String(state)) => Op::Cites(Cites {
            state: Some(state.to_owned()),
            ..Cites::default()
        }),
        (Field::System("anchor_status"), Scalar::String(status)) => Op::Cites(Cites {
            status: Some(status.to_owned()),
            ..Cites::default()
        }),
        (Field::System("cited_source_id"), Scalar::String(id)) => Op::Cites(Cites {
            // Text that is not an ID matches no citation.
            source: Some(
                id.parse::<Uuid>()
                    .map_or_else(|_| id.to_owned(), |id| id.to_string()),
            ),
            ..Cites::default()
        }),
        (Field::Property(name), value) => Op::Test(Test::Property(property(name, value))),
        (Field::Extracted(name), value) => Op::Extracts(Extracts(vec![property(name, value)])),
        (field @ (Field::Outgoing(_) | Field::Incoming(_)), Scalar::String(target)) => {
            let target = Name::new(target).map_err(|_| StoreError::InvalidQuery)?;
            Op::Edge(Hop::new(field)?, target)
        }
        _ => return Err(StoreError::UnsupportedQuery),
    })
}

fn run_of(ops: &mut [Op]) -> impl Iterator<Item = &mut Op> {
    let ops = ops.iter_mut().rev();
    ops.take_while(|op| !matches!(op, Op::Follow(_)))
}

// Filters of one run commute, so conditions on one citation or representation are joined.
// The query holds at most one distinct value per field in a run.
fn add(ops: &mut Vec<Op>, op: Op) {
    match &op {
        Op::Cites(more) => {
            let earlier = run_of(ops).find_map(|op| match op {
                Op::Cites(cites) => Some(cites),
                _ => None,
            });
            if let Some(cites) = earlier {
                cites.state = cites.state.take().or_else(|| more.state.clone());
                cites.source = cites.source.take().or_else(|| more.source.clone());
                cites.status = cites.status.take().or_else(|| more.status.clone());
                return;
            }
        }
        Op::Extracts(more) => {
            let earlier = run_of(ops).find_map(|op| match op {
                Op::Extracts(extracts) => Some(extracts),
                _ => None,
            });
            if let Some(extracts) = earlier {
                extracts.0.extend(more.0.iter().cloned());
                return;
            }
        }
        _ => {}
    }
    ops.push(op);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hop_ends_a_run_and_a_filter_can_seed_one() {
        let on = |field, value| Step::Filter(field, Scalar::String(value));
        let topic = on(Field::Property("topic"), "batteries");
        let partner = on(Field::Outgoing("works_with"), "northwind");
        let user = on(Field::Outgoing("uses"), "lfp");
        let cited = on(Field::System("cited_source_id"), "src");
        let stale = on(Field::System("citation_state"), "stale");
        let develops = Step::Follow(Field::Outgoing("develops"));
        for (steps, expected) in [
            (vec![], vec![(0..0, None)]),
            (vec![topic, stale], vec![(0..2, None)]),
            (vec![partner, user, topic], vec![(0..3, Some(1))]),
            (
                vec![develops, develops],
                vec![(0..0, None), (1..1, None), (2..2, None)],
            ),
            (
                vec![topic, develops, partner, develops, cited],
                vec![(0..1, None), (2..3, Some(2)), (4..5, Some(4))],
            ),
            // Both conditions are on the same citation, so they are one operation.
            (vec![cited, stale], vec![(0..1, Some(0))]),
        ] {
            let plan = Steps::compile(&steps).expect("steps");
            let runs = plan.runs().into_iter();
            let runs: Vec<_> = runs.map(|run| (run.clone(), plan.seed(&run))).collect();
            assert_eq!(runs, expected, "{steps:?}");
        }
    }
}
