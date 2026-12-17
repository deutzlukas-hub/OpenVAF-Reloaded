use std::collections::{HashMap, HashSet};
use std::hash::BuildHasherDefault;

use ahash::AHashMap;
use hir::{CompilationDB, Parameter, ParamsetAssignment};
use indexmap::IndexMap;
use rustc_hash::FxHasher;

use crate::module_info::ParamInfo;

/// A base-module parameter hidden behind the paramset's own interface, with
/// its effective binding and resolved setup phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HiddenParam {
    pub param: Parameter,
    pub assignment: Option<ParamsetAssignment>,
    /// Whether the param (transitively) depends on instance-level data
    pub is_instance: bool,
}

/// Treat dot assignments as explicit bindings for source-level `$param_given`.
/// This is separate from the setup branch for simulator-supplied values, which
/// is always false for hidden parameters (VAMS §9.19 does not name paramsets).
pub(crate) fn hidden_param_given(hidden_params: &[HiddenParam]) -> AHashMap<Parameter, bool> {
    hidden_params.iter().map(|hidden| (hidden.param, hidden.assignment.is_some())).collect()
}

/// Include model-side inputs needed to initialize global samples in instance hidden defaults.
pub(crate) fn model_setup_hidden_params(
    db: &CompilationDB,
    hidden_params: &[HiddenParam],
) -> Vec<(Parameter, Option<ParamsetAssignment>)> {
    let dependencies: Vec<_> = hidden_params
        .iter()
        .map(|hidden| {
            let body = hidden.assignment.map_or_else(|| hidden.param.init(db), |a| a.value(db));
            let body = body.borrow();
            let mut deps = HiddenParamDependencies::default();
            deps.collect(db, &body, body.get_entry_expr(0), hidden.assignment.is_some());
            deps
        })
        .collect();
    let mut needed: HashSet<_> = hidden_params
        .iter()
        .zip(&dependencies)
        .filter(|(hidden, deps)| !hidden.is_instance || deps.has_global_random)
        .map(|(hidden, _)| hidden.param)
        .collect();
    loop {
        let old_len = needed.len();
        for (hidden, deps) in hidden_params.iter().zip(&dependencies) {
            if needed.contains(&hidden.param) {
                needed.extend(deps.params.iter().copied());
            }
        }
        if old_len == needed.len() {
            break;
        }
    }
    hidden_params
        .iter()
        .filter(|hidden| needed.contains(&hidden.param))
        .map(|hidden| (hidden.param, hidden.assignment))
        .collect()
}

pub(super) fn collect(
    db: &CompilationDB,
    base_declarations: Vec<Parameter>,
    assignments: &[(Parameter, ParamsetAssignment)],
    params: &IndexMap<Parameter, ParamInfo, BuildHasherDefault<FxHasher>>,
) -> Option<Vec<HiddenParam>> {
    let overrides: HashMap<_, _> = assignments.iter().copied().collect();
    let mut setup_phases = HashMap::new();
    let mut hidden_params = Vec::new();
    for param in base_declarations {
        let assignment = overrides.get(&param).copied();
        let setup_phase = |dep| {
            if assignment.is_some() {
                params.get(&dep).map(|info| info.is_instance)
            } else {
                setup_phases.get(&dep).copied()
            }
        };
        let hidden = classify_hidden_param(db, param, assignment, setup_phase)?;
        setup_phases.insert(param, hidden.is_instance);
        hidden_params.push(hidden);
    }
    Some(hidden_params)
}

fn classify_hidden_param(
    db: &CompilationDB,
    param: Parameter,
    assignment: Option<ParamsetAssignment>,
    setup_phase: impl Fn(Parameter) -> Option<bool>,
) -> Option<HiddenParam> {
    let body = match assignment {
        Some(assignment) => assignment.value(db),
        None => param.init(db),
    };
    let body = body.borrow();
    let mut deps = HiddenParamDependencies::default();
    deps.collect(db, &body, body.get_entry_expr(0), assignment.is_some());
    let mut is_instance = deps.requires_instance_setup;
    for dep in deps.params {
        // The frontend should diagnose unavailable inputs. Until it does,
        // stop collection rather than emit setup MIR with an unbound input.
        is_instance |= setup_phase(dep)?;
    }
    Some(HiddenParam { param, assignment, is_instance })
}

#[derive(Default)]
struct HiddenParamDependencies {
    params: Vec<Parameter>,
    visited_functions: HashSet<hir::Function>,
    requires_instance_setup: bool,
    has_global_random: bool,
}

impl HiddenParamDependencies {
    fn collect(
        &mut self,
        db: &CompilationDB,
        body: &hir::BodyRef,
        expr: hir::ExprId,
        in_paramset: bool,
    ) {
        use hir::{BuiltIn, Expr, Ref, ResolvedFun};

        match body.get_expr(expr) {
            Expr::Read(reference) => {
                if let Ref::Parameter(param) = reference {
                    // The simulator installs bindings before either setup phase.
                    if !body.out_of_module(expr) {
                        self.params.push(param);
                    }
                } else {
                    self.requires_instance_setup = true;
                }
                // Lowering treats resolved reads as leaves, even when the
                // underlying syntax has children (e.g. bit selects).
                return;
            }
            Expr::Call { fun, args } => {
                self.requires_instance_setup = true;
                match fun {
                    ResolvedFun::BuiltIn(BuiltIn::rdist_normal) => {
                        self.has_global_random |= args.get(3).is_none_or(|&mode| {
                            matches!(body.get_expr(mode), Expr::Literal(hir::Literal::String(mode))
                                if mode.as_ref() == "global")
                        });
                    }
                    ResolvedFun::BuiltIn(BuiltIn::param_given) => {
                        // The argument's identity is subject to scope rules,
                        // but the query does not read its initialized value.
                        if in_paramset {
                            self.params.push(body.into_parameter(args[0]));
                        }
                        return;
                    }
                    ResolvedFun::BuiltIn(
                        BuiltIn::port_connected | BuiltIn::potential | BuiltIn::flow,
                    ) => return,
                    ResolvedFun::User { func, .. } if self.visited_functions.insert(func) => {
                        // Setup inlines analog functions, which may read base
                        // parameters even when none are passed as arguments.
                        let body = func.body(db);
                        let body = body.borrow();
                        body.for_each_stmt_expr(|expr| self.collect(db, &body, expr, in_paramset));
                    }
                    _ => (),
                }
            }
            _ => (),
        }
        body.for_each_child_expr(expr, |child| self.collect(db, body, child, in_paramset));
    }
}
