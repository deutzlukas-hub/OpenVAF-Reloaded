use hir::diagnostics::sink::Buffer;
use hir::diagnostics::ConsoleSink;
use hir::CompilationDB;
use indoc::indoc;

mod alias_metadata;
mod chained_lowering;
mod chains;
mod eval_specialization;
mod given_flags;
mod setup_folding;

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
    let cu = db.compilation_unit();
    let collected: super::ParamsetInfo = super::ParamsetInfo::collect(
        &db,
        cu,
        &modules,
        cu.paramsets(&db)[0],
        &mut ConsoleSink::new(&db),
    );
    assert_eq!(collected.paramsets, [cu.paramsets(&db)[0]]);
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].module.name(&db), "resistor");
    assert_eq!(paramsets.len(), 1);
    assert_eq!(paramsets[0].paramsets, [cu.paramsets(&db)[0]]);
    assert_eq!(crate::DeviceInfo::Paramset(&paramsets[0], &modules[0]).name(&db), "narrow");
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
fn direct_base_plans_keep_base_identity_and_original_declarations() {
    use hir::Type;

    use super::ParamsetBase;

    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            aliasparam count = steps;
            parameter integer steps = 2 from [1:8];
            localparam real scale = steps * 2;
        endmodule
        paramset model_card base;
            parameter real steps = 2.6;
            .count = steps;
        endparamset
        paramset instance_card base;
            (* type="instance" *) parameter real steps = 3.6;
            .steps = steps;
        endparamset
    "#})
    .unwrap();
    let plans = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    for (plan, source) in plans.iter().zip(db.compilation_unit().paramsets(&db)) {
        assert_eq!(plan.paramsets, [source]);
        let hidden = &plan.hidden_params;
        assert_eq!(
            hidden.iter().map(|p| p.param.name(&db)).collect::<Vec<_>>(),
            ["steps", "scale"]
        );
        assert!(hidden.iter().all(|p| p.owner == ParamsetBase::Module(plan.base_module)));
        assert_eq!(hidden[0].param.ty(&db), Type::Integer);
        assert_eq!(hidden[0].param.bounds(&db).len(), 1);
        assert!(hidden[1].param.is_local(&db));
        assert!(hidden[1].assignment.is_none());
        assert_eq!(plan.params.len(), 1);
        let public = *plan.params.keys().next().unwrap();
        assert_ne!(public, hidden[0].param);
        assert_eq!(public.ty(&db), Type::Real);
        assert_eq!(plan.assignments[0].0, hidden[0].param);
        assert_eq!(plan.assignments[0].1, hidden[0].assignment.unwrap());
    }
    // Shared source declarations do not imply shared effective assignments/phases.
    assert_eq!(plans[0].hidden_params[0].param, plans[1].hidden_params[0].param);
    assert_ne!(plans[0].hidden_params[0].assignment, plans[1].hidden_params[0].assignment);
    assert!(plans[0].hidden_params.iter().all(|p| !p.is_instance));
    assert!(plans[1].hidden_params.iter().all(|p| p.is_instance));
}

#[test]
fn binding_plans_retain_paramset_layers_without_parameters() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
        endmodule
        paramset ps base;
        endparamset
    "#})
    .unwrap();
    let plans = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let plan = &plans[0];
    assert_eq!(plan.paramsets, db.compilation_unit().paramsets(&db));
    assert_eq!(plan.base_module, db.compilation_unit().modules(&db)[0]);
    assert!(plan.hidden_params.is_empty());
    assert!(plan.params.is_empty());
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

    let mut output = Buffer::no_color();
    {
        let mut sink = ConsoleSink::buffer(&db, &mut output);
        assert!(paramsets(&db, &mut sink).is_none());
    }
    let output = String::from_utf8(output.into_inner()).unwrap();
    assert!(output.contains("chained paramset 'second'"), "{output}");
    assert!(output.contains("not yet supported for compilation"), "{output}");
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

#[test]
fn hidden_phases_follow_canonical_interface_dependencies_not_base_attributes() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            (* type="instance" *) parameter real fixed = 1;
            (* type="model" *) parameter real r = 2;
            aliasparam base_r = r;
            (* type="model" *) localparam real derived = base_r + 1;
            parameter real tail = derived * 2;
        endmodule
        paramset ps base;
            (* type="instance" *) parameter real r = 3;
            aliasparam public_r = r;
            .base_r = public_r;
        endparamset
    "#})
    .unwrap();

    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let ps = &paramsets[0];
    let hidden: Vec<_> =
        ps.hidden_params.iter().map(|p| (p.param.name(&db), p.is_instance)).collect();
    assert_eq!(
        hidden,
        [
            ("fixed".into(), false),
            ("r".into(), true),
            ("derived".into(), true),
            ("tail".into(), true)
        ]
    );
    let public_r = *ps.params.keys().next().unwrap();
    assert_ne!(ps.hidden_params[1].param, public_r);
    assert_eq!(ps.assignments[0].0, ps.hidden_params[1].param);
}

