use hir::diagnostics::ConsoleSink;
use hir::{CompilationDB, Parameter};
use hir_lower::{CallBackKind, HirInterner, ParamInfoKind, ParamKind, PlaceKind};
use lasso::Rodeo;
use mir::{strip_optbarrier, Const, Function, Value};
use mir_interpret::{Data, Interpreter, InterpreterState};
use typed_index_collections::TiVec;

use crate::{CompiledModule, ParamsetInfo};

fn with_compiled(
    source: &str,
    name: &str,
    check: impl FnOnce(&CompilationDB, &ParamsetInfo, &CompiledModule),
) {
    let db = CompilationDB::new_virtual(source).unwrap();
    let mut sink = ConsoleSink::new(&db);
    let modules = crate::collect_modules(&db, false, &mut sink).unwrap();
    let cu = db.compilation_unit();
    cu.diagnostics(&db, &mut sink);
    assert!(!sink.summary(&cu.name(&db)));
    let paramset = cu.paramsets(&db).into_iter().find(|ps| ps.name(&db) == name).unwrap();
    // Only tests bypass the public readiness guard, after frontend validation.
    let plan = ParamsetInfo::collect(&db, cu, &modules, paramset, &mut sink);
    assert!(!sink.summary(&cu.name(&db)));
    let base = modules.iter().find(|module| module.module == plan.base_module).unwrap();
    let mut literals = Rodeo::new();
    let compiled = CompiledModule::new_from_paramset(
        &db,
        &plan,
        base,
        &mut literals,
        false,
        false,
        true,
        false,
    );
    assert!(compiled.model_param_setup.validate());
    assert!(compiled.init.func.validate());
    assert!(compiled.eval.validate());
    assert_eq!(compiled.info.params().len(), plan.params.len());
    assert!(plan.hidden_params.iter().all(|p| !compiled.info.params().contains_key(&p.param)));
    check(&db, &plan, &compiled);
}

fn output(intern: &HirInterner, param: Parameter) -> Value {
    intern.outputs[&PlaceKind::Param(param)].unwrap_unchecked()
}

