use hir::diagnostics::ConsoleSink;
use hir::CompilationDB;
use hir_lower::{CallBackKind, HirInterner, ParamInfoKind, ParamKind, PlaceKind};
use indoc::indoc;
use lasso::Rodeo;
use mir::{strip_optbarrier, Const};
use mir_interpret::{Data, Interpreter, InterpreterState};
use typed_index_collections::{TiSlice, TiVec};

use crate::{CompiledModule, ParamsetInfo};

fn with_compiled(
    source: &str,
    check: impl FnOnce(&CompilationDB, &ParamsetInfo, &CompiledModule, &Rodeo),
) {
    let db = CompilationDB::new_virtual(source).unwrap();
    let mut sink = ConsoleSink::new(&db);
    let modules = crate::collect_modules(&db, false, &mut sink).unwrap();
    let paramsets = crate::collect_paramsets(&db, &modules, &mut sink).unwrap();
    let ps = &paramsets[0];
    let mut literals = Rodeo::new();
    let compiled = CompiledModule::new_from_paramset(
        &db,
        ps,
        &modules[0],
        &mut literals,
        false,
        false,
        true,
        false,
    );
    assert!(compiled.eval.validate());
    assert!(compiled.init.func.validate());
    assert!(compiled.model_param_setup.validate());
    // Hidden bindings must never become part of the public parameter interface.
    assert_eq!(compiled.info.params().len(), ps.params.len());
    assert!(ps
        .hidden_params
        .iter()
        .all(|hidden| !compiled.info.params().contains_key(&hidden.param)));
    check(&db, ps, &compiled, &literals);
}

fn output(db: &CompilationDB, ps: &ParamsetInfo, intern: &HirInterner, name: &str) -> mir::Value {
    let param = ps.hidden_params.iter().find(|hidden| hidden.param.name(db) == name).unwrap().param;
    intern.outputs[&PlaceKind::Param(param)].unwrap_unchecked()
}

