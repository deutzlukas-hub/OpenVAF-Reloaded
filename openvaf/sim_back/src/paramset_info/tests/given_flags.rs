use hir::diagnostics::ConsoleSink;
use hir::CompilationDB;
use hir_lower::{HirInterner, ParamKind, PlaceKind};
use indoc::indoc;
use lasso::Rodeo;
use mir::{strip_optbarrier, Const, Function};
use mir_interpret::{Data, Interpreter};
use typed_index_collections::{TiSlice, TiVec};

use crate::{CompiledModule, ParamsetInfo, SimUnknownKind};

fn with_compiled(source: &str, check: impl FnOnce(&CompilationDB, &ParamsetInfo, &CompiledModule)) {
    let db = CompilationDB::new_virtual(source).unwrap();
    let mut sink = ConsoleSink::new(&db);
    let modules = crate::collect_modules(&db, false, &mut sink).unwrap();
    let paramsets = crate::collect_paramsets(&db, &modules, &mut sink).unwrap();
    let ps = &paramsets[0];
    let compiled = CompiledModule::new_from_paramset(
        &db,
        ps,
        &modules[0],
        &mut Rodeo::new(),
        false,
        false,
        false,
        false,
    );
    assert!(compiled.eval.validate());
    assert!(compiled.init.func.validate());
    assert!(compiled.model_param_setup.validate());
    check(&db, ps, &compiled);
}