fn run_setup(
    func: &Function,
    intern: &HirInterner,
    supplied: &[(Parameter, Data)],
    check: impl FnOnce(&Interpreter),
) {
    let calls: TiVec<mir::FuncRef, _> = intern
        .callbacks
        .iter()
        .map(|callback| {
            assert!(matches!(callback, CallBackKind::ParamInfo(ParamInfoKind::Invalid, _)));
            (invalid_parameter as mir_interpret::Func<'_>, std::ptr::null_mut())
        })
        .collect();
    let args: TiVec<mir::Param, Data> = intern
        .params
        .iter()
        .map(|(kind, _)| match *kind {
            ParamKind::Param(param) => supplied
                .iter()
                .find_map(|&(id, value)| (id == param).then_some(value))
                .unwrap_or(Data::UNDEF),
            ParamKind::ParamGiven { param } => {
                Data::from(supplied.iter().any(|&(id, _)| id == param))
            }
            // Poison unavailable inputs: downstream reads must use initialized bindings.
            _ => Data::UNDEF,
        })
        .collect();
    let mut interpreter = Interpreter::new(func, &calls, &args);
    interpreter.run();
    check(&interpreter);
}

fn invalid_parameter(
    state: &mut InterpreterState,
    _args: &[Value],
    _results: &[Value],
    _data: *mut std::ffi::c_void,
) {
    state.request_exit(1);
}

#[test]
fn internal_lowering_preserves_direct_base_identity_and_conversion() {
    with_compiled(
        r#"
        module core;
            parameter integer x = 1;
            parameter real next = x + 1;
        endmodule
        paramset top core;
            parameter real x = 2.6;
            .x = x;
        endparamset
        "#,
        "top",
        |_, plan, compiled| {
            let public = *plan.params.keys().next().unwrap();
            let hidden = plan.hidden_params[0].param;
            assert_ne!(public, hidden);
            for (supplied, expected) in [(vec![], 3), (vec![(public, Data::from(3.6))], 4)] {
                run_setup(
                    &compiled.model_param_setup,
                    &compiled.model_param_intern,
                    &supplied,
                    |interpreter| {
                        assert_eq!(interpreter.state.exit_code(), None);
                        assert_eq!(
                            interpreter
                                .state
                                .read::<i32>(output(&compiled.model_param_intern, hidden)),
                            expected
                        );
                        assert_eq!(
                            interpreter.state.read::<f64>(output(
                                &compiled.model_param_intern,
                                plan.hidden_params[1].param
                            )),
                            f64::from(expected + 1)
                        );
                    },
                );
            }
        },
    );
}

#[test]
fn model_chain_converts_before_dependent_defaults_and_preserves_overrides() {
    with_compiled(
        r#"
        `include "disciplines.vams"
        module core(inout p, inout n);
            electrical p, n;
            parameter real gain = 1 from (0:100];
            parameter real bias = gain + 1;
            analog I(p,n) <+ V(p,n) * bias;
        endmodule
        paramset middle core;
            parameter integer steps = 2 from [1:8];
            parameter real scale = steps * 2;
            .gain = scale;
        endparamset
        paramset top middle;
            parameter real drive = 2.6;
            .steps = drive;
        endparamset
        "#,
        "top",
        |_, plan, compiled| {
            let public = *plan.params.keys().next().unwrap();
            let intern = &compiled.model_param_intern;
            let hidden = &plan.hidden_params;
            assert_eq!(plan.paramsets.len(), 2);
            assert_eq!(hidden.len(), 4);
            assert!(hidden.iter().all(|p| !p.is_instance));
            assert!(hidden.iter().all(|p| !compiled.hidden_param_constants.contains_key(&p.param)));
            assert!(intern.is_param_live(&compiled.model_param_setup, &ParamKind::Param(public)));
            for (supplied, steps) in [(vec![], 3), (vec![(public, Data::from(3.6))], 4)] {
                run_setup(&compiled.model_param_setup, intern, &supplied, |interpreter| {
                    assert_eq!(interpreter.state.exit_code(), None);
                    assert_eq!(
                        interpreter.state.read::<i32>(output(intern, hidden[0].param)),
                        steps
                    );
                    for (binding, expected) in hidden[1..].iter().zip([
                        f64::from(steps * 2),
                        f64::from(steps * 2),
                        f64::from(steps * 2 + 1),
                    ]) {
                        assert_eq!(
                            interpreter.state.read::<f64>(output(intern, binding.param)),
                            expected
                        );
                    }
                });
            }
            // Terminal behavior must still depend on the configurable effective binding.
            assert!(compiled
                .intern
                .is_param_live(&compiled.eval, &ParamKind::Param(hidden[3].param)));
        },
    );
}

#[test]
fn instance_chain_preserves_identity_and_converts_at_each_boundary() {
    with_compiled(
        r#"
        `include "disciplines.vams"
        module core(inout p, inout n);
            electrical p, n;
            parameter integer x = 1;
            parameter real bias = x + 1;
            analog I(p,n) <+ V(p,n) * bias;
        endmodule
        paramset middle core;
            (* type="model" *) parameter integer x = 2;
            parameter real scale = x * 1.5;
            aliasparam count = x;
            .x = scale;
        endparamset
        paramset top middle;
            (* type="instance" *) parameter real x = 2.6;
            .count = x;
        endparamset
        "#,
        "top",
        |db, plan, compiled| {
            let public = *plan.params.keys().next().unwrap();
            let hidden = &plan.hidden_params;
            let intern = &compiled.init.intern;
            assert_eq!(hidden.len(), 4);
            assert!(hidden.iter().all(|p| p.is_instance));
            assert!(hidden.iter().all(|p| !compiled.hidden_param_constants.contains_key(&p.param)));
            assert_eq!(public.name(db), "x");
            assert_eq!(hidden[0].param.name(db), "x");
            assert_eq!(hidden[2].param.name(db), "x");
            assert_ne!(public, hidden[0].param);
            assert_ne!(public, hidden[2].param);
            assert_ne!(hidden[0].param, hidden[2].param);
            for (supplied, middle, scale, core) in [
                (vec![], 3, 4.5, 5),
                (vec![(public, Data::from(3.6))], 4, 6.0, 6),
                (vec![(public, Data::from(-2.6))], -3, -4.5, -5),
            ] {
                run_setup(&compiled.init.func, intern, &supplied, |interpreter| {
                    assert_eq!(interpreter.state.exit_code(), None);
                    assert_eq!(
                        interpreter.state.read::<i32>(output(intern, hidden[0].param)),
                        middle
                    );
                    assert_eq!(
                        interpreter.state.read::<f64>(output(intern, hidden[1].param)),
                        scale
                    );
                    assert_eq!(
                        interpreter.state.read::<i32>(output(intern, hidden[2].param)),
                        core
                    );
                    assert_eq!(
                        interpreter.state.read::<f64>(output(intern, hidden[3].param)),
                        f64::from(core + 1)
                    );
                });
            }
        },
    );
}

#[test]
fn literal_chain_folds_typed_intermediate_values_in_both_setup_phases() {
    for (rhs, instance) in [("2.6", false), ("abs(-2.6)", true)] {
        let source = r#"
            `include "disciplines.vams"
            module core(inout p, inout n);
                electrical p, n;
                parameter real gain = 1;
                parameter real bias = gain + 1;
                analog I(p,n) <+ V(p,n) * bias;
            endmodule
            paramset middle core;
                parameter integer steps = 2;
                parameter real scale = steps * 2;
                .gain = scale;
            endparamset
            paramset top middle;
                .steps = RHS;
            endparamset
        "#
        .replace("RHS", rhs);
        with_compiled(&source, "top", |_, plan, compiled| {
            let (func, intern) = if instance {
                (&compiled.init.func, &compiled.init.intern)
            } else {
                (&compiled.model_param_setup, &compiled.model_param_intern)
            };
            assert!(plan.params.is_empty());
            assert_eq!(plan.hidden_params.len(), 4);
            for (hidden, expected) in plan.hidden_params.iter().zip([
                Const::Int(3),
                Const::Float(6.0.into()),
                Const::Float(6.0.into()),
                Const::Float(7.0.into()),
            ]) {
                assert_eq!(hidden.is_instance, instance);
                let value = strip_optbarrier(func, output(intern, hidden.param));
                assert_eq!(func.dfg.value_def(value).as_const(), Some(expected));
                assert_eq!(compiled.hidden_param_constants.get(&hidden.param), Some(&expected));
                if !instance {
                    assert!(!compiled
                        .intern
                        .is_param_live(&compiled.eval, &ParamKind::Param(hidden.param)));
                }
            }
            run_setup(func, intern, &[], |interpreter| {
                assert_eq!(interpreter.state.exit_code(), None);
            });
        });
    }
}

#[test]
fn folded_chain_keeps_intermediate_localparam_and_terminal_bounds() {
    for instance in [false, true] {
        for (value, local_limit, gain_limit, invalid) in [
            ("2.6", 16, 100, false),
            ("7.6", 16, 100, false),
            ("0.4", 16, 100, true),
            ("8.6", 16, 100, true),
            ("3.6", 16, 100, true),
            ("2.6", 5, 100, true),
            ("2.6", 16, 5, true),
        ] {
            let rhs = if instance { format!("abs({value})") } else { value.to_owned() };
            let source = format!(
                r#"
                module core;
                    parameter real gain = 1 from (0:{gain_limit}];
                endmodule
                paramset middle core;
                    parameter integer steps = 2 from [1:8] exclude 4;
                    // An unused localparam must retain its constraint.
                    localparam real checked = steps * 2 from [0:{local_limit}];
                    parameter real scale = steps * 2;
                    .gain = scale;
                endparamset
                paramset top middle;
                    .steps = {rhs};
                endparamset
                "#
            );
            with_compiled(&source, "top", |db, plan, compiled| {
                let (func, intern) = if instance {
                    (&compiled.init.func, &compiled.init.intern)
                } else {
                    (&compiled.model_param_setup, &compiled.model_param_intern)
                };
                assert!(plan.hidden_params[1].param.is_local(db));
                run_setup(func, intern, &[], |interpreter| {
                    assert_eq!(
                        interpreter.state.exit_code(),
                        invalid.then_some(1),
                        "instance={instance}, rhs={rhs}, local={local_limit}, gain={gain_limit}"
                    );
                });
            });
        }
    }
}

#[test]
fn folded_intermediate_values_keep_checks_against_configurable_bounds() {
    for instance in [false, true] {
        let value = if instance { "abs(-2)" } else { "2" };
        let kind = if instance { "instance" } else { "model" };
        let source = format!(
            r#"
            module core; parameter real gain = 0; endmodule
            paramset middle core;
                parameter real ceiling = 4;
                localparam real bounded = {value} from (0:ceiling);
                .gain = bounded;
            endparamset
            paramset top middle;
                (* type="{kind}" *) parameter real limit = 4;
                .ceiling = limit;
            endparamset
            "#
        );
        with_compiled(&source, "top", |_, plan, compiled| {
            let (func, intern) = if instance {
                (&compiled.init.func, &compiled.init.intern)
            } else {
                (&compiled.model_param_setup, &compiled.model_param_intern)
            };
            let bounded = plan.hidden_params[1].param;
            assert_eq!(
                compiled.hidden_param_constants.get(&bounded),
                Some(&Const::Float(2.0.into()))
            );
            let public = *plan.params.keys().next().unwrap();
            for limit in [1.0, 3.0] {
                run_setup(func, intern, &[(public, Data::from(limit))], |interpreter| {
                    assert_eq!(interpreter.state.exit_code(), (limit < 2.0).then_some(1));
                });
            }
        });
    }
}

#[test]
fn chained_given_flags_are_independent_at_each_boundary() {
    for incoming in [false, true] {
        for outgoing in [false, true] {
            let source = r#"
                module core;
                    parameter real x = 2;
                    aliasparam value = x;
                    parameter integer reported = 0;
                    parameter integer observed = $param_given(value);
                endmodule
                paramset middle core;
                    (* type="instance" *) parameter real x = 2;
                    aliasparam value = x;
                    OUTGOING
                    .reported = $param_given(value);
                endparamset
                paramset top middle;
                    (* type="instance" *) parameter real x = 2;
                    INCOMING
                endparamset
            "#
            .replace("INCOMING", if incoming { ".value = x;" } else { "" })
            .replace("OUTGOING", if outgoing { ".value = x;" } else { "" });
            with_compiled(&source, "top", |db, plan, compiled| {
                let public = *plan.params.keys().next().unwrap();
                let intern = &compiled.init.intern;
                let func = &compiled.init.func;
                // P2: forwarding a default is still explicit; each alias targets
                // its own canonical declaration, even with repeated names.
                for (name, expected) in [("reported", incoming), ("observed", outgoing)] {
                    let param = plan
                        .hidden_params
                        .iter()
                        .find(|hidden| hidden.param.name(db) == name)
                        .unwrap()
                        .param;
                    let value = output(intern, param);
                    assert_eq!(
                        func.dfg.value_def(strip_optbarrier(func, value)).as_const(),
                        Some(Const::Int(i32::from(expected)))
                    );
                    for supplied in
                        [vec![], vec![(public, Data::from(2.0))], vec![(public, Data::from(9.0))]]
                    {
                        run_setup(func, intern, &supplied, |interpreter| {
                            assert_eq!(interpreter.state.exit_code(), None);
                            assert_eq!(interpreter.state.read::<i32>(value), i32::from(expected));
                        });
                    }
                }
                for (func, intern) in [
                    (&compiled.model_param_setup, &compiled.model_param_intern),
                    (&compiled.init.func, &compiled.init.intern),
                    (&compiled.eval, &compiled.intern),
                ] {
                    for hidden in &plan.hidden_params {
                        assert!(!intern
                            .is_param_live(func, &ParamKind::ParamGiven { param: hidden.param }));
                    }
                }
            });
        }
    }
}

#[test]
fn independently_compiled_intermediate_retains_public_given_flags() {
    let source = r#"
        module core;
            parameter real x = 2;
            parameter integer reported = 0;
            parameter integer observed = $param_given(x);
        endmodule
        paramset middle core;
            (* type="instance" *) parameter real x = 2;
            aliasparam value = x;
            .x = value;
            .reported = $param_given(value);
        endparamset
        paramset top middle;
            .value = 2;
        endparamset
    "#;
    for name in ["top", "middle"] {
        with_compiled(source, name, |db, plan, compiled| {
            let intern = &compiled.init.intern;
            let func = &compiled.init.func;
            let hidden =
                |name| plan.hidden_params.iter().find(|p| p.param.name(db) == name).unwrap().param;
            let public = plan.params.keys().next().copied();
            if let Some(public) = public {
                assert!(intern.is_param_live(func, &ParamKind::ParamGiven { param: public }));
            }
            for given in [false, true] {
                let supplied = public
                    .filter(|_| given)
                    .map(|param| vec![(param, Data::from(2.0))])
                    .unwrap_or_default();
                run_setup(func, intern, &supplied, |interpreter| {
                    assert_eq!(interpreter.state.exit_code(), None);
                    assert_eq!(
                        interpreter.state.read::<i32>(output(intern, hidden("reported"))),
                        i32::from(name == "top" || given)
                    );
                    assert_eq!(
                        interpreter.state.read::<i32>(output(intern, hidden("observed"))),
                        1
                    );
                });
            }
        });
    }
}

#[test]
fn chained_model_value_checks_wait_for_instance_bounds() {
    with_compiled(
        r#"
        module core;
            parameter real limit = 10;
            parameter real r = 5 from [0:limit];
        endmodule
        paramset middle core;
            parameter real ceiling = 10;
            .limit = ceiling;
        endparamset
        paramset top middle;
            (* type="instance" *) parameter real pi = 10;
            .ceiling = pi;
        endparamset
        "#,
        "top",
        |db, plan, compiled| {
            let r = plan.hidden_params.iter().find(|p| p.param.name(db) == "r").unwrap();
            assert!(!r.is_instance);
            assert!(compiled.model_param_intern.outputs.contains_key(&PlaceKind::Param(r.param)));
            assert!(!compiled.init.intern.outputs.contains_key(&PlaceKind::Param(r.param)));
            let public = *plan.params.keys().next().unwrap();
            for limit in [4.0, 10.0] {
                run_setup(
                    &compiled.init.func,
                    &compiled.init.intern,
                    &[(public, Data::from(limit))],
                    |interpreter| {
                        assert_eq!(interpreter.state.exit_code(), (limit < 5.0).then_some(1));
                    },
                );
            }
        },
    );
}

#[test]
fn chained_storage_fixture_preserves_effective_phases_and_private_mir_outputs() {
    // Kept inline so this committed test has no dependency on loose fixtures.
    let source = r#"
        `include "disciplines.vams"
        module core(inout p, inout n);
            electrical p, n;
            parameter real gain = 1;
            parameter real bias = gain + 1;
            (* desc="effective conductance" *) real conductance;
            analog begin
                conductance = bias;
                I(p, n) <+ V(p, n) * conductance;
            end
        endmodule

        paramset middle core;
            parameter real seed = 1;
            (* type="model" *) parameter integer steps = 2;
            parameter real scale = steps * seed;
            .gain = scale;
        endparamset

        paramset top middle;
            parameter real offset = 2;
            (* type="instance" *) parameter real drive = 2.6;
            .seed = offset;
            .steps = drive;
        endparamset

        paramset sibling middle;
            parameter real offset = 3;
            (* type="instance" *) parameter real drive = 4.6;
            .seed = offset;
            .steps = drive;
        endparamset
    "#;
    for name in ["top", "sibling"] {
        with_compiled(source, name, |db, plan, compiled| {
            assert_eq!(plan.params.len(), 2);
            assert_eq!(plan.paramsets.len(), 2);
            assert_eq!(
                plan.hidden_params
                    .iter()
                    .map(|hidden| (hidden.param.name(db), hidden.is_instance))
                    .collect::<Vec<_>>(),
                [
                    ("seed".to_owned(), false),
                    ("steps".to_owned(), true),
                    ("scale".to_owned(), true),
                    ("gain".to_owned(), true),
                    ("bias".to_owned(), true),
                ]
            );
            assert!(compiled.hidden_param_constants.is_empty());
            let seed = plan.hidden_params[0].param;
            assert!(compiled.model_param_intern.outputs.contains_key(&PlaceKind::Param(seed)));
            assert!(compiled
                .init
                .intern
                .is_param_live(&compiled.init.func, &ParamKind::Param(seed)));
            for hidden in &plan.hidden_params[1..] {
                // Ancestor model attributes cannot create model copies of effective
                // instance bindings. OSDI loader tests exercise their private storage.
                assert!(!compiled
                    .model_param_intern
                    .outputs
                    .contains_key(&PlaceKind::Param(hidden.param)));
                assert!(compiled.init.intern.outputs.contains_key(&PlaceKind::Param(hidden.param)));
            }
        });
    }
}
