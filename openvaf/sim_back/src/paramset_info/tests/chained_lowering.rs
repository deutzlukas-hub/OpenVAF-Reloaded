use hir::diagnostics::ConsoleSink;
use hir::{CompilationDB, Parameter};
use hir_lower::{CallBackKind, HirInterner, ParamInfoKind, ParamKind, PlaceKind};
use lasso::Rodeo;
use mir::{Function, Value};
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