#[test]
fn folds_numeric_bindings_and_dependency_chains_in_both_setup_phases() {
    for instance in [false, true] {
        let source = indoc! {r#"
            module base;
                parameter real seed = SEED;
                parameter integer rounded = seed * -0.75;
                parameter real widened = rounded;
                parameter real derived = widened + seed * 4;
                parameter real overridden = 99;
            endmodule
            paramset ps base;
                .overridden = - +1.5;
            endparamset
        "#}
        .replace("SEED", if instance { "abs(-2)" } else { "2" });
        with_compiled(&source, |db, ps, compiled, _| {
            let (func, intern) = if instance {
                (&compiled.init.func, &compiled.init.intern)
            } else {
                (&compiled.model_param_setup, &compiled.model_param_intern)
            };
            for (name, expected) in [
                ("seed", Const::Float(2.0.into())),
                ("rounded", Const::Int(-2)),
                ("widened", Const::Float((-2.0).into())),
                ("derived", Const::Float(6.0.into())),
            ] {
                let value = output(db, ps, intern, name);
                assert_eq!(
                    func.dfg.value_def(strip_optbarrier(func, value)).as_const(),
                    Some(expected),
                    "{name}, instance={instance}"
                );
                let hidden = ps.hidden_params.iter().find(|p| p.param.name(db) == name).unwrap();
                assert_eq!(hidden.is_instance, instance);
            }
            let func = &compiled.model_param_setup;
            let value = output(db, ps, &compiled.model_param_intern, "overridden");
            assert_eq!(
                func.dfg.value_def(strip_optbarrier(func, value)).as_const(),
                Some(Const::Float((-1.5).into()))
            );
        });
    }
}

#[test]
fn folds_string_bindings_references_and_comparisons() {
    with_compiled(
        indoc! {r#"
        module base;
            parameter string text = "base";
            parameter string copied = text;
            parameter integer same = (copied == "card");
            parameter string instance_text = identity("instance");
            parameter string instance_copy = instance_text;
            analog function string identity;
                input value;
                string value;
                begin identity = value; end
            endfunction
        endmodule
        paramset ps base;
            .text = "card";
        endparamset
    "#},
        |db, ps, compiled, literals| {
            for (name, expected, instance) in [
                ("text", "card", false),
                ("copied", "card", false),
                ("instance_text", "instance", true),
                ("instance_copy", "instance", true),
            ] {
                let (func, intern) = if instance {
                    (&compiled.init.func, &compiled.init.intern)
                } else {
                    (&compiled.model_param_setup, &compiled.model_param_intern)
                };
                let value = output(db, ps, intern, name);
                let Some(Const::Str(value)) =
                    func.dfg.value_def(strip_optbarrier(func, value)).as_const()
                else {
                    panic!("{name} did not fold to a string");
                };
                assert_eq!(literals.resolve(&value), expected);
            }
            let func = &compiled.model_param_setup;
            let value = output(db, ps, &compiled.model_param_intern, "same");
            assert_eq!(
                func.dfg.value_def(strip_optbarrier(func, value)).as_const(),
                Some(Const::Int(1))
            );
        },
    );
}

#[test]
fn exposed_defaults_and_overrides_stay_symbolic_in_both_setup_phases() {
    for kind in ["model", "instance"] {
        let source = indoc! {r#"
            module base;
                parameter real seed = 2;
                parameter real derived = seed * 3;
            endmodule
            paramset ps base;
                (* type="KIND" *) parameter real scale = 4;
                .seed = scale;
            endparamset
        "#}
        .replace("KIND", kind);
        with_compiled(&source, |db, ps, compiled, _| {
            let (func, intern) = if kind == "instance" {
                (&compiled.init.func, &compiled.init.intern)
            } else {
                (&compiled.model_param_setup, &compiled.model_param_intern)
            };
            let value = output(db, ps, intern, "derived");
            assert!(func.dfg.value_def(strip_optbarrier(func, value)).as_const().is_none());
            let public = *ps.params.keys().next().unwrap();
            assert!(intern.is_param_live(func, &ParamKind::Param(public)));
            assert!(intern.is_param_live(func, &ParamKind::ParamGiven { param: public }));
            for given in [false, true] {
                let args: TiVec<mir::Param, Data> = intern
                    .params
                    .iter()
                    .map(|(kind, _)| match *kind {
                        ParamKind::Param(param) if param == public && given => Data::from(9.0),
                        ParamKind::ParamGiven { param } if param == public => Data::from(given),
                        // Poison hidden inputs: later bindings must read initialized values.
                        _ => Data::UNDEF,
                    })
                    .collect();
                let mut interpreter = Interpreter::new(func, TiSlice::from_ref(&[]), &args);
                interpreter.run();
                assert_eq!(interpreter.state.read::<f64>(value), if given { 27.0 } else { 12.0 });
            }
        });
    }
}

#[test]
fn assigned_integer_conversion_precedes_dependent_defaults_and_bounds() {
    for kind in ["model", "instance"] {
        let source = indoc! {r#"
            module base;
                parameter integer steps = 2 from [1:8];
                parameter real scale = steps * 2;
                parameter real bias = scale + 1;
            endmodule
            paramset ps base;
                (* type="KIND" *) parameter real steps = 2.6;
                .steps = steps;
            endparamset
        "#}
        .replace("KIND", kind);
        with_compiled(&source, |db, ps, compiled, _| {
            let (func, intern) = if kind == "instance" {
                (&compiled.init.func, &compiled.init.intern)
            } else {
                (&compiled.model_param_setup, &compiled.model_param_intern)
            };
            let public = *ps.params.keys().next().unwrap();
            let hidden = ps.hidden_params.iter().find(|p| p.param.name(db) == "steps").unwrap();
            assert_eq!(ps.params.len(), 1);
            assert_ne!(public, hidden.param, "same spelling must not merge declarations");
            assert!(ps.hidden_params.iter().all(|p| p.is_instance == (kind == "instance")));
            for binding in &ps.hidden_params {
                assert!(!compiled.hidden_param_constants.contains_key(&binding.param));
            }
            let calls: TiVec<mir::FuncRef, _> = intern
                .callbacks
                .iter()
                .map(|callback| {
                    assert!(matches!(callback, CallBackKind::ParamInfo(ParamInfoKind::Invalid, _)));
                    (invalid_parameter as mir_interpret::Func<'_>, std::ptr::null_mut())
                })
                .collect();

            for (given, supplied, expected_steps, invalid) in
                [(false, 0.0, 3, false), (true, 3.6, 4, false), (true, 8.6, 9, true)]
            {
                let args: TiVec<mir::Param, Data> = intern
                    .params
                    .iter()
                    .map(|(kind, _)| match *kind {
                        ParamKind::Param(param) if param == public && given => Data::from(supplied),
                        ParamKind::ParamGiven { param } if param == public => Data::from(given),
                        // Hidden values must be initialized, not read from poisoned inputs.
                        _ => Data::UNDEF,
                    })
                    .collect();
                let mut interpreter = Interpreter::new(func, &calls, &args);
                interpreter.run();
                assert_eq!(interpreter.state.exit_code(), invalid.then_some(1), "{kind}");
                if !invalid {
                    assert_eq!(
                        interpreter.state.read::<i32>(output(db, ps, intern, "steps")),
                        expected_steps,
                        "{kind}"
                    );
                    for (name, expected) in [
                        ("scale", f64::from(expected_steps * 2)),
                        ("bias", f64::from(expected_steps * 2 + 1)),
                    ] {
                        assert_eq!(
                            interpreter.state.read::<f64>(output(db, ps, intern, name)),
                            expected,
                            "{kind}: {name}"
                        );
                    }
                }
            }
        });
    }
}

fn invalid_parameter(
    state: &mut InterpreterState,
    _args: &[mir::Value],
    _results: &[mir::Value],
    _data: *mut std::ffi::c_void,
) {
    state.request_exit(1);
}

#[test]
fn instance_dependent_bounds_check_model_values_without_reinitializing_them() {
    for assignment in [None, Some(""), Some(".r = value;"), Some(".r = 5;")] {
        let source = match assignment {
            None => r#"
                module base;
                    (* type="instance" *) parameter real limit = 10;
                    parameter real r = 5 from [0:limit] exclude limit - 1;
                endmodule
            "#
            .to_owned(),
            Some(assignment) => format!(
                r#"
                module base;
                    parameter real limit = 10;
                    parameter real r = 5 from [0:limit] exclude limit - 1;
                endmodule
                paramset ps base;
                    parameter real value = 5;
                    (* type="instance" *) parameter real pi = 10;
                    .limit = pi;
                    {assignment}
                endparamset
                "#
            ),
        };
        let db = CompilationDB::new_virtual(&source).unwrap();
        let mut sink = ConsoleSink::new(&db);
        let modules = crate::collect_modules(&db, false, &mut sink).unwrap();
        let plans = crate::collect_paramsets(&db, &modules, &mut sink).unwrap();
        let mut literals = Rodeo::new();
        let compiled = if assignment.is_none() {
            CompiledModule::new_from_module(
                &db,
                &modules[0],
                &mut literals,
                false,
                false,
                true,
                false,
            )
        } else {
            CompiledModule::new_from_paramset(
                &db,
                &plans[0],
                &modules[0],
                &mut literals,
                false,
                false,
                true,
                false,
            )
        };
        assert!(compiled.model_param_setup.validate());
        assert!(compiled.init.func.validate());
        let r = compiled
            .info
            .params()
            .keys()
            .copied()
            .chain(compiled.info.hidden_params().iter().map(|hidden| hidden.param))
            .find(|param| param.name(&db) == "r")
            .unwrap();
        assert!(compiled.model_param_intern.outputs.contains_key(&PlaceKind::Param(r)));
        assert!(!compiled.init.intern.outputs.contains_key(&PlaceKind::Param(r)));
        // Instance checks must read the model value without reinitializing it.
        for (instance, limit) in [(false, 10.0), (true, 4.0), (true, 10.0), (true, 6.0)] {
            let (func, intern) = if instance {
                (&compiled.init.func, &compiled.init.intern)
            } else {
                (&compiled.model_param_setup, &compiled.model_param_intern)
            };
            let calls: TiVec<mir::FuncRef, _> = intern
                .callbacks
                .iter()
                .map(|_| (invalid_parameter as mir_interpret::Func<'_>, std::ptr::null_mut()))
                .collect();
            let args: TiVec<mir::Param, Data> = intern
                .params
                .iter()
                .map(|(kind, _)| match *kind {
                    ParamKind::Param(param) => match param.name(&db).as_str() {
                        "pi" | "limit" => Data::from(limit),
                        "r" | "value" => Data::from(5.0),
                        _ => Data::UNDEF,
                    },
                    ParamKind::ParamGiven { param } => {
                        Data::from(instance && matches!(param.name(&db).as_str(), "pi" | "limit"))
                    }
                    _ => Data::UNDEF,
                })
                .collect();
            let mut interpreter = Interpreter::new(func, &calls, &args);
            interpreter.run();
            assert_eq!(
                interpreter.state.exit_code(),
                (instance && limit != 10.0).then_some(1),
                "assignment={assignment:?}, instance={instance}, limit={limit}"
            );
        }
    }
}

#[test]
fn folding_preserves_from_and_exclude_checks_in_both_setup_phases() {
    for instance in [false, true] {
        for (delta, invalid) in [("-2", false), ("+1", true), ("-1", true)] {
            let source = indoc! {r#"
                module base;
                    parameter real ceiling = CEILING;
                    parameter real bounded = ceiling DELTA from (0:ceiling) exclude 3;
                endmodule
                paramset ps base;
                endparamset
            "#}
            .replace("CEILING", if instance { "abs(-4)" } else { "4" })
            .replace("DELTA", delta);
            with_compiled(&source, |db, ps, compiled, _| {
                let (func, intern) = if instance {
                    (&compiled.init.func, &compiled.init.intern)
                } else {
                    (&compiled.model_param_setup, &compiled.model_param_intern)
                };
                let value = output(db, ps, intern, "bounded");
                assert!(func.dfg.value_def(strip_optbarrier(func, value)).as_const().is_some());
                let calls: TiVec<mir::FuncRef, _> = intern
                    .callbacks
                    .iter()
                    .map(|callback| {
                        assert!(matches!(
                            callback,
                            CallBackKind::ParamInfo(ParamInfoKind::Invalid, _)
                        ));
                        (invalid_parameter as mir_interpret::Func<'_>, std::ptr::null_mut())
                    })
                    .collect();
                let args: TiVec<mir::Param, _> =
                    intern.params.iter().map(|_| Data::UNDEF).collect();
                let mut interpreter = Interpreter::new(func, &calls, &args);
                interpreter.run();
                assert_eq!(
                    interpreter.state.exit_code(),
                    invalid.then_some(1),
                    "instance={instance}, delta={delta}"
                );
            });
        }
    }
}

#[test]
fn folded_bindings_keep_checks_against_configurable_bounds() {
    for instance in [false, true] {
        let source = indoc! {r#"
            module base;
                parameter real ceiling = 4;
                parameter real bounded = VALUE from (0:ceiling);
            endmodule
            paramset ps base;
                (* type="KIND" *) parameter real limit = 4;
                .ceiling = limit;
            endparamset
        "#}
        .replace("VALUE", if instance { "abs(-2)" } else { "2" })
        .replace("KIND", if instance { "instance" } else { "model" });
        with_compiled(&source, |db, ps, compiled, _| {
            let (func, intern) = if instance {
                (&compiled.init.func, &compiled.init.intern)
            } else {
                (&compiled.model_param_setup, &compiled.model_param_intern)
            };
            let value = output(db, ps, intern, "bounded");
            assert_eq!(
                func.dfg.value_def(strip_optbarrier(func, value)).as_const(),
                Some(Const::Float(2.0.into()))
            );
            let public = *ps.params.keys().next().unwrap();
            let calls: TiVec<mir::FuncRef, _> = intern
                .callbacks
                .iter()
                .map(|callback| {
                    assert!(matches!(callback, CallBackKind::ParamInfo(ParamInfoKind::Invalid, _)));
                    (invalid_parameter as mir_interpret::Func<'_>, std::ptr::null_mut())
                })
                .collect();
            for limit in [1.0, 3.0] {
                let args: TiVec<mir::Param, Data> = intern
                    .params
                    .iter()
                    .map(|(kind, _)| match *kind {
                        ParamKind::Param(param) if param == public => Data::from(limit),
                        ParamKind::ParamGiven { param } if param == public => Data::from(true),
                        _ => Data::UNDEF,
                    })
                    .collect();
                let mut interpreter = Interpreter::new(func, &calls, &args);
                interpreter.run();
                assert_eq!(interpreter.state.exit_code(), (limit < 2.0).then_some(1));
            }
        });
    }
}

#[test]
fn instance_folding_preserves_eval_cache_outputs() {
    with_compiled(
        indoc! {r#"
        `include "disciplines.vams"
        module base(inout p, inout n);
            electrical p, n;
            parameter real scale = 1;
            parameter real seed = abs(-2);
            parameter real derived = seed * scale;
            real cached;
            analog begin
                cached = derived * derived;
                I(p, n) <+ cached * V(p, n);
            end
        endmodule
        paramset ps base;
            (* type="instance" *) parameter real scale = 4;
            .scale = scale;
        endparamset
    "#},
        |_, ps, compiled, _| {
            let init = &compiled.init;
            assert!(!init.cached_vals.is_empty());
            let public = *ps.params.keys().next().unwrap();
            let args: TiVec<mir::Param, Data> = init
                .intern
                .params
                .iter()
                .map(|(kind, _)| match *kind {
                    ParamKind::Param(param) if param == public => Data::from(9.0),
                    ParamKind::ParamGiven { param } if param == public => Data::from(true),
                    _ => Data::UNDEF,
                })
                .collect();
            let mut interpreter = Interpreter::new(&init.func, TiSlice::from_ref(&[]), &args);
            interpreter.run();
            assert!(init
                .cached_vals
                .keys()
                .any(|&value| interpreter.state.read::<f64>(value) == 324.0));
            for (&value, &slot) in &init.cached_vals {
                assert!(init.cache_slots.get_index(slot).is_some());
                assert!(init.func.dfg.value_def(value).inst().is_some());
            }
        },
    );
}
