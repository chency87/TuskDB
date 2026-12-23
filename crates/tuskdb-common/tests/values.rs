use tuskdb_common::blocks::{InvalidMap, slices};
use tuskdb_common::model::{BlockId, BlockRange, Name, TenantId};
use uuid::Uuid;

#[test]
fn names_preserve_spelling() {
    assert!(Name::new("").is_err());
    assert!(Name::new("a\0b").is_err());
    assert!(Name::new("a".repeat(Name::MAX)).is_ok());
    // The limit counts bytes.
    assert!(Name::new("é".repeat(Name::MAX / 2 + 1)).is_err());
    assert_eq!(Name::new(" A ").unwrap().as_str(), " A ");
    assert_ne!(Name::new("é"), Name::new("e\u{301}"));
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

#[test]
fn symmetric_keys_and_session_credentials_are_unambiguous() {
    use tuskdb_common::model::{
        Caller, ConflictKey, CredentialId, EntryId, Principal, PrincipalId, PrincipalKind,
        RelationType, Scopes,
    };
    let alice = Caller {
        tenant: TenantId(Uuid::from_u128(1)),
        credential: CredentialId(Uuid::from_u128(2)),
        principal: Principal {
            id: PrincipalId(Uuid::from_u128(3)),
            kind: PrincipalKind::Account,
            scopes: Scopes::default(),
        },
    };
    let other = Caller {
        credential: CredentialId(Uuid::from_u128(4)),
        ..alice.clone()
    };
    assert_ne!(alice, other);
    let a = EntryId(Uuid::from_u128(5));
    let b = EntryId(Uuid::from_u128(6));
    let ends = |from, to, symmetric| {
        ConflictKey::relation_ends(
            RelationType(Name::new("works_with").unwrap()),
            from,
            to,
            symmetric,
        )
    };
    assert_eq!(ends(a, b, true), ends(b, a, true));
    assert_ne!(ends(a, b, false), ends(b, a, false));
}
