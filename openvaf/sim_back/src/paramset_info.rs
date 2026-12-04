use std::collections::{HashMap, HashSet};
use std::hash::BuildHasherDefault;

use ahash::AHashSet;
use hir::diagnostics::{BaseDB, ConsoleSink, Diagnostic, FileId, Report};
use hir::{
    CompilationDB, CompilationUnit, DiagnosticSink, Module, ParamSysFun, Parameter, Paramset,
    ParamsetAssignment, ResolvedAliasParameter, Scope, ScopeDef,
};
use indexmap::IndexMap;
use rustc_hash::FxHasher;
use smol_str::SmolStr;
use syntax::AstNode;

use crate::module_info::{ModuleInfo, ParamInfo};

mod hidden_params;

pub(crate) use hidden_params::hidden_param_given;
pub use hidden_params::HiddenParam;

pub fn collect_paramsets(
    db: &CompilationDB,
    modules: &[ModuleInfo],
    sink: &mut ConsoleSink,
) -> Option<Vec<ParamsetInfo>> {
    let cu = db.compilation_unit();
    cu.diagnostics(db, sink);
    if sink.summary(&cu.name(db)) {
        return None;
    }

    // Resolution precedes backend readiness: keep public chain compilation
    // guarded until typed lowering, checks, and private storage are complete.
    for paramset in cu.paramsets(db) {
        if paramset.base_module(db).is_none() {
            sink.add_diagnostic(&ChainedParamsetNotReady(paramset.name(db)), cu.root_file(), db);
        }
    }
    if sink.summary(&cu.name(db)) {
        return None;
    }

    let paramsets = cu
        .paramsets(db)
        .into_iter()
        .map(|paramset| ParamsetInfo::collect(db, cu, modules, paramset, sink))
        .collect();

    (!sink.summary(&cu.name(db))).then_some(paramsets)
}

pub use hir::ParamsetBase;

/// The paramset's exposed parameters and assignments resolved against its base module.
pub struct ParamsetInfo {
    /// Top-level paramset first, followed by chained paramsets
    pub paramsets: Vec<Paramset>,
    pub base_module: Module,
    pub params: IndexMap<Parameter, ParamInfo, BuildHasherDefault<FxHasher>>,
    pub sys_fun_alias: IndexMap<ParamSysFun, Vec<SmolStr>, BuildHasherDefault<FxHasher>>,
    pub assignments: Vec<(Parameter, ParamsetAssignment)>,
    pub hidden_params: Vec<HiddenParam>,
}

impl ParamsetInfo {
    fn collect(
        db: &CompilationDB,
        cu: CompilationUnit,
        modules: &[ModuleInfo],
        paramset: Paramset,
        sink: &mut ConsoleSink,
    ) -> Self {
        let base_module = paramset.base_module(db).expect("paramset base validated by frontend");
        let mut params: IndexMap<Parameter, ParamInfo, BuildHasherDefault<FxHasher>> =
            IndexMap::default();
        let mut sys_fun_alias: IndexMap<ParamSysFun, Vec<SmolStr>, BuildHasherDefault<FxHasher>> =
            IndexMap::default();
        let ast = cu.ast(db);
        let mut resolved_attrs = AHashSet::new();
        let declarations = paramset.declarations(db);
        {
            let mut add_diagnostic = |attr: syntax::ast::Attr, diag: &dyn Diagnostic| {
                if resolved_attrs.insert(attr.syntax().text_range()) {
                    sink.add_diagnostic(diag, cu.root_file(), db)
                }
            };
            for (name, declaration) in &declarations {
                if let ScopeDef::Parameter(param) = *declaration {
                    params.insert(
                        param,
                        ParamInfo::collect(
                            db,
                            &ast,
                            param,
                            name.clone().into(),
                            &mut add_diagnostic,
                        ),
                    );
                }
            }
        }
        for (name, declaration) in declarations {
            if let ScopeDef::AliasParameter(alias) = declaration {
                match alias.resolve(db) {
                    Some(ResolvedAliasParameter::Parameter(param)) => {
                        if let Some(info) = params.get_mut(&param) {
                            info.alias.push(name.into());
                        }
                    }
                    Some(ResolvedAliasParameter::SystemParameter(sys_fun)) => {
                        sys_fun_alias.entry(sys_fun).or_default().push(name.into());
                    }
                    None => (),
                }
            }
        }
        let base_info = modules
            .iter()
            .find(|info| info.module == base_module)
            .expect("paramset base module is collected by `collect_modules`");
        // An alias may insert its target into the metadata map before the
        // target is declared. Use actual parameter declarations for ordering.
        let base_declarations: Vec<_> = base_info
            .module
            .rec_declarations(db)
            .filter_map(|(_, declaration)| match declaration {
                ScopeDef::Parameter(param) => Some(param),
                _ => None,
            })
            .collect();
        let base_ids: HashSet<_> = base_declarations.iter().copied().collect();
        let base_parameters: HashMap<_, _> = Scope::Module(base_module)
            .declarations(db)
            .into_iter()
            .filter_map(|(name, declaration)| match declaration {
                ScopeDef::Parameter(param) => Some((name.to_string(), param)),
                ScopeDef::AliasParameter(alias) => match alias.resolve(db) {
                    Some(ResolvedAliasParameter::Parameter(param)) if base_ids.contains(&param) => {
                        Some((name.to_string(), param))
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let mut assignments = Vec::new();
        let mut assigned = HashSet::new();
        for assignment in paramset.assignments(db) {
            let target = assignment.target_name(db);
            if let Some(&param) = base_parameters.get(&target) {
                if assigned.insert(param) {
                    assignments.push((param, assignment));
                } else {
                    sink.add_diagnostic(
                        &DuplicateParamsetAssignment {
                            paramset: paramset.name(db),
                            target: param.name(db),
                        },
                        cu.root_file(),
                        db,
                    );
                }
            } else {
                sink.add_diagnostic(
                    &UnsupportedParamsetAssignment { paramset: paramset.name(db), target },
                    cu.root_file(),
                    db,
                );
            }
        }
        let hidden_params = hidden_params::collect(
            db,
            ParamsetBase::Module(base_module),
            base_declarations,
            &assignments,
            &params,
        )
        .expect("hidden parameter dependencies validated by frontend");

        Self {
            paramsets: vec![paramset],
            base_module,
            params,
            sys_fun_alias,
            assignments,
            hidden_params,
        }
    }
}

struct DuplicateParamsetAssignment {
    paramset: String,
    target: String,
}

struct ChainedParamsetNotReady(String);

impl Diagnostic for ChainedParamsetNotReady {
    fn build_report(&self, _root_file: FileId, _db: &dyn BaseDB) -> Report {
        Report::error().with_message(format!(
            "chained paramset '{}' is not yet supported for compilation",
            self.0
        ))
    }
}

impl Diagnostic for DuplicateParamsetAssignment {
    fn build_report(&self, _root_file: FileId, _db: &dyn BaseDB) -> Report {
        Report::error().with_message(format!(
            "base parameter '{}' is assigned more than once in paramset '{}'",
            self.target, self.paramset
        ))
    }
}

struct UnsupportedParamsetAssignment {
    paramset: String,
    target: String,
}

impl Diagnostic for UnsupportedParamsetAssignment {
    fn build_report(&self, _root_file: FileId, _db: &dyn BaseDB) -> Report {
        Report::error().with_message(format!(
            "paramset '{}' assignment to '{}' is not yet supported; \
             only base-module parameter assignments can be compiled",
            self.paramset, self.target
        ))
    }
}

#[cfg(test)]
mod tests;
