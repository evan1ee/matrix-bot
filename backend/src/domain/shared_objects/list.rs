//! A shared to-do list or checklist, as Halo's `ListModule` reads it.

use std::collections::HashSet;

use chrono::NaiveDate;

use super::text::{valid_entry_id, valid_text};
use super::{in_order, is_due_date, Operation, Person, SharedObjectError};

const MAX_ITEMS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMode {
    Checklist,
    Todo,
}

/// A valid item, not yet on a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewItem {
    id: String,
    text: String,
    assignee: Option<Person>,
    due: Option<String>,
}

impl NewItem {
    pub fn new(
        id: String,
        text: String,
        assignee: Option<Person>,
        due: Option<String>,
    ) -> Result<Self, SharedObjectError> {
        valid_entry_id(&id)?;
        valid_text(&text)?;
        valid_due(due.as_deref())?;
        Ok(Self {
            id,
            text,
            assignee,
            due,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn assignee(&self) -> Option<&Person> {
        self.assignee.as_ref()
    }

    pub fn due(&self) -> Option<&str> {
        self.due.as_deref()
    }
}

/// The message that creates a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRoot {
    title: String,
    mode: ListMode,
    items: Vec<NewItem>,
}

impl ListRoot {
    pub fn new(
        title: String,
        mode: ListMode,
        items: Vec<NewItem>,
    ) -> Result<Self, SharedObjectError> {
        valid_text(&title)?;
        if items.len() > MAX_ITEMS {
            return Err(SharedObjectError::TooManyItems);
        }
        let mut ids = HashSet::new();
        if !items.iter().all(|item| ids.insert(item.id.as_str())) {
            return Err(SharedObjectError::RepeatedItem);
        }
        Ok(Self { title, mode, items })
    }
}

/// One change to a list. `item` is always an item's id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListAction {
    Add(NewItem),
    Check {
        item: String,
        checked: bool,
    },
    Edit {
        item: String,
        text: String,
    },
    Remove {
        item: String,
    },
    /// `None` takes the item away from whoever had it.
    Assign {
        item: String,
        assignee: Option<Person>,
    },
    /// `None` removes the date.
    Due {
        item: String,
        due: Option<String>,
    },
    Close,
    Reopen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub id: String,
    pub text: String,
    pub creator: Person,
    /// Who ticked it; `None` while it is open.
    pub checked_by: Option<Person>,
    pub assignee: Option<Person>,
    /// `YYYY-MM-DD`, not necessarily a day that exists.
    pub due: Option<String>,
}

impl ListItem {
    fn new(item: NewItem, creator: Person) -> Self {
        Self {
            id: item.id,
            text: item.text,
            creator,
            checked_by: None,
            assignee: item.assignee,
            due: item.due,
        }
    }

    pub fn is_checked(&self) -> bool {
        self.checked_by.is_some()
    }

    /// Whether it is due on `day` or before. Dates of this shape sort as text,
    /// also one like `2027-02-31`, which Halo accepts.
    pub fn is_due_by(&self, day: NaiveDate) -> bool {
        let day = day.format("%Y-%m-%d").to_string();
        self.due.as_ref().is_some_and(|due| *due <= day)
    }

    pub fn is_due_on(&self, day: NaiveDate) -> bool {
        self.due.as_deref() == Some(day.format("%Y-%m-%d").to_string().as_str())
    }
}

/// A list after its operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListState {
    title: String,
    mode: ListMode,
    creator: Person,
    items: Vec<ListItem>,
    closed: bool,
    /// Every id ever used: a removed item's id never comes back.
    used_ids: HashSet<String>,
}

impl ListState {
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn mode(&self) -> ListMode {
        self.mode
    }

    pub fn creator(&self) -> &Person {
        &self.creator
    }

