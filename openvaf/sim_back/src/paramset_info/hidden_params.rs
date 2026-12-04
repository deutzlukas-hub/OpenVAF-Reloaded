use std::collections::{HashMap, HashSet};
use std::hash::BuildHasherDefault;

use ahash::AHashMap;
use hir::{CompilationDB, Parameter, ParamsetAssignment};
use indexmap::IndexMap;
use rustc_hash::FxHasher;

use crate::module_info::ParamInfo;

use super::ParamsetBase;

/// A parameter hidden from paramset's public interface.
/// Records its original declaration and owner, any overriding assignment,
/// and whether its value must be initialized during model or instance setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HiddenParam {
    pub param: Parameter,
    /// Hidden params owner, either a intermediate paramset or module
    pub owner: ParamsetBase,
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

pub(super) fn collect(
    db: &CompilationDB,
    owner: ParamsetBase,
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
        let hidden = classify_hidden_param(db, owner, param, assignment, setup_phase)?;
        setup_phases.insert(param, hidden.is_instance);
        hidden_params.push(hidden);
    }
    Some(hidden_params)
}

fn classify_hidden_param(
    db: &CompilationDB,
    owner: ParamsetBase,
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
    Some(HiddenParam { param, owner, assignment, is_instance })
}

#[derive(Default)]
struct HiddenParamDependencies {
    params: Vec<Parameter>,
    visited_functions: HashSet<hir::Function>,
    requires_instance_setup: bool,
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
                    self.params.push(param);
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
