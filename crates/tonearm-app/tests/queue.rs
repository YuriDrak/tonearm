//! Play-queue model: insertion points, shuffle restore, removal of the current
//! item, moves, repeat navigation and persistence round trips.

use rand::SeedableRng;
use rand::rngs::StdRng;
use tonearm_app::queue::Removed;
use tonearm_app::{InsertAt, NamedPosition, PlayQueue, Repeat};
use tonearm_remote::model::{ItemMeta, MediaHint, MediaRef, NewItem, Origin, QueueOp, SourceRef};

fn item(n: u32) -> NewItem {
    NewItem {
        media: MediaRef {
            source: SourceRef {
                kind: "local".into(),
                server: "00".into(),
            },
            id: format!("t{n}"),
            hint: MediaHint::default(),
        },
        meta: ItemMeta {
            title: format!("T{n}"),
            ..Default::default()
        },
        origin: Origin::User,
    }
}

fn items(r: std::ops::Range<u32>) -> Vec<NewItem> {
    r.map(item).collect()
}

fn titles(q: &PlayQueue) -> Vec<String> {
    q.play_items().map(|i| i.meta.title.clone()).collect()
}

fn current_title(q: &PlayQueue) -> String {
    q.current_item().unwrap().meta.title.clone()
}

fn rng() -> StdRng {
    StdRng::seed_from_u64(7)
}

#[test]
fn replace_and_insert_points() {
    let mut q = PlayQueue::new("u");
    assert_eq!(
        q.replace(items(0..4), 1, false, &mut rng()),
        vec![QueueOp::Reset]
    );
    assert_eq!(current_title(&q), "T1");

    let (minted, ops) = q.insert(InsertAt::Named(NamedPosition::Next), items(10..12));
    assert_eq!(minted.len(), 2);
    assert!(matches!(&ops[0], QueueOp::Insert { at: 2, .. }));
    let (_, ops) = q.insert(InsertAt::Named(NamedPosition::End), items(20..21));
    assert!(matches!(&ops[0], QueueOp::Insert { at: 6, .. }));
    let (_, ops) = q.insert(InsertAt::Index(0), items(30..31));
    assert!(matches!(&ops[0], QueueOp::Insert { at: 0, .. }));
    assert_eq!(
        titles(&q),
        ["T30", "T0", "T1", "T10", "T11", "T2", "T3", "T20"]
    );
    assert_eq!(
        current_title(&q),
        "T1",
        "inserting before the current item keeps it current"
    );

    // uids are unique and stable.
    let mut uids: Vec<_> = q.play_items().map(|i| i.uid.clone()).collect();
    uids.sort();
    uids.dedup();
    assert_eq!(uids.len(), 8);

    // Inserting into an empty queue makes the first item current.
    let mut e = PlayQueue::new("u");
    e.insert(InsertAt::Named(NamedPosition::End), items(0..2));
    assert_eq!(e.current(), Some(0));
}

#[test]
fn shuffle_keeps_current_first_and_restores_the_original_order() {
    let mut q = PlayQueue::new("u");
    q.replace(items(0..10), 4, false, &mut rng());
    let original = titles(&q);
    assert_eq!(q.set_shuffle(true, &mut rng()), vec![QueueOp::Reset]);
    assert!(q.shuffled());
    assert_eq!(q.current(), Some(0));
    assert_eq!(current_title(&q), "T4");
    let shuffled = titles(&q);
    assert_ne!(shuffled, original);
    let mut sorted = shuffled.clone();
    sorted.sort();
    let mut orig_sorted = original.clone();
    orig_sorted.sort();
    assert_eq!(sorted, orig_sorted, "a permutation");

    // Advance, then "play next" while shuffled.
    q.set_current(3);
    let cur = current_title(&q);
    q.insert(InsertAt::Named(NamedPosition::Next), items(50..51));
    assert_eq!(q.at(4).unwrap().meta.title, "T50");
    assert_eq!(current_title(&q), cur);

    // Turning shuffle off: original order, with the inserted item right after
    // the current item's original position, and the same current item.
    q.set_shuffle(false, &mut rng());
    assert_eq!(current_title(&q), cur);
    let t = titles(&q);
    let ci = t.iter().position(|x| *x == cur).unwrap();
    assert_eq!(t[ci + 1], "T50");
    let without: Vec<_> = t.iter().filter(|x| *x != "T50").cloned().collect();
    assert_eq!(without, original);
}

