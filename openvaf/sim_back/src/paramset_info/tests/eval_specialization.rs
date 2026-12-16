use hir::diagnostics::ConsoleSink;
use hir::CompilationDB;
use hir_lower::{CallBackKind, HirInterner, ParamInfoKind, ParamKind, PlaceKind};
use indoc::indoc;
use lasso::Rodeo;
use mir::Function;
use mir_interpret::{Data, Interpreter, InterpreterState};
use typed_index_collections::{TiSlice, TiVec};

use crate::{CompiledModule, ParamsetInfo, SimUnknownKind};

fn with_compiled(
    source: &str,
    compact: bool,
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
        compact,
        false,
    );
    assert!(compiled.eval.validate());
    assert!(compiled.init.func.validate());
    assert!(compiled.model_param_setup.validate());
    check(&db, ps, &compiled, &literals);
}

fn arguments(
    func: &Function,
    intern: &HirInterner,
    value: impl Fn(&ParamKind) -> Data,
) -> TiVec<mir::Param, Data> {
    // Include cache inputs and dead parameter values left by init extraction.
    let count = func
        .dfg
        .values()
        .filter_map(|v| func.dfg.value_def(v).as_param())
        .map(usize::from)
        .max()
        .map_or(0, |param| param + 1);
    let mut args: TiVec<mir::Param, Data> = vec![Data::UNDEF; count].into();
    for (param, (kind, _)) in intern.params.iter_enumerated() {
        args[param] = value(kind);
    }
    args
}