#[test]
fn setup_preserves_base_declaration_order() {
    use hir_lower::{ParamKind, PlaceKind};
    use mir_interpret::{Data, Interpreter};
    use typed_index_collections::{TiSlice, TiVec};

    // A forward alias must not move its target ahead of earlier declarations.
    // The inherited base defaults consume the effective value of seed.
    for kind in ["model", "instance"] {
        let source = indoc! {r#"
            module base;
                aliasparam early = seed;
                parameter real independent = 3;
                parameter real seed = 4;
                parameter real second = seed + 1 from [0:seed + 2];
                parameter real first = second + second;
            endmodule
            paramset ps base;
                (* type="KIND" *) parameter real scale = 5;
                .early = scale;
            endparamset
        "#}
        .replace("KIND", kind);
        let db = CompilationDB::new_virtual(&source).unwrap();
        let modules = crate::collect_modules(&db, false, &mut ConsoleSink::new(&db)).unwrap();
        let paramsets =
            super::collect_paramsets(&db, &modules, &mut ConsoleSink::new(&db)).unwrap();
        let ps = &paramsets[0];
        assert_eq!(
            ps.hidden_params.iter().map(|p| p.param.name(&db)).collect::<Vec<_>>(),
            ["independent", "seed", "second", "first"]
        );

        let mut literals = lasso::Rodeo::new();
        let compiled = crate::CompiledModule::new_from_paramset(
            &db,
            ps,
            &modules[0],
            &mut literals,
            false,
            false,
            true,
            false,
        );
        let (func, intern, other) = if kind == "model" {
            (&compiled.model_param_setup, &compiled.model_param_intern, &compiled.init.intern)
        } else {
            (&compiled.init.func, &compiled.init.intern, &compiled.model_param_intern)
        };
        let scale = *ps.params.keys().next().unwrap();
        let args: TiVec<mir::Param, Data> = intern
            .params
            .iter()
            .map(|(param, _)| match *param {
                ParamKind::Param(p) if p == scale => Data::from(7.0),
                ParamKind::ParamGiven { param } if param == scale => Data::from(true),
                // Hidden inputs must be replaced by their initialized values,
                // not read before setup. Poison them to catch an ordering bug.
                _ => Data::UNDEF,
            })
            .collect();
        // The bounds check reads the earlier hidden value in the same phase.
        // It succeeds, so the invalid-parameter callback is never called.
        let mut interpreter = Interpreter::new(func, TiSlice::from_ref(&[]), &args);
        interpreter.run();
        for (name, expected) in [("seed", 7.0), ("second", 8.0), ("first", 16.0)] {
            let hidden = ps.hidden_params.iter().find(|p| p.param.name(&db) == name).unwrap();
            let output = PlaceKind::Param(hidden.param);
            let value = interpreter.state.read::<f64>(intern.outputs[&output].unwrap_unchecked());
            assert_eq!(value, expected, "{kind} setup for {name}");
            assert!(!other.outputs.contains_key(&output));
        }
    }
}

#[test]
fn inherited_calls_keep_conservative_instance_placement() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            parameter real seed = 2;
            parameter real first = read_seed(3);
            analog function real read_seed;
                input x;
                real x;
                begin read_seed = abs(seed) + x; end
            endfunction
        endmodule
        paramset ps base;
        endparamset
    "#})
    .unwrap();

    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let hidden = &paramsets[0].hidden_params;
    assert_eq!(hidden.iter().map(|p| p.param.name(&db)).collect::<Vec<_>>(), ["seed", "first"]);
    // Preserve the existing conservative placement fallback for calls.
    assert!(hidden[1].is_instance);
}

#[test]
fn bounds_are_not_value_dependencies() {
    let db = CompilationDB::new_virtual(indoc! {r#"
        module base;
            parameter real limit = 10;
            parameter real r = 2 from (0:limit) exclude r;
        endmodule
        paramset ps base;
            (* type="instance" *) parameter real width = 10;
            .limit = width;
        endparamset
    "#})
    .unwrap();

    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let hidden = &paramsets[0].hidden_params;
    assert_eq!(hidden.iter().map(|p| p.param.name(&db)).collect::<Vec<_>>(), ["limit", "r"]);
    assert!(hidden[0].is_instance);
    assert!(!hidden[1].is_instance);
}
