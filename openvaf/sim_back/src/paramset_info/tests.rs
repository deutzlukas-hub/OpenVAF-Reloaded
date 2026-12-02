use hir::diagnostics::sink::Buffer;
use hir::diagnostics::ConsoleSink;
use hir::CompilationDB;
use indoc::indoc;

mod alias_metadata;

fn paramsets(db: &CompilationDB, sink: &mut ConsoleSink) -> Option<Vec<super::ParamsetInfo>> {
    let modules = crate::collect_modules(db, false, sink)?;
    super::collect_paramsets(db, &modules, sink)
}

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
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].module.name(&db), "resistor");
    assert_eq!(paramsets.len(), 1);
    assert_eq!(paramsets[0].paramset.name(&db), "narrow");
    assert_eq!(paramsets[0].base_module.name(&db), "resistor");
    assert_eq!(
        paramsets[0].params.keys().map(|param| param.name(&db)).collect::<Vec<_>>(),
        ["width"]
    );
    assert_eq!(paramsets[0].assignments.len(), 1);
    assert_eq!(paramsets[0].assignments[0].0.name(&db), "r");
    assert_eq!(paramsets[0].assignments[0].1.target_name(&db), "r");
}

#[test]
fn paramset_parameters_keep_module_style_metadata() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            parameter real r = 1;
        endmodule
        paramset ps base;
            (* units="m", desc="device width", group="geometry", type="instance" *)
            parameter real width = 2;
            aliasparam w = width;
            parameter real scale = 3;
            .r = width * scale;
        endparamset
    "#})
    .unwrap();

    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let params: Vec<_> =
        paramsets[0].params.iter().map(|(param, info)| (param.name(&db), info.clone())).collect();
    assert_eq!(params.len(), 2);
    assert_eq!(params[0].0, "width");
    assert_eq!(&*params[0].1.name, "width");
    assert_eq!(params[0].1.alias.iter().map(|alias| &**alias).collect::<Vec<_>>(), ["w"]);
    assert_eq!(params[0].1.unit, "m");
    assert_eq!(params[0].1.description, "device width");
    assert_eq!(params[0].1.group, "geometry");
    assert!(params[0].1.is_instance);
    assert_eq!(params[1].0, "scale");
    assert!(!params[1].1.is_instance);
}

#[test]
fn hides_every_base_module_parameter() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            parameter real r = 1;
            parameter real q = 4;
            localparam real f = 2;
        endmodule
        paramset ps base;
            parameter real width = 2;
            .r = width * 100;
        endparamset
    "#})
    .unwrap();

    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let hidden: Vec<_> =
        paramsets[0].hidden_params.iter().map(|hidden| hidden.param.name(&db)).collect();
    // Every base-module parameter is hidden, in declaration order.
    assert_eq!(hidden, ["r", "q", "f"]);

    // The dot-assignment is carried along with the parameter it overrides.
    let r = &paramsets[0].hidden_params[0];
    assert_eq!(r.param.name(&db), "r");
    assert_eq!(r.assignment.unwrap().target_name(&db), "r");

    // Parameters without an assignment keep their base default.
    assert!(paramsets[0].hidden_params[1].assignment.is_none());
    assert!(paramsets[0].hidden_params[2].assignment.is_none());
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

    assert!(paramsets(&db, &mut ConsoleSink::new(&db)).is_none());
}

#[test]
fn accepts_assignments_to_base_parameters_and_their_aliases() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            parameter real r = 1;
            aliasparam resistance = r;
        endmodule
        paramset ps base;
            .resistance = 2;
        endparamset
    "#})
    .unwrap();

    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    assert_eq!(paramsets[0].assignments.len(), 1);
    assert_eq!(paramsets[0].assignments[0].0.name(&db), "r");
    assert_eq!(paramsets[0].assignments[0].1.target_name(&db), "resistance");
}

#[test]
fn rejects_assignments_to_the_same_parameter_through_an_alias() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            parameter real r = 1;
            aliasparam resistance = r;
        endmodule
        paramset ps base;
            .r = 2;
            .resistance = 3;
        endparamset
    "#})
    .unwrap();
    let mut output = Buffer::no_color();
    {
        let mut sink = ConsoleSink::buffer(&db, &mut output);
        assert!(paramsets(&db, &mut sink).is_none());
    }
    let output = String::from_utf8(output.into_inner()).unwrap();
    assert!(output.contains("paramset 'ps'"), "{output}");
    assert!(output.contains("r"), "{output}");
    assert!(output.contains("assigned more than once"), "{output}");
}

#[test]
fn rejects_output_variable_assignments_during_backend_collection() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            (* desc="observable" *) real result;
        endmodule
        paramset ps base;
            .result = 2;
        endparamset
    "#})
    .unwrap();
    let mut output = Buffer::no_color();
    {
        let mut sink = ConsoleSink::buffer(&db, &mut output);
        assert!(paramsets(&db, &mut sink).is_none());
    }
    let output = String::from_utf8(output.into_inner()).unwrap();
    assert!(output.contains("paramset 'ps'"), "{output}");
    assert!(output.contains("result"), "{output}");
    assert!(output.contains("not yet supported"), "{output}");
}

#[test]
fn rejects_system_parameter_assignments_during_backend_collection() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
        endmodule
        paramset ps base;
            .$mfactor = 2;
        endparamset
    "#})
    .unwrap();
    let mut output = Buffer::no_color();
    {
        let mut sink = ConsoleSink::buffer(&db, &mut output);
        assert!(paramsets(&db, &mut sink).is_none());
    }
    let output = String::from_utf8(output.into_inner()).unwrap();
    assert!(output.contains("paramset 'ps'"), "{output}");
    assert!(output.contains("$mfactor"), "{output}");
    assert!(output.contains("not yet supported"), "{output}");
}