#[test]
fn specializes_eval_from_folded_model_setup_outputs() {
    with_compiled(
        indoc! {r#"
        `include "disciplines.vams"
        module base(inout p, inout n);
            electrical p, n;
            parameter real seed = 1;
            parameter real derived = seed * 3;
            parameter real gain = derived;
            parameter integer count = -1.5;
            parameter string mode = "disabled";
            analog if (mode == "enabled")
                I(p, n) <+ V(p, n) * (gain + count);
            else
                I(p, n) <+ V(p, n) * 99;
        endmodule
        paramset ps base;
            .seed = 2;
            .mode = "enabled";
        endparamset
    "#},
        true,
        |db, ps, compiled, _| {
            for hidden in &ps.hidden_params {
                assert!(
                    !compiled.intern.is_param_live(&compiled.eval, &ParamKind::Param(hidden.param)),
                    "{} is still a runtime eval input",
                    hidden.param.name(db)
                );
            }
            // The unspecialized module's defaults are not fixed: they can be overridden.
            let mut literals = Rodeo::new();
            let base = CompiledModule::new_from_module(
                db,
                compiled.info.module_info(),
                &mut literals,
                false,
                false,
                true,
                false,
            );
            let mode = ps.hidden_params.iter().find(|p| p.param.name(db) == "mode").unwrap().param;
            assert!(base.intern.is_param_live(&base.eval, &ParamKind::Param(mode)));

            // Execute model setup, instance setup (including cache stores), then eval.
            let model_args =
                arguments(&compiled.model_param_setup, &compiled.model_param_intern, |_| {
                    Data::UNDEF
                });
            let mut model =
                Interpreter::new(&compiled.model_param_setup, TiSlice::from_ref(&[]), &model_args);
            model.run();
            let init_args = arguments(&compiled.init.func, &compiled.init.intern, |kind| {
                if let ParamKind::Param(param) = kind {
                    compiled
                        .model_param_intern
                        .outputs
                        .get(&PlaceKind::Param(*param))
                        .and_then(|value| value.expand())
                        .map_or(Data::UNDEF, |value| model.state.read::<Data>(value))
                } else if matches!(kind, ParamKind::ParamSysFun(hir::ParamSysFun::mfactor)) {
                    Data::from(1.0)
                } else {
                    Data::UNDEF
                }
            });
            let mut init =
                Interpreter::new(&compiled.init.func, TiSlice::from_ref(&[]), &init_args);
            init.run();
            let mut args = arguments(&compiled.eval, &compiled.intern, |kind| match kind {
                ParamKind::Voltage { .. } => Data::from(2.0),
                ParamKind::ParamSysFun(hir::ParamSysFun::mfactor) => Data::from(1.0),
                _ => Data::UNDEF,
            });
            for (&value, slot) in &compiled.init.cached_vals {
                let param: mir::Param = (compiled.intern.params.len() as u32 + slot.0).into();
                args[param] = init.state.read::<Data>(value);
            }
            let mut interpreter = Interpreter::new(&compiled.eval, TiSlice::from_ref(&[]), &args);
            interpreter.run();
            let node = compiled
                .dae_system
                .unknowns
                .iter_enumerated()
                .find_map(|(id, kind)| match kind {
                    SimUnknownKind::KirchoffLaw(node) if node.name(db) == "p" => Some(id),
                    _ => None,
                })
                .unwrap();
            assert_eq!(
                interpreter.state.read::<f64>(compiled.dae_system.residual[node].resist),
                8.0
            );
            let diagonal = compiled
                .dae_system
                .jacobian
                .iter()
                .find(|entry| entry.row == node && entry.col == node)
                .unwrap();
            assert_eq!(interpreter.state.read::<f64>(diagonal.resist), 4.0);
        },
    );
}

#[test]
fn instance_bindings_stay_on_the_existing_setup_path() {
    with_compiled(
        indoc! {r#"
            `include "disciplines.vams"
            module base(inout p, inout n);
                electrical p, n;
                parameter real gain = abs(-2);
                analog I(p, n) <+ V(p, n) * gain;
            endmodule
            paramset ps base;
            endparamset
        "#},
        true,
        |_, ps, compiled, _| {
            let hidden = &ps.hidden_params[0];
            // Calls still have conservative instance placement. Do not lower a
            // second copy of instance setup merely to specialize eval.
            assert!(hidden.is_instance);
            assert!(compiled.intern.is_param_live(&compiled.eval, &ParamKind::Param(hidden.param)));
            assert!(!compiled
                .model_param_intern
                .outputs
                .contains_key(&PlaceKind::Param(hidden.param)));
            // The actual instance setup still benefits from its own optimizer.
            let value =
                compiled.init.intern.outputs[&PlaceKind::Param(hidden.param)].unwrap_unchecked();
            let value = mir::strip_optbarrier(&compiled.init.func, value);
            assert_eq!(
                compiled.init.func.dfg.value_def(value).as_const(),
                Some(mir::Const::Float(2.0.into()))
            );
        },
    );
}

#[test]
fn does_not_specialize_exposed_defaults_or_runtime_bindings() {
    for kind in ["model", "instance"] {
        for binding in ["width * 100", "$temperature", "$simparam(\"gmin\")"] {
            let source = indoc! {r#"
            `include "disciplines.vams"
            module base(inout p, inout n);
                electrical p, n;
                parameter real r = 1;
                parameter real offset = 2;
                analog I(p, n) <+ V(p, n) * r + offset;
            endmodule
            paramset ps base;
                (* type="KIND" *) parameter real width = 2;
                .r = BINDING;
            endparamset
        "#}
            .replace("BINDING", binding)
            .replace("KIND", kind);
            with_compiled(&source, true, |db, ps, compiled, _| {
                let hidden = |name| {
                    ps.hidden_params.iter().find(|p| p.param.name(db) == name).unwrap().param
                };
                assert!(
                    compiled.intern.is_param_live(&compiled.eval, &ParamKind::Param(hidden("r"))),
                    "{binding} must remain configurable"
                );
                assert!(!compiled
                    .intern
                    .is_param_live(&compiled.eval, &ParamKind::Param(hidden("offset"))));
                assert_eq!(compiled.info.params().len(), 1);
            });
        }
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
fn specializes_initializers_and_hidden_state_without_removing_bounds_checks() {
    with_compiled(
        indoc! {r#"
        `include "disciplines.vams"
        module base(inout p, inout n);
            electrical p, n;
            parameter real ceiling = 4;
            parameter real gain = 2 from (0:ceiling);
            parameter integer enabled = 1;
            real total = gain;
            analog begin
                if (enabled) total = total + 1;
                I(p, n) <+ total * V(p, n);
            end
        endmodule
        paramset ps base;
            parameter real limit = 4;
            .ceiling = limit;
            .enabled = 0;
        endparamset
    "#},
        false,
        |db, ps, compiled, _| {
            assert!(
                compiled.hidden_state.is_empty(),
                "disabled accumulator must not allocate state"
            );
            let gain = ps.hidden_params.iter().find(|p| p.param.name(db) == "gain").unwrap().param;
            assert!(!compiled.intern.is_param_live(&compiled.eval, &ParamKind::Param(gain)));
            // Specialization must not delete runtime setup outputs or validation.
            assert!(compiled.model_param_intern.outputs.contains_key(&PlaceKind::Param(gain)));
            let invalid = CallBackKind::ParamInfo(ParamInfoKind::Invalid, gain);
            let invalid_ref = compiled.model_param_intern.callbacks.index(&invalid).unwrap();
            assert!(compiled
                .model_param_setup
                .layout
                .blocks()
                .flat_map(|bb| { compiled.model_param_setup.layout.block_insts(bb) })
                .any(|inst| matches!(
                    compiled.model_param_setup.dfg.insts[inst],
                    mir::InstructionData::Call { func_ref, .. } if func_ref == invalid_ref
                )));
            let calls: TiVec<mir::FuncRef, _> = compiled
                .model_param_intern
                .callbacks
                .iter()
                .map(|callback| {
                    assert!(matches!(callback, CallBackKind::ParamInfo(ParamInfoKind::Invalid, _)));
                    (invalid_parameter as mir_interpret::Func<'_>, std::ptr::null_mut())
                })
                .collect();
            let public = *ps.params.keys().next().unwrap();
            for limit in [1.0, 3.0] {
                let args =
                    arguments(&compiled.model_param_setup, &compiled.model_param_intern, |kind| {
                        match kind {
                            ParamKind::Param(param) if *param == public => Data::from(limit),
                            ParamKind::ParamGiven { param } if *param == public => Data::from(true),
                            _ => Data::UNDEF,
                        }
                    });
                let mut interpreter = Interpreter::new(&compiled.model_param_setup, &calls, &args);
                interpreter.run();
                assert_eq!(interpreter.state.exit_code(), (limit < 2.0).then_some(1));
            }
        },
    );
}
