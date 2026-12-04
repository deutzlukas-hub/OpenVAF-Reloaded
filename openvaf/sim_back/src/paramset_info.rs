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
    // Requires successful frontend validation, including acyclic base links.
    // Public callers must also pass the readiness guard in collect_paramsets.
    fn collect(
        db: &CompilationDB,
        cu: CompilationUnit,
        modules: &[ModuleInfo],
        paramset: Paramset,
        sink: &mut ConsoleSink,
    ) -> Self {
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
        let mut paramsets = vec![paramset];
        let mut current = paramset;
        let mut assignments = Vec::new();
        let mut hidden_params: Vec<HiddenParam> = Vec::new();
        let base_module = loop {
            let owner = current.base(db).expect("paramset base validated by frontend");
            let param_is_instance = |param| {
                if current == paramset {
                    params.get(&param).map(|info| info.is_instance)
                } else {
                    // Assignments read the preceding layer's effective values,
                    // not its original public model/instance attributes.
                    hidden_params
                        .iter()
                        .find(|hidden| {
                            hidden.owner == ParamsetBase::Paramset(current) && hidden.param == param
                        })
                        .map(|hidden| hidden.is_instance)
                }
            };
            let (incoming, hidden) =
                Self::collect_layer(db, cu, modules, current, owner, param_is_instance, sink);
            hidden_params.extend(hidden);
            assignments.extend(incoming);
            match owner {
                ParamsetBase::Module(module) => break module,
                ParamsetBase::Paramset(base) => {
                    paramsets.push(base);
                    current = base;
                }
            }
        };

        Self { paramsets, base_module, params, sys_fun_alias, assignments, hidden_params }
    }

    /// Collect one immediate base's assignments and effective hidden bindings.
    /// Follows `.opencode/prd/paramset-chaining.md`: interface boundaries,
    /// declaration-ordered defaults, and dependency-driven setup phases.
    fn collect_layer(
        db: &CompilationDB,
        cu: CompilationUnit,
        modules: &[ModuleInfo],
        paramset: Paramset,
        owner: ParamsetBase,
        param_is_instance: impl Fn(Parameter) -> Option<bool>,
        sink: &mut ConsoleSink,
    ) -> (Vec<(Parameter, ParamsetAssignment)>, Vec<HiddenParam>) {
        // Aliases may precede their targets. Preserve actual declaration
        // order so sibling defaults see earlier effective assigned values.
        let (base_params, base_declarations) = match owner {
            ParamsetBase::Module(module) => {
                assert!(
                    modules.iter().any(|info| info.module == module),
                    "paramset base module is collected by `collect_modules`"
                );
                (
                    module
                        .rec_declarations(db)
                        .filter_map(|(_, declaration)| match declaration {
                            ScopeDef::Parameter(param) => Some(param),
                            _ => None,
                        })
                        .collect::<Vec<_>>(),
                    Scope::Module(module).declarations(db),
                )
            }
            ParamsetBase::Paramset(base) => {
                let declarations = base.declarations(db);
                let parameters = declarations
                    .iter()
                    .filter_map(|(_, declaration)| match declaration {
                        ScopeDef::Parameter(param) => Some(*param),
                        _ => None,
                    })
                    .collect();
                (parameters, declarations)
            }
        };
        let base_ids: HashSet<_> = base_params.iter().copied().collect();
        // Assignments belong to the immediate base, whether a
        // module or paramset. An alias must not expose a deeper hidden parameter.
        let base_parameters: HashMap<_, _> = base_declarations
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
        let mut incoming = Vec::new();
        // Deduplicate by declaration identity so aliases cannot assign the
        // same parameter twice.
        let mut assigned = HashSet::new();
        for assignment in paramset.assignments(db) {
            let target = assignment.target_name(db);
            if let Some(&param) = base_parameters.get(&target) {
                if assigned.insert(param) {
                    incoming.push((param, assignment));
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
        // Classify effective assignments/defaults, not declared attributes:
        // an incoming instance dependency must propagate through this layer.
        let hidden = hidden_params::collect(db, owner, base_params, &incoming, param_is_instance)
            .expect("hidden parameter dependencies validated by frontend");
        (incoming, hidden)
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
