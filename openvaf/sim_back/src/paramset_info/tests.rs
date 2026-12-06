use hir::diagnostics::sink::Buffer;
use hir::diagnostics::ConsoleSink;
use hir::{CompilationDB, ParamsetBase};
use indoc::indoc;

mod chained_lowering;
mod eval_specialization;
mod given_flags;
mod setup_folding;

/// Public collection, which rejects paramsets that are not ready for compilation.
fn paramsets(db: &CompilationDB, sink: &mut ConsoleSink) -> Option<Vec<super::ParamsetInfo>> {
    let modules = crate::collect_modules(db, false, sink)?;
    super::collect_paramsets(db, &modules, sink)
}

/// Collects the binding plan of every paramset, including the chained ones that
/// the public guard rejects, after successful frontend validation.
fn plans(db: &CompilationDB, sink: &mut ConsoleSink) -> Option<Vec<super::ParamsetInfo>> {
    let modules = crate::collect_modules(db, false, sink)?;
    let cu = db.compilation_unit();
    cu.diagnostics(db, sink);
    if sink.summary(&cu.name(db)) {
        return None;
    }
    let plans = cu
        .paramsets(db)
        .into_iter()
        .map(|paramset| super::ParamsetInfo::collect(db, cu, &modules, paramset, sink))
        .collect();
    (!sink.summary(&cu.name(db))).then_some(plans)
}

/// Name-based views of binding plans: declaration IDs are not meaningful output.
#[derive(Debug)]
struct Plan {
    paramset: String,
    layers: Vec<String>,
    base_module: String,
    /// Overrideable parameters with their declared types.
    public: Vec<(String, String)>,
    /// Assignments as (target parameter, name as written in the dot assignment).
    assignments: Vec<(String, String)>,
    hidden: Vec<Hidden>,
}

#[derive(Debug)]
struct Hidden {
    name: String,
    owner: String,
    ty: String,
    bounds: usize,
    is_local: bool,
    is_instance: bool,
    assignment: Option<String>,
}

fn describe(db: &CompilationDB, plan: &super::ParamsetInfo) -> Plan {
    Plan {
        paramset: plan.paramsets[0].name(db),
        layers: plan.paramsets.iter().map(|layer| layer.name(db)).collect(),
        base_module: plan.base_module.name(db),
        public: plan
            .params
            .keys()
            .map(|param| (param.name(db), format!("{:?}", param.ty(db))))
            .collect(),
        assignments: plan
            .assignments
            .iter()
            .map(|(param, assignment)| (param.name(db), assignment.target_name(db)))
            .collect(),
        hidden: plan
            .hidden_params
            .iter()
            .map(|hidden| Hidden {
                name: hidden.param.name(db),
                owner: match hidden.owner {
                    ParamsetBase::Module(module) => format!("module {}", module.name(db)),
                    ParamsetBase::Paramset(paramset) => {
                        format!("paramset {}", paramset.name(db))
                    }
                },
                ty: format!("{:?}", hidden.param.ty(db)),
                bounds: hidden.param.bounds(db).len(),
                is_local: hidden.param.is_local(db),
                is_instance: hidden.is_instance,
                assignment: hidden.assignment.map(|assignment| assignment.target_name(db)),
            })
            .collect(),
    }
}

