use hir::diagnostics::ConsoleSink;
use hir::CompilationDB;
use indoc::indoc;

#[test]
fn collects_paramsets_without_changing_module_collection() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module resistor;
            parameter real r = 1;
        endmodule
        paramset narrow resistor;
            parameter real width = 2;
            .r = width * 100;
        endparamset
    "#})
    .unwrap();

    let modules = crate::collect_modules(&db, false, &mut ConsoleSink::new(&db)).unwrap();
    let paramsets = super::collect_paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].module.name(&db), "resistor");
    assert_eq!(paramsets.len(), 1);
    assert_eq!(paramsets[0].paramset.name(&db), "narrow");
    assert_eq!(paramsets[0].base_module.name(&db), "resistor");
}

#[test]
fn rejects_paramsets_without_a_direct_module_base() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module resistor;
        endmodule
        paramset first resistor;
            parameter real r = 1;
        endparamset
        paramset second first;
            parameter real width = 2;
        endparamset
    "#})
    .unwrap();

    assert!(super::collect_paramsets(&db, &mut ConsoleSink::new(&db)).is_none());
}
