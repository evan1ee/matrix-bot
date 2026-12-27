use std::sync::Arc;

use chrono::{Days, Utc};
use chrono_tz::Tz;

use super::*;
use crate::application::briefing::BriefingPayload;
use crate::application::shared_objects::test_support::{
    assigned_list, readable, services_with, FakeRooms,
};
use crate::application::AppServices;
use crate::domain::settings::UserSettings;
use crate::domain::shared_objects::{ObjectKind, SharedObject};

const HOME: &str = "!dm:x";
const FLAT: &str = "!flat:x";
/// The first zone to reach a day. The last one is 25 hours behind, so the two
/// never have the same date.
const EARLIEST: Tz = chrono_tz::Pacific::Kiritimati;
const LATEST: Tz = chrono_tz::Pacific::Pago_Pago;

struct Fixture {
    rooms: Arc<FakeRooms>,
    services: AppServices,
    ann: AccountId,
}

async fn fixture() -> Fixture {
    let pool = crate::db::pool::test_pool().await;
    let rooms = Arc::new(FakeRooms::default());
    rooms.room(HOME, &["@ann:x"]);
    rooms.room(FLAT, &["@ann:x", "@bob:x"]);
    let (services, ids) = services_with(&pool, &rooms, &["ann"]).await;
    let ann = ids[0];
    Fixture {
        rooms,
        services,
        ann,
    }
}

fn day_in(zone: Tz, offset: i64) -> String {
    let today = Utc::now().with_timezone(&zone).date_naive();
    let day = if offset < 0 {
        today - Days::new(offset.unsigned_abs())
    } else {
        today + Days::new(offset.unsigned_abs())
    };
    day.format("%Y-%m-%d").to_string()
}

impl Fixture {
    fn share(&self, title: &str, items: &[(&str, &str, Option<&str>)]) -> String {
        let reading = readable(assigned_list(title, items), true);
        self.rooms.share(FLAT, ObjectKind::List, reading)
    }

    async fn briefing(&self, audience: Audience, zone: Tz) -> BriefingPayload {
        let settings = UserSettings {
            timezone: zone.name().to_owned(),
            ..UserSettings::default()
        };
        let briefing = &self.services.briefing;
        let payload = briefing.generate_briefing(&self.ann, &settings, &audience);
        payload.await.unwrap()
    }
}

fn room(id: &str) -> Audience {
    Audience::MatrixRoom(id.into())
}

const TITLE: &str = "Shared lists";

#[tokio::test]
async fn only_what_is_the_owners_and_due_is_named() {
    let f = fixture().await;
    let (past, today) = (day_in(LATEST, -3), day_in(LATEST, 0));
    let later = day_in(LATEST, 5);
    f.share(
        "Flat <1>",
        &[
            ("Rent & heating", "@ann:x", Some(&today)),
            ("Bins", "@ann:x", Some(&past)),
            ("Paint", "@ann:x", Some(&later)),
            ("Shelf", "@ann:x", None),
            ("Windows", "@bob:x", Some(&today)),
        ],
    );
    let SharedObject::List(old) = assigned_list("Old", &[("Tent", "@ann:x", Some(&past))]) else {
        panic!("not a list");
    };
    let old = readable(SharedObject::List(old.closed()), true);
    f.rooms.share(FLAT, ObjectKind::List, old);

    let briefing = f.briefing(Audience::Private, LATEST).await;
    let (html, plain) = (&briefing.html_content, &briefing.plain_text);
    assert!(
        html.contains("• Rent &amp; heating · Flat &lt;1&gt; "),
        "{html}"
    );
    let bins = format!("• Bins · Flat <1> (已逾期 {past})\n• Rent & heating");
    assert!(plain.contains(&bins), "{plain}");
    assert!(plain.contains("另有 2 项"), "{plain}");
    for hidden in ["Paint", "Shelf", "Windows", "Tent", "could not be read"] {
        assert!(!plain.contains(hidden), "{hidden} in {plain}");
    }
    // Neither what is read aloud nor what is stored knows about them.
    let script = briefing.audio_script.unwrap_or_default();
    let summary = serde_json::to_string(&briefing.summary).unwrap();
    for text in ["Rent", "Bins"] {
        assert!(!script.contains(text) && !summary.contains(text));
    }
}

#[tokio::test]
async fn only_a_private_briefing_has_the_section() {
    let f = fixture().await;
    f.share("Flat", &[("Bins", "@ann:x", Some("2026-01-01"))]);
    for (audience, shown) in [
        (Audience::Private, true),
        (room(HOME), true),
        (room(FLAT), false),
        (room("!unknown:x"), false),
        (Audience::Nobody, false),
    ] {
        let briefing = f.briefing(audience.clone(), LATEST).await;
        assert_eq!(briefing.plain_text.contains("Bins"), shown, "{audience:?}");
        assert_eq!(briefing.html_content.contains(TITLE), shown);
    }
}

#[tokio::test]
async fn today_is_the_owners_today() {
    let f = fixture().await;
    f.share("Flat", &[("Bins", "@ann:x", Some(&day_in(EARLIEST, 0)))]);
    let early = f.briefing(Audience::Private, EARLIEST).await.plain_text;
    assert!(early.contains("• Bins · Flat (今日截止)"), "{early}");
    let late = f.briefing(Audience::Private, LATEST).await.plain_text;
    assert!(
        !late.contains("Bins") && late.contains("另有 1 项"),
        "{late}"
    );
}

#[tokio::test]
async fn nothing_assigned_and_nothing_readable_leave_no_trace() {
    let f = fixture().await;
    let empty = f.briefing(Audience::Private, LATEST).await;
    assert!(!empty.html_content.contains(TITLE));

    let f = fixture().await;
    let flat = f.share("Flat", &[("Bins", "@ann:x", Some("2026-01-01"))]);
    let broken = f.share("Broken", &[("Fix", "@ann:x", Some("2026-01-01"))]);
    f.rooms.make_failing(&broken);
    let partly = f.briefing(Audience::Private, LATEST).await.plain_text;
    assert!(partly.contains("Bins") && partly.contains("could not be read"));
    f.rooms.make_failing(&flat);
    let none = f.briefing(Audience::Private, LATEST).await;
    assert!(!none.html_content.contains(TITLE));
}

#[tokio::test]
async fn without_matrix_there_is_still_a_briefing() {
    let f = fixture().await;
    let services = AppServices::new(&f.services.briefing.pool);
    for audience in [Audience::Private, room(HOME)] {
        let settings = UserSettings::default();
        let briefing = &services.briefing;
        let payload = briefing
            .generate_briefing(&f.ann, &settings, &audience)
            .await;
        let payload = payload.unwrap();
        assert!(payload.plain_text.contains("Morning Briefing"));
        assert!(payload.plain_text.contains('✨'));
        assert!(!payload.plain_text.contains(TITLE));
    }
}

#[test]
fn a_long_section_is_cut_and_counted() {
    let item = |n: usize| crate::application::shared_objects::DueItem {
        text: format!("Item\n{n}"),
        list: "Flat".into(),
        due: "2026-01-01".into(),
        overdue: true,
    };
    let assigned = Assigned {
        due: (1..=8).map(item).collect(),
        others: 0,
        complete: true,
    };
    let (mut html, mut plain) = (String::new(), String::new());
    append(&mut html, &mut plain, &assigned);
    assert!(plain.contains("• Item 6 · Flat") && !plain.contains("Item 7"));
    assert!(plain.contains("还有 2 项到期") && html.contains("还有 2 项到期"));
}
