//! What to call the people in a list or ledger.

use std::collections::HashMap;

use super::port::Member;
use crate::domain::shared_objects::Person;

/// The members of one room, and which of them is the person asking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct People {
    names: HashMap<Person, String>,
    asking: Vec<Person>,
}

impl People {
    pub(super) fn new(members: &[Member], asking: &[Person]) -> Self {
        let mut uses: HashMap<String, usize> = HashMap::new();
        for name in members.iter().filter_map(usable_name) {
            *uses.entry(name.to_lowercase()).or_default() += 1;
        }
        let names = members
            .iter()
            .filter_map(|member| {
                let name = usable_name(member)?;
                let shown = if uses[&name.to_lowercase()] == 1 {
                    name.to_owned()
                } else {
                    format!("{name} ({})", member.person.as_str())
                };
                Some((member.person.clone(), shown))
            })
            .collect();
        Self {
            names,
            asking: asking.to_vec(),
        }
    }

    /// Their display name, with the id when somebody else uses it too; only the
    /// id for someone who has no name or left the room.
    pub fn name<'a>(&'a self, person: &'a Person) -> &'a str {
        self.names
            .get(person)
            .map_or_else(|| person.as_str(), String::as_str)
    }

    pub fn is_asking(&self, person: &Person) -> bool {
        self.asking.contains(person)
    }
}

/// A name that looks like an id could pass for somebody else's.
fn usable_name(member: &Member) -> Option<&str> {
    let name = member.display_name.as_deref()?.trim();
    (!name.is_empty() && !name.starts_with('@')).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: &str) -> Person {
        Person::parse(id).unwrap()
    }

    #[test]
    fn a_name_is_shown_only_when_it_can_be_only_one_person() {
        let member = |id: &str, name: Option<&str>| Member {
            person: person(id),
            display_name: name.map(str::to_owned),
        };
        let people = People::new(
            &[
                member("@ann:x", Some(" Ann ")),
                member("@bob:x", Some("Bob")),
                member("@bob:y", Some("bob")),
                member("@none:x", None),
                member("@blank:x", Some("  ")),
                member("@liar:x", Some("@ann:x")),
            ],
            &[person("@ann:x")],
        );

        let shown = |id: &str| people.name(&person(id)).to_owned();
        assert_eq!(shown("@ann:x"), "Ann");
        assert_eq!(shown("@bob:x"), "Bob (@bob:x)");
        assert_eq!(shown("@bob:y"), "bob (@bob:y)");
        for id in ["@none:x", "@blank:x", "@liar:x", "@left:x"] {
            assert_eq!(shown(id), id);
        }
        assert!(people.is_asking(&person("@ann:x")));
        assert!(!people.is_asking(&person("@bob:x")));
    }
}
