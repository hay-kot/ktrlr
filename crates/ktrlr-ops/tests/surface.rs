//! The surface a daemon advertises comes from the catalog, so the hub's check sees every op and input field.

use ktrlr_ops::Catalog;

#[test]
fn the_surface_lists_every_op_with_its_nested_input_fields() {
    let catalog = Catalog::all();
    let surface = catalog.surface();
    assert_eq!(surface.ops.len(), catalog.iter().count(), "one entry per op");
    let open = &surface.ops["session.open"];
    for field in ["session", "terminal", "argv", "resume", "size", "size.cols", "size.rows"] {
        assert!(open.iter().any(|f| f == field), "session.open takes {field}: {open:?}");
    }
    assert!(surface.has_capability("sessions"));
    assert_eq!(surface.hash(), Catalog::all().surface().hash(), "the hash is stable");
}
