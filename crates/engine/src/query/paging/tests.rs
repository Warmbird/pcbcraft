use super::*;

/// Decode a typed synthetic core row's public sort order.
fn key(row: &Key) -> Key {
    *row
}

/// This is intentionally not a native board: synthetic core rows exercise the public page cap
/// without increasing any authored object limit. UUIDs repeat across kinds, never within one.
#[test]
fn twenty_five_thousand_rows_split_into_three_exact_pages() {
    let expected: Vec<_> = (0..5).flat_map(|kind| (0..5_000).map(move |id| (kind, Uuid::from_u128(id)))).collect();
    let unsorted = (0..5_000).rev().flat_map(|id| (0..5).rev().map(move |kind| (kind, Uuid::from_u128(id)))).collect();
    let set = Pages::new("true", 17, unsorted, key);
    let a = set.page(MAX_PAGE_SIZE, None, true).unwrap();
    let b = set.page(MAX_PAGE_SIZE, a.next.as_ref(), true).unwrap();
    let c = set.page(MAX_PAGE_SIZE, b.next.as_ref(), true).unwrap();
    assert_eq!([a.rows.len(), b.rows.len(), c.rows.len()], [10_000, 10_000, 5_000]);
    assert_eq!([a.total_count, b.total_count, c.total_count], [25_000; 3]);
    assert!(c.next.is_none());
    assert_eq!(set.rows(), expected.as_slice());
    assert_eq!([a.rows, b.rows, c.rows].concat(), expected);
    assert_eq!(set.page(1, a.next.as_ref(), true).unwrap().rows, &expected[10_000..10_001]);
    assert_eq!(set.page(MAX_PAGE_SIZE, a.next.as_ref(), false).unwrap_err(), Error::StaleRevision);
}

/// Validate inclusive sizes, empty results and rejection after the cursor's source is dropped.
#[test]
fn bounds_and_cursor_ownership_do_not_return_partial_pages() {
    let rows = vec![(0, Uuid::from_u128(1)), (0, Uuid::from_u128(2))];
    let first_set = Pages::new("true", 1, rows.clone(), key);
    for size in [0, MAX_PAGE_SIZE + 1, usize::MAX] {
        assert_eq!(first_set.page(size, None, true).unwrap_err(), Error::InvalidSize);
    }
    assert_eq!(first_set.page(MAX_PAGE_SIZE, None, true).unwrap().rows, rows.as_slice());
    let continuation = first_set.page(1, None, true).unwrap().next.unwrap();
    drop(first_set);
    let next_set = Pages::new("true", 1, rows, key);
    assert_eq!(next_set.page(1, Some(&continuation), true).unwrap_err(), Error::ForeignCursor);
    let empty = Pages::new("false", 1, vec![], key);
    let page = empty.page(1, None, true).unwrap();
    assert_eq!(page.total_count, 0);
    assert!(page.rows.is_empty());
    assert!(page.next.is_none());
}