fn arguments(
    func: &Function,
    intern: &HirInterner,
    value: impl Fn(&ParamKind) -> Data,
) -> TiVec<mir::Param, Data> {
    // The interpreter visits cache inputs and dead parameters as well.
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
fn hidden_queries_follow_dot_assignments_not_runtime_given_flags() {
    for kind in ["model", "instance"] {
        let source = indoc! {r#"
            `include "disciplines.vams"
            module base(inout p, inout n);
                electrical p, n;
                parameter real assigned = 5;
                aliasparam assigned_alias = assigned;
                parameter real inherited = 2 from (0:($param_given(assigned_alias) ? 3 : 1));
                parameter real unassigned = 2 from (0:($param_given(inherited) ? 1 : 3));
                parameter real forwarded = 4;
                parameter integer reported = 100 * $param_given(assigned_alias)
                    + 10 * $param_given(forwarded) + $param_given(inherited);
                parameter integer public_query = 0;
                analog if ($param_given(assigned_alias) && $param_given(forwarded)
                        && !$param_given(inherited))
                    I(p, n) <+ V(p, n) * assigned;
                else
                    I(p, n) <+ V(p, n) * 99;
            endmodule
            paramset ps base;
                (* type="KIND" *) parameter real assigned = 4;
                .assigned_alias = 5;
                .forwarded = assigned;
                .public_query = $param_given(assigned);
            endparamset
        "#}
        .replace("KIND", kind);
        with_compiled(&source, |db, ps, compiled| {
            for (func, intern) in [
                (&compiled.eval, &compiled.intern),
                (&compiled.init.func, &compiled.init.intern),
                (&compiled.model_param_setup, &compiled.model_param_intern),
            ] {
                for hidden in &ps.hidden_params {
                    assert!(
                        !intern.is_param_live(func, &ParamKind::ParamGiven { param: hidden.param }),
                        "hidden given input for {}",
                        hidden.param.name(db)
                    );
                }
            }
            let hidden =
                |name| ps.hidden_params.iter().find(|p| p.param.name(db) == name).unwrap().param;
            let reported = compiled.init.intern.outputs[&PlaceKind::Param(hidden("reported"))]
                .unwrap_unchecked();
            assert_eq!(
                compiled
                    .init
                    .func
                    .dfg
                    .value_def(strip_optbarrier(&compiled.init.func, reported))
                    .as_const(),
                Some(Const::Int(110))
            );
            let public = *ps.params.keys().next().unwrap();
            let query = ParamKind::ParamGiven { param: public };
            assert!(compiled.model_param_intern.is_param_live(&compiled.model_param_setup, &query));
            assert!(compiled.init.intern.is_param_live(&compiled.init.func, &query));
            for given in [false, true] {
                let input = |kind: &ParamKind| match *kind {
                    ParamKind::Param(param) if param == public && given => Data::from(9.0),
                    ParamKind::ParamGiven { param } if param == public => Data::from(given),
                    ParamKind::ParamSysFun(hir::ParamSysFun::mfactor) => Data::from(1.0),
                    _ => Data::UNDEF,
                };
                let model_args =
                    arguments(&compiled.model_param_setup, &compiled.model_param_intern, input);
                let mut model = Interpreter::new(
                    &compiled.model_param_setup,
                    TiSlice::from_ref(&[]),
                    &model_args,
                );
                model.run();
                let init_args = arguments(&compiled.init.func, &compiled.init.intern, |kind| {
                    if let ParamKind::Param(param) = kind {
                        if *param == public {
                            return input(kind);
                        }
                        if let Some(value) = compiled
                            .model_param_intern
                            .outputs
                            .get(&PlaceKind::Param(*param))
                            .and_then(|v| v.expand())
                        {
                            return model.state.read::<Data>(value);
                        }
                    }
                    input(kind)
                });
                let mut init =
                    Interpreter::new(&compiled.init.func, TiSlice::from_ref(&[]), &init_args);
                init.run();
                let query_value = compiled.init.intern.outputs
                    [&PlaceKind::Param(hidden("public_query"))]
                    .unwrap_unchecked();
                assert_eq!(init.state.read::<i32>(query_value), i32::from(given));
                let forwarded = PlaceKind::Param(hidden("forwarded"));
                let value = if kind == "model" {
                    model.state.read::<f64>(
                        compiled.model_param_intern.outputs[&forwarded].unwrap_unchecked(),
                    )
                } else {
                    init.state
                        .read::<f64>(compiled.init.intern.outputs[&forwarded].unwrap_unchecked())
                };
                assert_eq!(value, if given { 9.0 } else { 4.0 });

                let mut args = arguments(&compiled.eval, &compiled.intern, |kind| match kind {
                    ParamKind::Voltage { .. } => Data::from(2.0),
                    _ => input(kind),
                });
                for (&value, slot) in &compiled.init.cached_vals {
                    let param: mir::Param = (compiled.intern.params.len() as u32 + slot.0).into();
                    args[param] = init.state.read::<Data>(value);
                }
                let mut eval = Interpreter::new(&compiled.eval, TiSlice::from_ref(&[]), &args);
                eval.run();
                let node = compiled
                    .dae_system
                    .unknowns
                    .iter_enumerated()
                    .find_map(|(id, kind)| match kind {
                        SimUnknownKind::KirchoffLaw(node) if node.name(db) == "p" => Some(id),
                        _ => None,
                    })
                    .unwrap();
                assert_eq!(eval.state.read::<f64>(compiled.dae_system.residual[node].resist), 10.0);
            }
            // Ordinary modules retain runtime queries for the same base parameters.
            let base = CompiledModule::new_from_module(
                db,
                compiled.info.module_info(),
                &mut Rodeo::new(),
                false,
                false,
                false,
                false,
            );
            assert!(base
                .intern
                .is_param_live(&base.eval, &ParamKind::ParamGiven { param: hidden("assigned") }));
        });
    }
}

#[test]
fn hidden_given_queries_are_specialized_in_hidden_state_probes() {
    for assigned in [false, true] {
        let source = indoc! {r#"
            `include "disciplines.vams"
            module base(inout p, inout n);
                electrical p, n;
                parameter real seed = 1;
                real count = $param_given(seed);
                analog begin
                    if (!$param_given(seed)) count = count + 1;
                    I(p, n) <+ count;
                end
            endmodule
            paramset ps base;
                ASSIGNMENT
            endparamset
        "#}
        .replace("ASSIGNMENT", if assigned { ".seed = 1;" } else { "" });
        with_compiled(&source, |_, _, compiled| {
            assert_eq!(compiled.hidden_state.is_empty(), assigned);
        });
    }
}
