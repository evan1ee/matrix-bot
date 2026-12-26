//! Which operations on an object count, and in what order.

use std::collections::HashSet;

use super::Person;

/// One change someone made to a shared object, as it appeared in the room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation<A> {
    pub event_id: String,
    pub sender: Person,
    /// The server's time in milliseconds.
    pub timestamp: i64,
    pub op_id: String,
    /// False when the sender can't be proven or the event is redacted.
    pub counts: bool,
    /// `None` when Halo could not read it. It still uses up its `op_id`.
    pub action: Option<A>,
}

/// Drops what does not count, sorts by (timestamp, event id) and keeps the
/// first of each `op_id`.
///
/// The order of these steps matters. An unproven event may carry a copied
/// `op_id`; dropped any later, it would take the place of the real operation.
pub fn in_order<A>(mut ops: Vec<Operation<A>>) -> Vec<Operation<A>> {
    ops.retain(|op| op.counts);
    ops.sort_by(|a, b| {
        a.timestamp
            .cmp(&b.timestamp)
            .then_with(|| a.event_id.cmp(&b.event_id))
    });
    let mut seen = HashSet::new();
    ops.retain(|op| seen.insert(op.op_id.clone()));
    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(event_id: &str, timestamp: i64, op_id: &str) -> Operation<()> {
        Operation {
            event_id: event_id.into(),
            sender: Person::parse("@ann:x.org").unwrap(),
            timestamp,
            op_id: op_id.into(),
            counts: true,
            action: Some(()),
        }
    }

    fn ids(ops: Vec<Operation<()>>) -> Vec<String> {
        in_order(ops).into_iter().map(|op| op.event_id).collect()
    }

    #[test]
    fn operations_go_by_time_and_then_by_event_id() {
        let ops = vec![
            op("$b", 2, "1"),
            op("$a", 2, "2"),
            op("$B", 2, "3"),
            op("$z", 1, "4"),
        ];
        assert_eq!(ids(ops), ["$z", "$B", "$a", "$b"]);
    }

    #[test]
    fn the_earliest_of_an_op_id_counts_whatever_arrives_first() {
        let ops = vec![op("$late", 3, "same"), op("$early", 2, "same")];
        assert_eq!(ids(ops), ["$early"]);
    }

    #[test]
    fn an_unproven_copy_does_not_displace_the_real_operation() {
        let copy = Operation {
            counts: false,
            ..op("$copy", 1, "same")
        };
        assert_eq!(ids(vec![copy, op("$real", 2, "same")]), ["$real"]);
    }

    #[test]
    fn an_unreadable_operation_still_uses_up_its_op_id() {
        let unreadable = Operation {
            action: None,
            ..op("$unreadable", 1, "same")
        };
        assert_eq!(
            ids(vec![unreadable, op("$later", 2, "same")]),
            ["$unreadable"]
        );
    }
}
