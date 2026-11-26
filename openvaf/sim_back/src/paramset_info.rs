use std::collections::{HashMap, HashSet};

use hir::diagnostics::{BaseDB, ConsoleSink, Diagnostic, FileId, Report};
use hir::{
    CompilationDB, CompilationUnit, DiagnosticSink, Module, Parameter, Paramset,
    ParamsetAssignment, ResolvedAliasParameter, Scope, ScopeDef,
};

pub fn collect_paramsets(db: &CompilationDB, sink: &mut ConsoleSink) -> Option<Vec<ParamsetInfo>> {
    let cu = db.compilation_unit();
    cu.diagnostics(db, sink);
    if sink.summary(&cu.name(db)) {
        return None;
    }

    let paramsets = cu
        .paramsets(db)
        .into_iter()
        .map(|paramset| ParamsetInfo::collect(db, cu, paramset, sink))
        .collect();

    (!sink.summary(&cu.name(db))).then_some(paramsets)
}

/// The paramset's exposed parameters and assignments resolved against its base module.
pub struct ParamsetInfo {
    pub paramset: Paramset,
    pub base_module: Module,
    pub params: Vec<Parameter>,
    pub assignments: Vec<(Parameter, ParamsetAssignment)>,
}

impl ParamsetInfo {
    fn collect(
        db: &CompilationDB,
        cu: CompilationUnit,
        paramset: Paramset,
        sink: &mut ConsoleSink,
    ) -> Self {
        let base_module = paramset.base_module(db).expect("paramset base validated by frontend");
        let params = paramset
            .declarations(db)
            .into_iter()
            .filter_map(|(_, declaration)| match declaration {
                ScopeDef::Parameter(param) => Some(param),
                _ => None,
            })
            .collect();
        let base_parameters: HashMap<_, _> = Scope::Module(base_module)
            .declarations(db)
            .into_iter()
            .filter_map(|(name, declaration)| match declaration {
                ScopeDef::Parameter(param) => Some((name.to_string(), param)),
                ScopeDef::AliasParameter(alias) => match alias.resolve(db) {
                    Some(ResolvedAliasParameter::Parameter(param)) => {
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

        Self { paramset, base_module, params, assignments }
    }
}

struct DuplicateParamsetAssignment {
    paramset: String,
    target: String,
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