    /// The items on the list, in the order they were added.
    pub fn items(&self) -> &[ListItem] {
        &self.items
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Does what `sender` asks, or nothing if Halo would refuse it.
    pub(super) fn carry_out(&mut self, sender: &Person, action: ListAction) {
        if check_list(self, sender, &action).is_ok() {
            apply(self, sender.clone(), action);
        }
    }

    #[cfg(test)]
    pub fn closed(mut self) -> Self {
        let creator = self.creator.clone();
        self.carry_out(&creator, ListAction::Close);
        self
    }

    /// Whether an item with this id was on the list and is no longer.
    pub fn was_removed(&self, id: &str) -> bool {
        self.used_ids.contains(id) && self.item(id).is_err()
    }

    fn item(&self, id: &str) -> Result<&ListItem, ListRefusal> {
        self.items
            .iter()
            .find(|item| item.id == id)
            .ok_or(ListRefusal::NoSuchItem)
    }

    fn change(&mut self, id: &str, with: impl FnOnce(&mut ListItem)) {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            with(item);
        }
    }
}

/// Why an action leaves a list as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ListRefusal {
    #[error("the list is closed")]
    Closed,
    #[error("the list is not closed")]
    NotClosed,
    #[error("the list is full")]
    Full,
    #[error("this item id was used before")]
    IdUsed,
    #[error("there is no such item")]
    NoSuchItem,
    #[error("only the list's or the item's creator may do this")]
    NotAllowed,
    #[error(transparent)]
    Invalid(#[from] SharedObjectError),
}

/// The list `creator` started with `root`, after everything done to it.
pub fn reduce_list(root: ListRoot, creator: Person, ops: Vec<Operation<ListAction>>) -> ListState {
    let mut state = ListState {
        title: root.title,
        mode: root.mode,
        used_ids: root.items.iter().map(|item| item.id.clone()).collect(),
        items: root
            .items
            .into_iter()
            .map(|item| ListItem::new(item, creator.clone()))
            .collect(),
        creator,
        closed: false,
    };
    for op in in_order(ops) {
        if let Some(action) = op.action {
            state.carry_out(&op.sender, action);
        }
    }
    state
}

/// Whether Halo would accept `action` from `sender`. Ticking a ticked item is
/// accepted: it records who ticked it last.
pub fn check_list(
    state: &ListState,
    sender: &Person,
    action: &ListAction,
) -> Result<(), ListRefusal> {
    let owns_list = *sender == state.creator;
    let allowed = |yes: bool| yes.then_some(()).ok_or(ListRefusal::NotAllowed);

    match action {
        ListAction::Close | ListAction::Reopen if !owns_list => Err(ListRefusal::NotAllowed),
        ListAction::Close if state.closed => Err(ListRefusal::Closed),
        ListAction::Reopen if !state.closed => Err(ListRefusal::NotClosed),
        ListAction::Close | ListAction::Reopen => Ok(()),
        // A closed list takes no item changes until it is reopened.
        _ if state.closed => Err(ListRefusal::Closed),
        ListAction::Add(new) if state.used_ids.contains(&new.id) => Err(ListRefusal::IdUsed),
        ListAction::Add(_) if state.items.len() >= MAX_ITEMS => Err(ListRefusal::Full),
        ListAction::Add(_) => Ok(()),
        ListAction::Check { item, .. } => state.item(item).map(|_| ()),
        ListAction::Edit { item, text } => {
            valid_text(text)?;
            allowed(state.item(item)?.creator == *sender || owns_list)
        }
        ListAction::Remove { item } => allowed(state.item(item)?.creator == *sender || owns_list),
        ListAction::Assign { item, assignee } => {
            let current = state.item(item)?.assignee.as_ref();
            // Anyone may take an item, or give back their own.
            let for_oneself = match assignee {
                Some(new) => new == sender,
                None => current == Some(sender),
            };
            allowed(owns_list || for_oneself)
        }
        ListAction::Due { item, due } => {
            valid_due(due.as_deref())?;
            allowed(state.item(item)?.creator == *sender || owns_list)
        }
    }
}

/// Carries out an action `check_list` accepted.
fn apply(state: &mut ListState, sender: Person, action: ListAction) {
    match action {
        ListAction::Add(new) => {
            state.used_ids.insert(new.id.clone());
            state.items.push(ListItem::new(new, sender));
        }
        ListAction::Remove { item } => state.items.retain(|i| i.id != item),
        ListAction::Check { item, checked } => {
            state.change(&item, |i| i.checked_by = checked.then_some(sender));
        }
        ListAction::Edit { item, text } => state.change(&item, |i| i.text = text),
        ListAction::Assign { item, assignee } => state.change(&item, |i| i.assignee = assignee),
        ListAction::Due { item, due } => state.change(&item, |i| i.due = due),
        ListAction::Close => state.closed = true,
        ListAction::Reopen => state.closed = false,
    }
}

