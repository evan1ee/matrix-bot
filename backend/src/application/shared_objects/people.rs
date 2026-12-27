//! What to call the people in a list or ledger, and who is meant by a name.

use std::collections::HashMap;

use super::port::Member;
use crate::application::AppError;
use crate::domain::shared_objects::Person;

/// The members of one room, and which of them is the person asking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct People {
    members: Vec<Member>,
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
            members: members.to_vec(),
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

    /// Every member but the bot, in the order of their ids.
    pub fn everyone(&self) -> Vec<Person> {
        let mut everyone: Vec<Person> = self.members.iter().map(|m| m.person.clone()).collect();
        everyone.sort();
        everyone
    }

    /// The member `name` means: the one with this id, else with this display
    /// name, else with this name in front of the server. `me` is the person
    /// asking, who wrote as `sender` if that is known.
    pub fn find(&self, name: &str, sender: Option<&Person>) -> Result<Person, WhoError> {
        let name = name.trim();
        if name.eq_ignore_ascii_case("me") {
            return self.me(sender);
        }
        let wanted = name.to_lowercase();
        let is_id = |member: &Member| member.person.as_str() == name;
        // The way `name` shows people, so that an answer can be repeated.
        let is_called = |member: &Member| {
            usable_name(member).is_some_and(|name| name.to_lowercase() == wanted)
                || self.name(&member.person).to_lowercase() == wanted
        };
        let local = wanted.strip_prefix('@').unwrap_or(&wanted);
        let is_local = |member: &Member| {
            let id = member.person.as_str().to_lowercase();
            id[1..].split(':').next() == Some(local)
        };
        let tests: [&dyn Fn(&Member) -> bool; 3] = [&is_id, &is_called, &is_local];
        for test in tests {
            let found: Vec<&Member> = self.members.iter().filter(|m| test(m)).collect();
            match found.as_slice() {
                [] => {}
                [one] => return Ok(one.person.clone()),
                several => {
                    return Err(WhoError::Several {
                        name: name.to_owned(),
                        ids: ids(several.iter().map(|m| &m.person)),
                    })
                }
            }
        }
        Err(WhoError::NotHere(name.to_owned()))
    }

    /// Which member the person asking is.
    pub fn me(&self, sender: Option<&Person>) -> Result<Person, WhoError> {
        let here: Vec<&Person> = self
            .asking
            .iter()
            .filter(|person| self.members.iter().any(|m| m.person == **person))
            .collect();
        if let Some(sender) = sender.filter(|sender| here.contains(sender)) {
            return Ok(sender.clone());
        }
        match here.as_slice() {
            [] => Err(WhoError::YouAreNotHere),
            [one] => Ok((*one).clone()),
            several => Err(WhoError::WhichOfYours(ids(several.iter().copied()))),
        }
    }
}

/// Why it is not clear who is meant. An answer may contain what other people
/// call themselves.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WhoError {
    #[error("{0} is not in this room")]
    NotHere(String),
    #[error("{name} could be {ids}. Use the full id")]
    Several { name: String, ids: String },
    #[error("You are in this room as {0}. Say which one you mean")]
    WhichOfYours(String),
    #[error("You are not in this room")]
    YouAreNotHere,
}

impl From<WhoError> for AppError {
    fn from(err: WhoError) -> Self {
        Self::Validation(format!("{err}."))
    }
}

fn ids<'a>(people: impl Iterator<Item = &'a Person>) -> String {
    let mut ids: Vec<&str> = people.map(Person::as_str).collect();
    ids.sort_unstable();
    ids.join(" or ")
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

    fn member(id: &str, name: Option<&str>) -> Member {
        Member {
            person: person(id),
            display_name: name.map(str::to_owned),
        }
    }

    #[test]
    fn a_name_is_shown_only_when_it_can_be_only_one_person() {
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

    #[test]
    fn someone_is_found_by_id_then_name_then_the_front_of_the_id() {
        let people = People::new(
            &[
                member("@ann:x", Some("Ann")),
                member("@bob:x", Some("Robert")),
                member("@rob:x", Some("Bob")),
                member("@eve:x", Some("@zoe:x")),
                member("@tom:x", Some("Tom")),
                member("@tom:y", Some("tom")),
                member("@kim:x", None),
                member("@kim:y", None),
            ],
            &[person("@ann:x")],
        );
        let found = |name: &str| people.find(name, None).map(|p| p.as_str().to_owned());
        for (name, id) in [
            ("@bob:x", "@bob:x"),
            ("robert", "@bob:x"),
            (" Bob ", "@rob:x"),
            ("rob", "@rob:x"),
            ("@eve", "@eve:x"),
            ("Tom (@tom:x)", "@tom:x"),
            ("Me", "@ann:x"),
        ] {
            assert_eq!(found(name), Ok(id.to_owned()), "{name}");
        }
        for (name, ids) in [("Tom", "@tom:x or @tom:y"), ("kim", "@kim:x or @kim:y")] {
            let several = WhoError::Several {
                name: name.into(),
                ids: ids.into(),
            };
            assert_eq!(found(name), Err(several));
        }
        // Not Eve, who only calls herself that.
        for name in ["@zoe:x", "zoe", "", "@", "@BOB:X"] {
            assert_eq!(found(name), Err(WhoError::NotHere(name.into())), "{name}");
        }
    }

    #[test]
    fn me_is_who_wrote_or_the_only_one_it_can_be() {
        let members = [
            member("@ann:x", None),
            member("@ann:y", None),
            member("@bob:x", None),
        ];
        let (home, work, away) = (person("@ann:x"), person("@ann:y"), person("@ann:z"));

        let one = People::new(&members, &[home.clone(), away.clone()]);
        assert_eq!(one.me(None), Ok(home.clone()));
        // They wrote from a chat elsewhere, with an id that is not in the room.
        assert_eq!(one.me(Some(&away)), Ok(home.clone()));

        let two = People::new(&members, &[home.clone(), work.clone()]);
        assert_eq!(two.me(Some(&work)), Ok(work));
        let both = "@ann:x or @ann:y".to_owned();
        assert_eq!(two.me(None), Err(WhoError::WhichOfYours(both)));
        // Nobody else can be "me", whoever says so.
        assert!(two.me(Some(&person("@bob:x"))).is_err());

        let none = People::new(&members, &[away]);
        assert_eq!(none.me(None), Err(WhoError::YouAreNotHere));
    }
}
