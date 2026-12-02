use hir::diagnostics::ConsoleSink;
use hir::CompilationDB;
use indoc::indoc;

#[test]
fn forward_aliases_keep_declared_parameter_metadata() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            parameter real r = 1;
        endmodule
        paramset ps base;
            aliasparam w = width;
            aliasparam size = w;
            (* units="m", desc="device width", group="geometry", type="instance" *)
            parameter real width = 2;
            parameter real scale = 3;
            .r = size * scale;
        endparamset
    "#})
    .unwrap();

    let paramsets = super::paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let params = &paramsets[0].params;
    assert_eq!(params.keys().map(|param| param.name(&db)).collect::<Vec<_>>(), ["width", "scale"]);
    let info = params.values().next().unwrap();
    assert_eq!(&*info.name, "width");
    assert_eq!(info.alias.iter().map(|alias| &**alias).collect::<Vec<_>>(), ["w", "size"]);
    assert_eq!(info.unit, "m");
    assert_eq!(info.description, "device width");
    assert_eq!(info.group, "geometry");
    assert!(info.is_instance);
}

#[test]
fn aliases_to_base_parameters_do_not_publish_hidden_bindings() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            parameter real r = 1;
        endmodule
        paramset ps base;
            parameter real r = 2;
            aliasparam inherited_r = base.r;
            aliasparam public_r = r;
            .r = public_r;
        endparamset
    "#})
    .unwrap();

    let paramsets = super::paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let ps = &paramsets[0];
    assert_eq!(ps.params.len(), 1);
    let (&public_r, info) = ps.params.first().unwrap();
    assert_eq!(public_r.name(&db), "r");
    assert_eq!(info.alias.iter().map(|alias| &**alias).collect::<Vec<_>>(), ["public_r"]);
    assert!(!ps.params.contains_key(&ps.hidden_params[0].param));
}