#[test]
fn replace_with_shuffle_starts_with_the_chosen_item() {
    let mut q = PlayQueue::new("u");
    q.replace(items(0..20), 13, true, &mut rng());
    assert_eq!(q.current(), Some(0));
    assert_eq!(current_title(&q), "T13");
    assert_eq!(q.original_items()[13].meta.title, "T13");
}

#[test]
fn removing_items() {
    let mut q = PlayQueue::new("u");
    q.replace(items(0..5), 2, false, &mut rng());
    let uid = |q: &PlayQueue, k: usize| q.at(k).unwrap().uid.clone();

    let (_, r) = q.remove(&[uid(&q, 0)]);
    assert_eq!(r, Removed::Other);
    assert_eq!(current_title(&q), "T2");

    let (_, r) = q.remove(&[uid(&q, 1)]);
    assert_eq!(r, Removed::CurrentReplaced);
    assert_eq!(current_title(&q), "T3");

    let (ops, r) = q.remove(&["nope".into()]);
    assert!(ops.is_empty());
    assert_eq!(r, Removed::Nothing);

    q.set_current(2);
    let (_, r) = q.remove(&[uid(&q, 2)]);
    assert_eq!(r, Removed::CurrentEnded);
    assert_eq!(titles(&q), ["T1", "T3"]);

    let all: Vec<String> = q.play_items().map(|i| i.uid.clone()).collect();
    q.remove(&all);
    assert!(q.is_empty());
    assert_eq!(q.current(), None);

    // While shuffled, the order stays a valid permutation.
    q.replace(items(0..8), 0, true, &mut rng());
    let cur = current_title(&q);
    let victims = vec![uid(&q, 2), uid(&q, 5)];
    q.remove(&victims);
    assert_eq!(q.len(), 6);
    assert_eq!(current_title(&q), cur);
    assert_eq!(q.play_items().count(), 6);
    q.set_shuffle(false, &mut rng());
    assert_eq!(q.len(), 6);
}

#[test]
fn moving_items_tracks_the_current_one() {
    let mut q = PlayQueue::new("u");
    q.replace(items(0..4), 1, false, &mut rng());
    let u3 = q.at(3).unwrap().uid.clone();
    assert_eq!(q.move_item(&u3, 0), vec![QueueOp::Move { uid: u3, to: 0 }]);
    assert_eq!(titles(&q), ["T3", "T0", "T1", "T2"]);
    assert_eq!(current_title(&q), "T1");
    assert!(q.move_item("missing", 0).is_empty());
}

#[test]
fn repeat_modes() {
    let mut q = PlayQueue::new("u");
    q.replace(items(0..3), 2, false, &mut rng());
    assert_eq!(q.next_index(true), None);
    assert_eq!(q.previous_index(), Some(1));
    q.set_repeat(Repeat::All);
    assert_eq!(q.next_index(true), Some(0));
    q.set_repeat(Repeat::One);
    assert_eq!(
        q.next_index(true),
        Some(2),
        "auto advance repeats the track"
    );
    assert_eq!(q.next_index(false), Some(0), "manual next moves on");
    q.set_current(0);
    q.set_repeat(Repeat::Off);
    assert_eq!(q.previous_index(), Some(0));
}

#[test]
fn stored_round_trip() {
    let mut q = PlayQueue::new("u");
    q.replace(items(0..6), 3, true, &mut rng());
    q.set_current(2);
    q.set_repeat(Repeat::All);
    let stored = q.to_stored(Some(9), 12_345);
    let (back, pos) = PlayQueue::from_stored("u", &stored);
    assert_eq!(pos, 12_345);
    assert_eq!(titles(&back), titles(&q));
    assert_eq!(back.current(), Some(2));
    assert_eq!(back.repeat(), Repeat::All);
    assert!(back.shuffled());
    let mut back = back;
    back.set_shuffle(false, &mut rng());
    q.set_shuffle(false, &mut rng());
    assert_eq!(titles(&back), titles(&q));

    // New uids never collide with restored ones.
    let (minted, _) = back.insert(InsertAt::Named(NamedPosition::End), items(9..10));
    assert!(back.play_items().filter(|i| i.uid == minted[0].uid).count() == 1);

    // A corrupt item is dropped; the order stays consistent.
    let mut bad = q.to_stored(None, 0);
    bad.items[1] = serde_json::json!({"garbage": true});
    let (dropped, _) = PlayQueue::from_stored("u", &bad);
    assert_eq!(dropped.len(), 5);
}