#[test]
fn collects_paramsets_without_changing_module_collection() {
    let src = indoc! {r#"
        module resistor;
            parameter real r = 1;
        endmodule
        paramset narrow resistor;
            parameter real width = 2;
            .r = width * 100;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let modules = crate::collect_modules(&db, false, &mut ConsoleSink::new(&db)).unwrap();
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    assert_eq!(paramsets.len(), 1);

    // Paramsets do not change which modules are collected.
    let names: Vec<_> = modules.iter().map(|module| module.module.name(&db)).collect();
    expect_test::expect![[r#"
        [
            "resistor",
        ]
    "#]]
    .assert_debug_eq(&names);

    let plan = &paramsets[0];
    let layers = db.compilation_unit().paramsets(&db);
    assert_eq!(plan.paramsets, [layers[0]]);
    assert_eq!(crate::DeviceInfo::Paramset(plan, &modules[0]).name(&db), "narrow");
    expect_test::expect![[r#"
        Plan {
            paramset: "narrow",
            layers: [
                "narrow",
            ],
            base_module: "resistor",
            public: [
                (
                    "width",
                    "Real",
                ),
            ],
            assignments: [
                (
                    "r",
                    "r",
                ),
            ],
            hidden: [
                Hidden {
                    name: "r",
                    owner: "module resistor",
                    ty: "Real",
                    bounds: 0,
                    is_local: false,
                    is_instance: false,
                    assignment: Some(
                        "r",
                    ),
                },
            ],
        }
    "#]]
    .assert_debug_eq(&describe(&db, plan));
}

#[test]
fn paramset_parameters_keep_module_style_metadata() {
    let src = indoc! {r#"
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
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let params: Vec<_> =
        paramsets[0].params.iter().map(|(param, info)| (param.name(&db), info)).collect();
    expect_test::expect![[r#"
        [
            (
                "width",
                ParamInfo {
                    name: "width",
                    alias: [
                        "w",
                    ],
                    unit: "m",
                    description: "device width",
                    group: "geometry",
                    is_instance: true,
                },
            ),
            (
                "scale",
                ParamInfo {
                    name: "scale",
                    alias: [],
                    unit: "",
                    description: "",
                    group: "",
                    is_instance: false,
                },
            ),
        ]
    "#]]
    .assert_debug_eq(&params);
}

#[test]
fn forward_aliases_keep_declared_parameter_metadata() {
    let src = indoc! {r#"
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
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let params: Vec<_> =
        paramsets[0].params.iter().map(|(param, info)| (param.name(&db), info)).collect();
    expect_test::expect![[r#"
        [
            (
                "width",
                ParamInfo {
                    name: "width",
                    alias: [
                        "w",
                        "size",
                    ],
                    unit: "m",
                    description: "device width",
                    group: "geometry",
                    is_instance: true,
                },
            ),
            (
                "scale",
                ParamInfo {
                    name: "scale",
                    alias: [],
                    unit: "",
                    description: "",
                    group: "",
                    is_instance: false,
                },
            ),
        ]
    "#]]
    .assert_debug_eq(&params);
}

#[test]
fn aliases_to_base_parameters_do_not_publish_hidden_bindings() {
    let src = indoc! {r#"
        module base;
            parameter real r = 1;
        endmodule
        paramset ps base;
            parameter real r = 2;
            aliasparam inherited_r = base.r;
            aliasparam public_r = r;
            .r = public_r;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let ps = &paramsets[0];
    let params: Vec<_> = ps.params.iter().map(|(param, info)| (param.name(&db), info)).collect();
    expect_test::expect![[r#"
        [
            (
                "r",
                ParamInfo {
                    name: "r",
                    alias: [
                        "public_r",
                    ],
                    unit: "",
                    description: "",
                    group: "",
                    is_instance: false,
                },
            ),
        ]
    "#]]
    .assert_debug_eq(&params);

    // The same-named public parameter does not publish the hidden base parameter.
    assert!(!ps.params.contains_key(&ps.hidden_params[0].param));
}

#[test]
fn hides_every_base_module_parameter() {
    let src = indoc! {r#"
        module base;
            parameter real r = 1;
            parameter real q = 4;
            localparam real f = 2;
        endmodule
        paramset ps base;
            parameter real width = 2;
            .r = width * 100;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();

    // Every base-module parameter is hidden, in declaration order. The dot
    // assignment is carried along with the parameter it overrides.
    expect_test::expect![[r#"
        [
            Hidden {
                name: "r",
                owner: "module base",
                ty: "Real",
                bounds: 0,
                is_local: false,
                is_instance: false,
                assignment: Some(
                    "r",
                ),
            },
            Hidden {
                name: "q",
                owner: "module base",
                ty: "Real",
                bounds: 0,
                is_local: false,
                is_instance: false,
                assignment: None,
            },
            Hidden {
                name: "f",
                owner: "module base",
                ty: "Real",
                bounds: 0,
                is_local: true,
                is_instance: false,
                assignment: None,
            },
        ]
    "#]]
    .assert_debug_eq(&describe(&db, &paramsets[0]).hidden);
}

#[test]
fn direct_base_plans_keep_base_identity_and_original_declarations() {
    let src = indoc! {r#"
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
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let plans = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let layers = db.compilation_unit().paramsets(&db);
    for (plan, source) in plans.iter().zip(layers) {
        assert_eq!(plan.paramsets, [source]);
        // The public parameter is distinct from the same-named hidden one, which
        // the assignment targets.
        let public = *plan.params.keys().next().unwrap();
        assert_ne!(public, plan.hidden_params[0].param);
        assert_eq!(plan.assignments[0].0, plan.hidden_params[0].param);
        assert_eq!(plan.assignments[0].1, plan.hidden_params[0].assignment.unwrap());
    }
    let described: Vec<_> = plans.iter().map(|plan| describe(&db, plan)).collect();
    expect_test::expect![[r#"
        [
            Plan {
                paramset: "model_card",
                layers: [
                    "model_card",
                ],
                base_module: "base",
                public: [
                    (
                        "steps",
                        "Real",
                    ),
                ],
                assignments: [
                    (
                        "steps",
                        "count",
                    ),
                ],
                hidden: [
                    Hidden {
                        name: "steps",
                        owner: "module base",
                        ty: "Integer",
                        bounds: 1,
                        is_local: false,
                        is_instance: false,
                        assignment: Some(
                            "count",
                        ),
                    },
                    Hidden {
                        name: "scale",
                        owner: "module base",
                        ty: "Real",
                        bounds: 0,
                        is_local: true,
                        is_instance: false,
                        assignment: None,
                    },
                ],
            },
            Plan {
                paramset: "instance_card",
                layers: [
                    "instance_card",
                ],
                base_module: "base",
                public: [
                    (
                        "steps",
                        "Real",
                    ),
                ],
                assignments: [
                    (
                        "steps",
                        "steps",
                    ),
                ],
                hidden: [
                    Hidden {
                        name: "steps",
                        owner: "module base",
                        ty: "Integer",
                        bounds: 1,
                        is_local: false,
                        is_instance: true,
                        assignment: Some(
                            "steps",
                        ),
                    },
                    Hidden {
                        name: "scale",
                        owner: "module base",
                        ty: "Real",
                        bounds: 0,
                        is_local: true,
                        is_instance: true,
                        assignment: None,
                    },
                ],
            },
        ]
    "#]]
    .assert_debug_eq(&described);

    // Shared source declarations do not imply shared effective assignments/phases.
    assert_eq!(plans[0].hidden_params[0].param, plans[1].hidden_params[0].param);
    assert_ne!(plans[0].hidden_params[0].assignment, plans[1].hidden_params[0].assignment);
}

#[test]
fn binding_plans_retain_paramset_layers_without_parameters() {
    let src = indoc! {r#"
        module base;
        endmodule
        paramset ps base;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let plan = &paramsets[0];
    assert_eq!(plan.paramsets, db.compilation_unit().paramsets(&db));
    assert_eq!(plan.base_module, db.compilation_unit().modules(&db)[0]);
    expect_test::expect![[r#"
        Plan {
            paramset: "ps",
            layers: [
                "ps",
            ],
            base_module: "base",
            public: [],
            assignments: [],
            hidden: [],
        }
    "#]]
    .assert_debug_eq(&describe(&db, plan));
}

#[test]
fn rejects_paramsets_without_a_direct_module_base() {
    let src = indoc! {r#"
        module resistor;
        endmodule
        paramset first resistor;
            parameter real r = 1;
        endparamset
        paramset second first;
            parameter real width = 2;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let mut buf = Buffer::no_color();
    {
        let mut sink = ConsoleSink::buffer(&db, &mut buf);
        sink.annonymize_paths();
        assert!(paramsets(&db, &mut sink).is_none());
    }
    expect_test::expect![[r#"
        error: chained paramset 'second' is not yet supported for compilation

        error: could not compile `root.va` due to 1 previous errors

    "#]]
    .assert_eq(&String::from_utf8(buf.into_inner()).unwrap());
}

#[test]
fn accepts_assignments_to_base_parameters_and_their_aliases() {
    let src = indoc! {r#"
        module base;
            parameter real r = 1;
            aliasparam resistance = r;
        endmodule
        paramset ps base;
            .resistance = 2;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let assignments = &describe(&db, &paramsets[0]).assignments;
    expect_test::expect![[r#"
        [
            (
                "r",
                "resistance",
            ),
        ]
    "#]]
    .assert_debug_eq(assignments);
}

#[test]
fn rejects_assignments_to_the_same_parameter_through_an_alias() {
    let src = indoc! {r#"
        module base;
            parameter real r = 1;
            aliasparam resistance = r;
        endmodule
        paramset ps base;
            .r = 2;
            .resistance = 3;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let mut buf = Buffer::no_color();
    {
        let mut sink = ConsoleSink::buffer(&db, &mut buf);
        sink.annonymize_paths();
        assert!(paramsets(&db, &mut sink).is_none());
    }
    expect_test::expect![[r#"
        error: base parameter 'r' is assigned more than once in paramset 'ps'

        error: could not compile `root.va` due to 1 previous errors

    "#]]
    .assert_eq(&String::from_utf8(buf.into_inner()).unwrap());
}

#[test]
fn rejects_output_variable_assignments_during_backend_collection() {
    let src = indoc! {r#"
        module base;
            (* desc="observable" *) real result;
        endmodule
        paramset ps base;
            .result = 2;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let mut buf = Buffer::no_color();
    {
        let mut sink = ConsoleSink::buffer(&db, &mut buf);
        sink.annonymize_paths();
        assert!(paramsets(&db, &mut sink).is_none());
    }
    expect_test::expect![[r#"
        error: paramset 'ps' assignment to 'result' is not yet supported; only base-module parameter assignments can be compiled

        error: could not compile `root.va` due to 1 previous errors

    "#]].assert_eq(&String::from_utf8(buf.into_inner()).unwrap());
}

#[test]
fn rejects_system_parameter_assignments_during_backend_collection() {
    let src = indoc! {r#"
        module base;
        endmodule
        paramset ps base;
            .$mfactor = 2;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let mut buf = Buffer::no_color();
    {
        let mut sink = ConsoleSink::buffer(&db, &mut buf);
        sink.annonymize_paths();
        assert!(paramsets(&db, &mut sink).is_none());
    }
    expect_test::expect![[r#"
        error: paramset 'ps' assignment to '$mfactor' is not yet supported; only base-module parameter assignments can be compiled

        error: could not compile `root.va` due to 1 previous errors

    "#]].assert_eq(&String::from_utf8(buf.into_inner()).unwrap());
}

#[test]
fn hidden_phases_follow_canonical_interface_dependencies_not_base_attributes() {
    let src = indoc! {r#"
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
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    let ps = &paramsets[0];
    expect_test::expect![[r#"
        [
            Hidden {
                name: "fixed",
                owner: "module base",
                ty: "Real",
                bounds: 0,
                is_local: false,
                is_instance: false,
                assignment: None,
            },
            Hidden {
                name: "r",
                owner: "module base",
                ty: "Real",
                bounds: 0,
                is_local: false,
                is_instance: true,
                assignment: Some(
                    "base_r",
                ),
            },
            Hidden {
                name: "derived",
                owner: "module base",
                ty: "Real",
                bounds: 0,
                is_local: true,
                is_instance: true,
                assignment: None,
            },
            Hidden {
                name: "tail",
                owner: "module base",
                ty: "Real",
                bounds: 0,
                is_local: false,
                is_instance: true,
                assignment: None,
            },
        ]
    "#]]
    .assert_debug_eq(&describe(&db, ps).hidden);

    // The assignment targets the hidden base parameter, not the same-named public one.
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
    let src = indoc! {r#"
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
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    expect_test::expect![[r#"
        [
            Hidden {
                name: "seed",
                owner: "module base",
                ty: "Real",
                bounds: 0,
                is_local: false,
                is_instance: false,
                assignment: None,
            },
            Hidden {
                name: "first",
                owner: "module base",
                ty: "Real",
                bounds: 0,
                is_local: false,
                is_instance: true,
                assignment: None,
            },
        ]
    "#]]
    .assert_debug_eq(&describe(&db, &paramsets[0]).hidden);
}

#[test]
fn bounds_are_not_value_dependencies() {
    let src = indoc! {r#"
        module base;
            parameter real limit = 10;
            parameter real r = 2 from (0:limit) exclude r;
        endmodule
        paramset ps base;
            (* type="instance" *) parameter real width = 10;
            .limit = width;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let paramsets = paramsets(&db, &mut ConsoleSink::new(&db)).unwrap();
    expect_test::expect![[r#"
        [
            Hidden {
                name: "limit",
                owner: "module base",
                ty: "Real",
                bounds: 0,
                is_local: false,
                is_instance: true,
                assignment: Some(
                    "limit",
                ),
            },
            Hidden {
                name: "r",
                owner: "module base",
                ty: "Real",
                bounds: 2,
                is_local: false,
                is_instance: false,
                assignment: None,
            },
        ]
    "#]]
    .assert_debug_eq(&describe(&db, &paramsets[0]).hidden);
}

#[test]
fn layered_bindings_keep_types_defaults_owners_and_device_isolation() {
    let src = indoc! {r#"
        module core;
            parameter real gain = 1 from (0:100];
            parameter real bias = gain + 1;
        endmodule
        paramset middle core;
            parameter integer steps = 2 from [1:8];
            aliasparam count = steps;
            parameter real scale = steps * 2;
            .gain = scale;
        endparamset
        paramset top middle;
            (* type="instance" *) parameter real steps = 2.6;
            .count = steps;
        endparamset
        paramset sibling middle;
            parameter real steps = 4.6;
            .steps = steps;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let plans = plans(&db, &mut ConsoleSink::new(&db)).unwrap();
    let layers = db.compilation_unit().paramsets(&db);
    let (middle, top, sibling) = (&plans[0], &plans[1], &plans[2]);
    assert_eq!(top.paramsets, [layers[1], layers[0]]);
    assert_eq!(top.base_module, middle.base_module);
    assert_ne!(top.hidden_params[0].param, *top.params.keys().next().unwrap());
    // Each layer's assignment becomes the effective binding of its own target.
    assert_eq!(top.hidden_params[0].assignment, Some(layers[1].assignments(&db)[0]));
    assert_eq!(top.hidden_params[2].assignment, Some(layers[0].assignments(&db)[0]));
    // Devices share source declarations but not effective assignments.
    assert_eq!(top.hidden_params[0].param, sibling.hidden_params[0].param);
    assert_ne!(top.hidden_params[0].assignment, sibling.hidden_params[0].assignment);
    // Independently collected middle keeps the shared parameter public.
    assert!(middle.params.contains_key(&top.hidden_params[0].param));
    let described: Vec<_> = plans.iter().map(|plan| describe(&db, plan)).collect();
    expect_test::expect![[r#"
        [
            Plan {
                paramset: "middle",
                layers: [
                    "middle",
                ],
                base_module: "core",
                public: [
                    (
                        "steps",
                        "Integer",
                    ),
                    (
                        "scale",
                        "Real",
                    ),
                ],
                assignments: [
                    (
                        "gain",
                        "gain",
                    ),
                ],
                hidden: [
                    Hidden {
                        name: "gain",
                        owner: "module core",
                        ty: "Real",
                        bounds: 1,
                        is_local: false,
                        is_instance: false,
                        assignment: Some(
                            "gain",
                        ),
                    },
                    Hidden {
                        name: "bias",
                        owner: "module core",
                        ty: "Real",
                        bounds: 0,
                        is_local: false,
                        is_instance: false,
                        assignment: None,
                    },
                ],
            },
            Plan {
                paramset: "top",
                layers: [
                    "top",
                    "middle",
                ],
                base_module: "core",
                public: [
                    (
                        "steps",
                        "Real",
                    ),
                ],
                assignments: [
                    (
                        "steps",
                        "count",
                    ),
                    (
                        "gain",
                        "gain",
                    ),
                ],
                hidden: [
                    Hidden {
                        name: "steps",
                        owner: "paramset middle",
                        ty: "Integer",
                        bounds: 1,
                        is_local: false,
                        is_instance: true,
                        assignment: Some(
                            "count",
                        ),
                    },
                    Hidden {
                        name: "scale",
                        owner: "paramset middle",
                        ty: "Real",
                        bounds: 0,
                        is_local: false,
                        is_instance: true,
                        assignment: None,
                    },
                    Hidden {
                        name: "gain",
                        owner: "module core",
                        ty: "Real",
                        bounds: 1,
                        is_local: false,
                        is_instance: true,
                        assignment: Some(
                            "gain",
                        ),
                    },
                    Hidden {
                        name: "bias",
                        owner: "module core",
                        ty: "Real",
                        bounds: 0,
                        is_local: false,
                        is_instance: true,
                        assignment: None,
                    },
                ],
            },
            Plan {
                paramset: "sibling",
                layers: [
                    "sibling",
                    "middle",
                ],
                base_module: "core",
                public: [
                    (
                        "steps",
                        "Real",
                    ),
                ],
                assignments: [
                    (
                        "steps",
                        "steps",
                    ),
                    (
                        "gain",
                        "gain",
                    ),
                ],
                hidden: [
                    Hidden {
                        name: "steps",
                        owner: "paramset middle",
                        ty: "Integer",
                        bounds: 1,
                        is_local: false,
                        is_instance: false,
                        assignment: Some(
                            "steps",
                        ),
                    },
                    Hidden {
                        name: "scale",
                        owner: "paramset middle",
                        ty: "Real",
                        bounds: 0,
                        is_local: false,
                        is_instance: false,
                        assignment: None,
                    },
                    Hidden {
                        name: "gain",
                        owner: "module core",
                        ty: "Real",
                        bounds: 1,
                        is_local: false,
                        is_instance: false,
                        assignment: Some(
                            "gain",
                        ),
                    },
                    Hidden {
                        name: "bias",
                        owner: "module core",
                        ty: "Real",
                        bounds: 0,
                        is_local: false,
                        is_instance: false,
                        assignment: None,
                    },
                ],
            },
        ]
    "#]]
    .assert_debug_eq(&described);
}

#[test]
fn many_empty_layers_and_same_named_declarations_remain_distinct() {
    let mut source = String::from(
        "module core; parameter real x = 1; endmodule\n\
         paramset p0 core; parameter real x = 2; .x = x; endparamset\n",
    );
    for i in 1..64 {
        source.push_str(&format!(
            "paramset p{i} p{}; parameter real x = 3; .x = x; endparamset\n",
            i - 1
        ));
    }
    source.push_str("paramset empty p63; endparamset");
    let db = CompilationDB::new_virtual(&source).unwrap();
    let plan = plans(&db, &mut ConsoleSink::new(&db)).unwrap().pop().unwrap();
    assert_eq!(plan.paramsets.len(), 65);
    assert!(plan.params.is_empty());
    assert_eq!(plan.hidden_params.len(), 65);
    let identities: std::collections::HashSet<_> =
        plan.hidden_params.iter().map(|p| p.param).collect();
    assert_eq!(identities.len(), 65);
    assert!(plan.hidden_params[0].assignment.is_none());
    assert!(plan.hidden_params[1..].iter().all(|p| p.assignment.is_some()));
}

#[test]
fn duplicate_alias_assignments_to_intermediate_parameters_are_rejected() {
    let src = indoc! {r#"
        module core; endmodule
        paramset middle core;
            parameter real x = 1;
            aliasparam alias_x = x;
        endparamset
        paramset top middle;
            .x = 2;
            .alias_x = 3;
        endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let mut buf = Buffer::no_color();
    {
        let mut sink = ConsoleSink::buffer(&db, &mut buf);
        sink.annonymize_paths();
        assert!(plans(&db, &mut sink).is_none());
    }
    expect_test::expect![[r#"
        error: base parameter 'x' is assigned more than once in paramset 'top'

        error: could not compile `root.va` due to 1 previous errors

    "#]]
    .assert_eq(&String::from_utf8(buf.into_inner()).unwrap());
}

#[test]
fn intermediate_localparams_and_empty_layers_keep_their_defaults() {
    let src = indoc! {r#"
        module core; parameter real x = 1; endmodule
        paramset middle core;
            parameter real seed = 2;
            localparam real doubled = seed * 2 from [0:10];
            .x = doubled;
        endparamset
        paramset empty middle; endparamset
        paramset top empty; endparamset
    "#};
    let db = CompilationDB::new_virtual(src).unwrap();
    let plans = plans(&db, &mut ConsoleSink::new(&db)).unwrap();
    expect_test::expect![[r#"
        Plan {
            paramset: "top",
            layers: [
                "top",
                "empty",
                "middle",
            ],
            base_module: "core",
            public: [],
            assignments: [
                (
                    "x",
                    "x",
                ),
            ],
            hidden: [
                Hidden {
                    name: "seed",
                    owner: "paramset middle",
                    ty: "Real",
                    bounds: 0,
                    is_local: false,
                    is_instance: false,
                    assignment: None,
                },
                Hidden {
                    name: "doubled",
                    owner: "paramset middle",
                    ty: "Real",
                    bounds: 1,
                    is_local: true,
                    is_instance: false,
                    assignment: None,
                },
                Hidden {
                    name: "x",
                    owner: "module core",
                    ty: "Real",
                    bounds: 0,
                    is_local: false,
                    is_instance: false,
                    assignment: Some(
                        "x",
                    ),
                },
            ],
        }
    "#]]
    .assert_debug_eq(&describe(&db, plans.last().unwrap()));
}
