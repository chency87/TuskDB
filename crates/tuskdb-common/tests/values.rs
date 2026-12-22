use tuskdb_common::blocks::{InvalidMap, slices};
use tuskdb_common::model::{BlockId, BlockRange, Name, Seq, Snapshot, TenantId};
use uuid::Uuid;

#[test]
fn names_preserve_spelling() {
    assert!(Name::new("").is_err());
    assert!(Name::new("a\0b").is_err());
    assert_eq!(Name::new(" A ").unwrap().as_str(), " A ");
    assert_ne!(Name::new("é"), Name::new("e\u{301}"));
}

#[test]
fn snapshot_sees_base_and_own_commits_only() {
    let snap = Snapshot {
        tenant: TenantId(Uuid::nil()),
        base: Seq(43),
        own: vec![Seq(45), Seq(47)],
    };
    assert!(!snap.sees_version(Seq(40), Some(Seq(43))));
    assert!(snap.sees_version(Seq(43), Some(Seq(44))));
    assert!(!snap.sees_version(Seq(44), None));
    assert!(!snap.sees_version(Seq(43), Some(Seq(45))));
    assert!(snap.sees_version(Seq(45), Some(Seq(46))));
    assert!(!snap.sees_version(Seq(45), Some(Seq(47))));
    assert!(snap.sees_version(Seq(47), None));
}

fn block(id: &str, start: u64, end: u64) -> BlockRange {
    BlockRange {
        id: BlockId(Name::new(id).unwrap()),
        start,
        end,
    }
}

#[test]
fn ranges_use_original_utf8_offsets() {
    let body = "Café\n\nPilot lines start in 2027.".as_bytes();
    let map = [block("title", 0, 5), block("b8", 7, 33)];
    assert_eq!(
        slices(body, &map).unwrap(),
        ["Café", "Pilot lines start in 2027."]
    );
    let adjacent = [block("a", 0, 3), block("A", 3, 7)];
    assert_eq!(slices(body, &adjacent).unwrap(), ["Caf", "é\n\n"]);
    for (start, end) in [(0, 4), (4, 5), (3, 3), (3, 2), (0, 34), (0, u64::MAX)] {
        assert_eq!(
            slices(body, &[block("x", start, end)]),
            Err(InvalidMap::InvalidRange(0))
        );
    }
}

#[test]
fn validate_the_entire_map_and_body() {
    assert!(slices(&[0xff], &[]).unwrap().is_empty());
    assert_eq!(
        slices(&[b'a', 0xff], &[block("a", 0, 1)]),
        Err(InvalidMap::NotUtf8)
    );
    let first = block("a", 1, 3);
    for next in [block("b", 0, 1), block("b", 2, 4)] {
        assert_eq!(
            slices(b"abcd", &[first.clone(), next]),
            Err(InvalidMap::OutOfOrderOrOverlapping(1))
        );
    }
    assert_eq!(
        slices(b"abcd", &[first, block("a", 3, 4)]),
        Err(InvalidMap::DuplicateId(1))
    );
}