fn valid_due(due: Option<&str>) -> Result<(), SharedObjectError> {
    due.is_none_or(is_due_date)
        .then_some(())
        .ok_or(SharedObjectError::DueDate)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(name: &str) -> Person {
        Person::parse(&format!("@{name}:x.org")).unwrap()
    }

    fn new_item(id: &str) -> NewItem {
        NewItem::new(id.into(), format!("Buy {id}"), None, None).unwrap()
    }

    fn add(id: &str) -> ListAction {
        ListAction::Add(new_item(id))
    }

    fn check(item: &str, checked: bool) -> ListAction {
        ListAction::Check {
            item: item.into(),
            checked,
        }
    }

    fn edit(item: &str, text: &str) -> ListAction {
        ListAction::Edit {
            item: item.into(),
            text: text.into(),
        }
    }

    fn remove(item: &str) -> ListAction {
        ListAction::Remove { item: item.into() }
    }

    fn assign(item: &str, to: Option<&str>) -> ListAction {
        ListAction::Assign {
            item: item.into(),
            assignee: to.map(person),
        }
    }

    fn due(item: &str, date: Option<&str>) -> ListAction {
        ListAction::Due {
            item: item.into(),
            due: date.map(str::to_owned),
        }
    }

    /// Ann's list of milk and eggs, after these actions in this order.
    fn list(actions: &[(&str, ListAction)]) -> ListState {
        let items = vec![new_item("milk"), new_item("eggs")];
        let root = ListRoot::new("Groceries".into(), ListMode::Checklist, items).unwrap();
        let ops = actions
            .iter()
            .zip(1_i64..)
            .map(|((sender, action), n)| Operation {
                event_id: format!("${n}"),
                sender: person(sender),
                timestamp: n,
                op_id: n.to_string(),
                counts: true,
                action: Some(action.clone()),
            });
        reduce_list(root, person("ann"), ops.collect())
    }

    fn ids(state: &ListState) -> Vec<&str> {
        state.items().iter().map(|item| item.id.as_str()).collect()
    }

    /// `sender` is refused with `why`, and the list stays as it was.
    fn assert_refused(
        before: &[(&str, ListAction)],
        sender: &str,
        action: ListAction,
        why: ListRefusal,
    ) {
        let state = list(before);
        assert_eq!(
            check_list(&state, &person(sender), &action),
            Err(why),
            "{action:?}"
        );
        let mut after = before.to_vec();
        after.push((sender, action));
        assert_eq!(list(&after), state);
    }

    #[test]
    fn a_new_list_holds_its_first_items() {
        let state = list(&[]);
        assert_eq!(state.title(), "Groceries");
        assert_eq!(state.mode(), ListMode::Checklist);
        assert_eq!(state.creator(), &person("ann"));
        assert!(!state.is_closed());
        assert_eq!(ids(&state), ["milk", "eggs"]);
        assert_eq!(state.items()[0].creator, person("ann"));
        assert!(!state.items()[0].is_checked());
    }

    #[test]
    fn an_invalid_item_or_list_is_refused() {
        let item = |id: &str, text: &str, due: Option<&str>| {
            NewItem::new(id.into(), text.into(), None, due.map(str::to_owned))
        };
        assert_eq!(item("Milk", "Milk", None), Err(SharedObjectError::EntryId));
        assert_eq!(item("milk", " ", None), Err(SharedObjectError::Text));
        assert_eq!(
            item("milk", "Milk", Some("tomorrow")),
            Err(SharedObjectError::DueDate)
        );
        assert!(item("milk", "Milk", Some("2027-02-31")).is_ok());

        let root = |title: &str, items| ListRoot::new(title.into(), ListMode::Todo, items);
        assert_eq!(root("", vec![]), Err(SharedObjectError::Text));
        assert_eq!(
            root("Trip", vec![new_item("a"), new_item("a")]),
            Err(SharedObjectError::RepeatedItem)
        );
        let items = |n: u32| (0..n).map(|i| new_item(&i.to_string())).collect();
        assert!(root("Trip", items(100)).is_ok());
        assert_eq!(
            root("Trip", items(101)),
            Err(SharedObjectError::TooManyItems)
        );
    }

    #[test]
    fn anyone_may_add_and_owns_what_they_add() {
        let state = list(&[("bob", add("tea"))]);
        assert_eq!(ids(&state), ["milk", "eggs", "tea"]);
        assert_eq!(state.items()[2].creator, person("bob"));
    }

    #[test]
    fn anyone_may_tick_and_untick() {
        let state = list(&[("bob", check("milk", true))]);
        assert_eq!(state.items()[0].checked_by, Some(person("bob")));
        let state = list(&[("bob", check("milk", true)), ("cid", check("milk", false))]);
        assert!(!state.items()[0].is_checked());
        assert_refused(&[], "bob", check("tea", true), ListRefusal::NoSuchItem);
    }

    #[test]
    fn ticking_again_records_who_ticked_last() {
        let state = list(&[("bob", check("milk", true)), ("cid", check("milk", true))]);
        assert_eq!(state.items()[0].checked_by, Some(person("cid")));
    }

    #[test]
    fn a_removed_items_id_never_comes_back() {
        let removed = [("ann", remove("milk"))];
        assert_eq!(ids(&list(&removed)), ["eggs"]);
        assert_refused(&removed, "ann", add("milk"), ListRefusal::IdUsed);
        assert_refused(
            &removed,
            "ann",
            check("milk", true),
            ListRefusal::NoSuchItem,
        );
        assert_refused(&[], "bob", add("eggs"), ListRefusal::IdUsed);
        // The same for an item that was added later.
        let gone = [("bob", add("tea")), ("bob", remove("tea"))];
        assert_refused(&gone, "bob", add("tea"), ListRefusal::IdUsed);
    }

    #[test]
    fn a_full_list_takes_no_more_until_something_is_removed() {
        let fill: Vec<_> = (0..98).map(|n| ("bob", add(&n.to_string()))).collect();
        assert_eq!(list(&fill).items().len(), 100);
        assert_refused(&fill, "ann", add("tea"), ListRefusal::Full);

        let mut room = fill;
        room.extend([("ann", remove("milk")), ("ann", add("tea"))]);
        assert_eq!(list(&room).items().last().unwrap().id, "tea");
    }

    #[test]
    fn only_the_two_creators_edit_remove_and_date_an_item() {
        let bobs = [("bob", add("tea"))];
        for action in [
            edit("tea", "Green tea"),
            remove("tea"),
            due("tea", Some("2027-01-01")),
        ] {
            for creator in ["ann", "bob"] {
                assert_eq!(check_list(&list(&bobs), &person(creator), &action), Ok(()));
            }
            assert_refused(&bobs, "cid", action, ListRefusal::NotAllowed);
        }
        assert_refused(
            &bobs,
            "bob",
            edit("milk", "Oat milk"),
            ListRefusal::NotAllowed,
        );
        assert_refused(
            &[],
            "ann",
            edit("tea", "Green tea"),
            ListRefusal::NoSuchItem,
        );
        assert_refused(&[], "ann", remove("tea"), ListRefusal::NoSuchItem);
        assert_refused(&[], "ann", due("tea", None), ListRefusal::NoSuchItem);
    }

    #[test]
    fn an_edit_or_date_must_be_valid() {
        let state = list(&[
            ("ann", edit("milk", " Oat milk ")),
            ("ann", due("milk", Some("2027-01-01"))),
        ]);
        assert_eq!(state.items()[0].text, " Oat milk ", "kept as written");
        assert_eq!(state.items()[0].due.as_deref(), Some("2027-01-01"));

        let text = ListRefusal::Invalid(SharedObjectError::Text);
        assert_refused(&[], "ann", edit("milk", ""), text);
        let date = ListRefusal::Invalid(SharedObjectError::DueDate);
        assert_refused(&[], "ann", due("milk", Some("2027-13-01")), date);

        let dated = ("ann", due("milk", Some("2027-01-01")));
        assert_eq!(
            list(&[dated, ("ann", due("milk", None))]).items()[0].due,
            None
        );
    }

    #[test]
    fn only_the_lists_creator_assigns_other_people() {
        let state = list(&[("ann", assign("milk", Some("bob")))]);
        assert_eq!(state.items()[0].assignee, Some(person("bob")));
        assert_refused(
            &[],
            "bob",
            assign("milk", Some("cid")),
            ListRefusal::NotAllowed,
        );
        // Owning the item is not enough.
        let bobs = [("bob", add("tea"))];
        assert_refused(
            &bobs,
            "bob",
            assign("tea", Some("cid")),
            ListRefusal::NotAllowed,
        );
        assert_refused(&[], "ann", assign("tea", None), ListRefusal::NoSuchItem);
    }

    #[test]
    fn anyone_may_take_an_item_and_give_back_their_own() {
        let taken = [
            ("ann", assign("milk", Some("bob"))),
            ("cid", assign("milk", Some("cid"))),
        ];
        assert_eq!(list(&taken).items()[0].assignee, Some(person("cid")));
        assert_refused(&taken, "bob", assign("milk", None), ListRefusal::NotAllowed);
        assert_refused(&[], "bob", assign("milk", None), ListRefusal::NotAllowed);

        let mut returned = taken.to_vec();
        returned.push(("cid", assign("milk", None)));
        assert_eq!(list(&returned).items()[0].assignee, None);
    }

    #[test]
    fn a_closed_list_ignores_every_item_change() {
        let closed = [("ann", ListAction::Close)];
        assert!(list(&closed).is_closed());
        for action in [
            add("tea"),
            check("milk", true),
            edit("milk", "Oat milk"),
            remove("milk"),
            assign("milk", Some("ann")),
            due("milk", None),
            ListAction::Close,
        ] {
            assert_refused(&closed, "ann", action, ListRefusal::Closed);
        }
        let mut reopened = closed.to_vec();
        reopened.extend([("ann", ListAction::Reopen), ("bob", add("tea"))]);
        assert_eq!(ids(&list(&reopened)), ["milk", "eggs", "tea"]);
    }

    #[test]
    fn an_item_is_due_from_its_day_on() {
        let item = |due: Option<&str>| {
            let item = NewItem::new("a".into(), "Rent".into(), None, due.map(str::to_owned));
            ListItem::new(item.unwrap(), person("ann"))
        };
        let day = |text: &str| text.parse::<NaiveDate>().unwrap();
        let rent = item(Some("2027-02-28"));
        for (today, by, on) in [
            ("2027-02-27", false, false),
            ("2027-02-28", true, true),
            ("2027-03-01", true, false),
        ] {
            assert_eq!(
                (rent.is_due_by(day(today)), rent.is_due_on(day(today))),
                (by, on)
            );
        }
        assert!(!item(Some("2027-02-31")).is_due_by(day("2027-02-28")));
        assert!(item(Some("2027-02-31")).is_due_by(day("2027-03-01")));
        assert!(!item(None).is_due_by(day("2027-02-28")));
    }

    #[test]
    fn only_the_lists_creator_closes_and_reopens() {
        assert_refused(&[], "bob", ListAction::Close, ListRefusal::NotAllowed);
        assert_refused(&[], "ann", ListAction::Reopen, ListRefusal::NotClosed);
        let closed = [("ann", ListAction::Close)];
        assert_refused(&closed, "bob", ListAction::Reopen, ListRefusal::NotAllowed);
    }

    /// The reducer orders operations itself: a caller may pass them as they came.
    #[test]
    fn operations_apply_in_halos_order_and_only_once() {
        let op = |event: &str, timestamp, op_id: &str, action| Operation {
            event_id: event.into(),
            sender: person("ann"),
            timestamp,
            op_id: op_id.into(),
            counts: true,
            action,
        };
        let root = ListRoot::new("Trip".into(), ListMode::Todo, vec![new_item("milk")]).unwrap();
        let ops = vec![
            op("$3", 3, "b", Some(edit("milk", "Last"))),
            op("$1", 1, "a", Some(edit("milk", "First"))),
            op("$4", 4, "a", Some(edit("milk", "Repeated"))),
            op("$2", 2, "c", None),
            op("$5", 5, "c", Some(edit("milk", "Used up"))),
        ];
        let state = reduce_list(root, person("ann"), ops);
        assert_eq!(state.items()[0].text, "Last");
    }
}
