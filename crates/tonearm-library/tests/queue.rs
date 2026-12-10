//! Saved play queues: round trip, shuffle order, active flag, retention.

use serde_json::json;
use tonearm_library::{Database, StoredQueue};

fn q(n: usize, play_order: Option<Vec<u32>>) -> StoredQueue {
    StoredQueue {
        id: None,
        name: format!("q{n}"),
        state: json!({"current": 1, "position_ms": 1234}),
        items: (0..n)
            .map(|i| json!({"uid": format!("u{i}"), "title": format!("T{i}")}))
            .collect(),
        play_order,
    }
}

#[test]
fn round_trip_with_and_without_shuffle() {
    let db = Database::open_in_memory().unwrap();
    assert!(db.active_queue().unwrap().is_none());

    let plain = q(3, None);
    let id = db.save_queue(&plain, 10).unwrap();
    let back = db.active_queue().unwrap().unwrap();
    assert_eq!(
        back,
        StoredQueue {
            id: Some(id),
            ..plain
        }
    );

    let shuffled = StoredQueue {
        id: Some(id),
        ..q(4, Some(vec![2, 0, 3, 1]))
    };
    assert_eq!(db.save_queue(&shuffled, 20).unwrap(), id);
    assert_eq!(db.load_queue(id).unwrap(), shuffled);

    db.save_queue_state(id, &json!({"current": 3}), 30).unwrap();
    assert_eq!(db.load_queue(id).unwrap().state, json!({"current": 3}));
}

#[test]
fn rejects_an_invalid_play_order() {
    let db = Database::open_in_memory().unwrap();
    assert!(db.save_queue(&q(3, Some(vec![0, 0, 1])), 1).is_err());
    assert!(db.save_queue(&q(3, Some(vec![0, 1])), 1).is_err());
    assert!(db.save_queue(&q(2, Some(vec![0, 5])), 1).is_err());
}

#[test]
fn one_active_queue_and_retention() {
    let db = Database::open_in_memory().unwrap();
    let ids: Vec<i64> = (0..5)
        .map(|i| db.save_queue(&q(i + 1, None), i as i64).unwrap())
        .collect();
    let list = db.queues().unwrap();
    assert_eq!(list.len(), 5);
    assert_eq!(list.iter().filter(|s| s.active).count(), 1);
    assert_eq!(list[0].id, ids[4]);
    assert_eq!(list[0].items, 5);

    // Re-activating an old queue keeps it through pruning.
    db.activate_queue(ids[0], 100).unwrap();
    db.save_queue_state(ids[4], &json!({}), 99).unwrap();
    assert_eq!(db.prune_queues(2).unwrap(), 3);
    let left: Vec<i64> = db.queues().unwrap().iter().map(|s| s.id).collect();
    assert_eq!(left, vec![ids[0], ids[4]]);
    assert_eq!(db.active_queue().unwrap().unwrap().id, Some(ids[0]));

    assert!(db.delete_queue(ids[4]).unwrap());
    assert!(db.load_queue(ids[4]).is_err());
}
