//! Validation of out-of-module parameter references (OOMRs).

use hir_def::nameres::ScopeOrigin;
use hir_def::{BuiltIn, Expr, ExprId, Lookup, ParamId, Type};

use crate::db::HirTyDB;
use crate::inference::{InferenceResult, ResolvedFun};
use crate::types::Ty;

pub(crate) fn declaration_container(db: &dyn HirTyDB, param: ParamId) -> ScopeOrigin {
    let mut scope = param.lookup(db.upcast()).scope;
    loop {
        let map = scope.def_map(db.upcast());
        match map[scope.local_scope].origin {
            ScopeOrigin::Block(block) => scope = block.lookup(db.upcast()).parent_scope(),
            ScopeOrigin::Function(fun) => scope = fun.lookup(db.upcast()).scope,
            owner => return owner,
        }
    }
}

/// Prove that ordinary typed initializer lowering needs no simulator inputs.
/// Strict declaration ordering also excludes cycles.
pub(crate) fn has_static_default(db: &dyn HirTyDB, param: ParamId) -> bool {
    if !db.param_data(param).is_local
        || !db.param_exprs(param).bounds.is_empty()
        || !matches!(db.param_ty(param), Type::Real | Type::Integer | Type::String)
    {
        return false;
    }
    let body = db.body(param.into());
    let inference = db.inference_result(param.into());
    inference.diagnostics.is_empty()
        && check_expr(db, param, &body, &inference, db.param_exprs(param).default)
}

fn check_expr(
    db: &dyn HirTyDB,
    param: ParamId,
    body: &hir_def::body::Body,
    inference: &InferenceResult,
    expr: ExprId,
) -> bool {
    match &body.exprs[expr] {
        Expr::Literal(_) => return true,
        Expr::Path { path, port: false } if !path.is_root_path && path.segments.len() == 1 => {
            let Some(Ty::Param(_, dep)) = inference.expr_types.get(expr) else { return false };
            let owner = param.lookup(db.upcast());
            let dependency = dep.lookup(db.upcast());
            return dependency.scope == owner.scope
                && dependency.id < owner.id
                && has_static_default(db, *dep);
        }
        Expr::BinaryOp { op: Some(_), .. } | Expr::UnaryOp { .. } | Expr::Select { .. } => (),
        Expr::Call { .. }
            if matches!(
                inference.resolved_calls.get(&expr),
                Some(ResolvedFun::BuiltIn(
                    BuiltIn::abs
                        | BuiltIn::ceil
                        | BuiltIn::cos
                        | BuiltIn::exp
                        | BuiltIn::floor
                        | BuiltIn::ln
                        | BuiltIn::log
                        | BuiltIn::max
                        | BuiltIn::min
                        | BuiltIn::pow
                        | BuiltIn::sin
                        | BuiltIn::sqrt
                        | BuiltIn::tan
                        | BuiltIn::itor
                        | BuiltIn::rtoi
                ))
            ) =>
        {
            ()
        }
        _ => return false,
    }
    let mut valid = true;
    body.exprs[expr].walk_child_exprs(|child| {
        valid = valid && check_expr(db, param, body, inference, child);
    });
    valid
}
